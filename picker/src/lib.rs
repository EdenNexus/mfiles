//! m_files_picker.dll: replaces the Windows file-open dialog with m-files, for chosen programs only.
//!
//! How it works: Windows creates the Open dialog with CoCreateInstance(CLSID_FileOpenDialog). Registering this
//! DLL for that CLSID under HKCU (per user, no admin) makes Windows load it instead. For a program that is not
//! in the allow-list, DllGetClassObject simply hands back the genuine class factory from comdlg32.dll, so the
//! program gets the normal Windows dialog. For a listed program the dialog object is a wrapper around the
//! genuine one: every method is forwarded unchanged except Show() and the result getters, which run
//! `m-files.exe --pick` instead. If m-files cannot start (or anything fails), Show() falls back to the genuine
//! Windows dialog, so a broken install never leaves a program without a file dialog.
//!
//! Settings live in m-files-picker.txt next to this DLL:
//!   exe=D:\path\to\m-files.exe
//!   apps=claude.exe,other.exe       (default: claude.exe)
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use windows::core::{implement, Interface, Result, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::Common::*;
use windows::Win32::UI::Shell::*;

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4dde_A5A1_60F82A20AEF7);
const E_CANCELLED: HRESULT = HRESULT(0x800704C7u32 as i32); // HRESULT_FROM_WIN32(ERROR_CANCELLED)

// --------------------------------------------------------------------------
// Settings and the genuine class factory
// --------------------------------------------------------------------------

fn dll_dir() -> Option<PathBuf> {
    unsafe {
        let mut hm = HMODULE::default();
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(dll_dir as *const u16), &mut hm).ok()?;
        let mut buf = [0u16; 520];
        let n = GetModuleFileNameW(hm, &mut buf) as usize;
        if n == 0 {
            return None;
        }
        PathBuf::from(String::from_utf16_lossy(&buf[..n])).parent().map(|p| p.to_path_buf())
    }
}

struct Settings {
    exe: Option<PathBuf>,
    apps: Vec<String>,
}

fn settings() -> Settings {
    let mut s = Settings { exe: None, apps: vec!["claude.exe".to_string()] };
    if let Some(d) = dll_dir() {
        if let Ok(t) = std::fs::read_to_string(d.join("m-files-picker.txt")) {
            for line in t.lines() {
                if let Some(v) = line.strip_prefix("exe=") {
                    s.exe = Some(PathBuf::from(v.trim()));
                } else if let Some(v) = line.strip_prefix("apps=") {
                    let list: Vec<String> = v.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect();
                    if !list.is_empty() {
                        s.apps = list; // an empty "apps=" keeps the default (claude.exe)
                    }
                } else if line.trim().ends_with(".exe") && !line.contains('=') && !line.contains('\\') {
                    s.apps.push(line.trim().to_lowercase()); // a program name on its own line also counts
                }
            }
        }
    }
    s
}

/// Small diagnostic log (only for programs on the list, plus failures): %TEMP%\m-files-picker.log
fn log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("m-files-picker.log")) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{t}] pid {} {}: {msg}", std::process::id(), host_exe_name());
    }
}

fn host_exe_name() -> String {
    std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())).unwrap_or_default()
}

type GetClassObjectFn = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

fn real_get_class_object() -> Option<GetClassObjectFn> {
    unsafe {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let path: Vec<u16> = format!("{root}\\System32\\comdlg32.dll").encode_utf16().chain(std::iter::once(0)).collect();
        let h = LoadLibraryW(PCWSTR(path.as_ptr())).ok()?;
        let f = GetProcAddress(h, windows::core::s!("DllGetClassObject"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetClassObjectFn>(f))
    }
}

// --------------------------------------------------------------------------
// DLL exports
// --------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let r = std::panic::catch_unwind(|| {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() || *rclsid != CLSID_FILE_OPEN_DIALOG {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let real = match real_get_class_object() {
            Some(f) => f,
            None => return CLASS_E_CLASSNOTAVAILABLE,
        };
        let st = settings();
        if st.exe.is_none() || !st.apps.contains(&host_exe_name()) {
            return real(rclsid, riid, ppv); // not a chosen program: the genuine Windows dialog, untouched
        }
        log("open dialog requested: using m-files wrapper");
        let mut raw: *mut c_void = std::ptr::null_mut();
        let hr = real(rclsid, &IClassFactory::IID, &mut raw);
        if hr.is_err() || raw.is_null() {
            return real(rclsid, riid, ppv);
        }
        let real_factory = IClassFactory::from_raw(raw);
        let f: IClassFactory = Factory { real: real_factory, exe: st.exe.unwrap() }.into();
        f.query(&*riid, ppv)
    });
    r.unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE // stay loaded: live dialog objects and the genuine comdlg32 are in use
}

// --------------------------------------------------------------------------
// Class factory
// --------------------------------------------------------------------------

#[implement(IClassFactory)]
struct Factory {
    real: IClassFactory,
    exe: PathBuf,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, punkouter: Option<&windows::core::IUnknown>, riid: *const GUID, ppvobject: *mut *mut c_void) -> Result<()> {
        if punkouter.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        unsafe {
            let inner: IFileOpenDialog = self.real.CreateInstance(None)?;
            let w: IFileOpenDialog = Wrapper { inner, exe: self.exe.clone(), state: Mutex::new(State::default()) }.into();
            w.query(&*riid, ppvobject).ok()
        }
    }
    fn LockServer(&self, _flock: BOOL) -> Result<()> {
        Ok(())
    }
}

// --------------------------------------------------------------------------
// The dialog wrapper
// --------------------------------------------------------------------------

#[derive(Default)]
struct State {
    title: String,
    filters: Vec<(String, String)>, // (label, "*.png;*.jpg")
    type_index: u32,                // 1-based, as the dialog API uses
    folder: Option<String>,
    results: Vec<String>, // set once m-files returned a choice
}

#[implement(IFileOpenDialog)]
struct Wrapper {
    inner: IFileOpenDialog,
    exe: PathBuf,
    state: Mutex<State>,
}

fn pcwstr_to_string(p: PCWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string().unwrap_or_default() } }
}

fn item_path(item: &IShellItem) -> Option<String> {
    unsafe {
        let n = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = n.to_string().ok();
        CoTaskMemFree(Some(n.0 as *const c_void));
        s
    }
}

fn items_to_array(paths: &[String]) -> Result<IShellItemArray> {
    unsafe {
        let mut pidls: Vec<*const ITEMIDLIST> = vec![];
        for p in paths {
            let w: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None)?;
            pidls.push(SHGetIDListFromObject(&item)? as *const ITEMIDLIST);
        }
        let arr = SHCreateShellItemArrayFromIDLists(&pidls);
        for p in pidls {
            CoTaskMemFree(Some(p as *const c_void));
        }
        arr
    }
}

impl Wrapper_Impl {
    /// Run m-files as the chooser. Ok(true) = chosen, Ok(false) = cancelled, Err = could not run (fall back).
    fn run_picker(&self, owner: HWND, multi: bool) -> std::result::Result<bool, String> {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        let (title, filters, idx, folder) = {
            let s = self.state.lock().map_err(|_| "lock")?;
            (s.title.clone(), s.filters.clone(), s.type_index, s.folder.clone())
        };
        let out = std::env::temp_dir().join(format!("m-files-pick-{}-{}.txt", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)));
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.arg("--pick").arg("--out").arg(&out);
        if multi {
            cmd.arg("--multi");
        }
        cmd.arg("--title").arg(if title.is_empty() { "Open".to_string() } else { title });
        if !filters.is_empty() {
            let t: Vec<String> = filters.iter().map(|(l, s)| format!("{}|{}", l.replace('|', "/"), s)).collect();
            cmd.arg("--types").arg(t.join("||"));
            cmd.arg("--type-index").arg(idx.max(1).to_string());
        }
        if let Some(f) = folder {
            cmd.arg(f);
        }
        let mut child = cmd.creation_flags(0).spawn().map_err(|e| e.to_string())?;
        unsafe {
            if !owner.0.is_null() {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(owner, false);
            }
            let h = HANDLE(child.as_raw_handle());
            loop {
                let r = windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjects(Some(&[h]), false, 200, windows::Win32::UI::WindowsAndMessaging::QS_ALLINPUT);
                if r.0 == 0 {
                    break; // process finished
                }
                // keep the owner window repainting while we wait, like a normal modal dialog
                let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
                while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(&mut msg, None, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                    let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                    windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
                }
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
            }
            if !owner.0.is_null() {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(owner, true);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(owner);
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        match status.code() {
            Some(0) => {
                let text = std::fs::read_to_string(&out).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(&out);
                let paths: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
                if paths.is_empty() {
                    return Err("empty result".into());
                }
                if let Ok(mut s) = self.state.lock() {
                    s.results = paths;
                }
                Ok(true)
            }
            Some(1) => {
                let _ = std::fs::remove_file(&out);
                Ok(false)
            }
            _ => Err("m-files failed".into()),
        }
    }
}

impl IModalWindow_Impl for Wrapper_Impl {
    fn Show(&self, hwndowner: HWND) -> Result<()> {
        let opts = unsafe { self.inner.GetOptions() }.unwrap_or_default();
        // Folder pickers and anything unusual keep the genuine dialog.
        if opts.0 & FOS_PICKFOLDERS.0 != 0 {
            return unsafe { self.inner.Show(hwndowner) };
        }
        let multi = opts.0 & FOS_ALLOWMULTISELECT.0 != 0;
        if let Ok(mut s) = self.state.lock() {
            s.results.clear();
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_picker(hwndowner, multi)));
        match r {
            Ok(Ok(true)) => {
                log("m-files: file chosen");
                Ok(())
            }
            Ok(Ok(false)) => {
                log("m-files: cancelled");
                Err(E_CANCELLED.into())
            }
            other => {
                log(&format!("m-files could not run, using the Windows dialog: {:?}", other.map(|x| x.err())));
                unsafe { self.inner.Show(hwndowner) } // m-files unavailable: the normal Windows dialog
            }
        }
    }
}

impl IFileDialog_Impl for Wrapper_Impl {
    fn SetFileTypes(&self, cfiletypes: u32, rgfilterspec: *const COMDLG_FILTERSPEC) -> Result<()> {
        let specs = if rgfilterspec.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(rgfilterspec, cfiletypes as usize) } };
        if let Ok(mut s) = self.state.lock() {
            s.filters = specs.iter().map(|f| (pcwstr_to_string(PCWSTR(f.pszName.0)), pcwstr_to_string(PCWSTR(f.pszSpec.0)))).collect();
        }
        unsafe { self.inner.SetFileTypes(specs) }
    }
    fn SetFileTypeIndex(&self, ifiletype: u32) -> Result<()> {
        if let Ok(mut s) = self.state.lock() {
            s.type_index = ifiletype;
        }
        unsafe { self.inner.SetFileTypeIndex(ifiletype) }
    }
    fn GetFileTypeIndex(&self) -> Result<u32> {
        unsafe { self.inner.GetFileTypeIndex() }
    }
    fn Advise(&self, pfde: Option<&IFileDialogEvents>) -> Result<u32> {
        unsafe { self.inner.Advise(pfde) }
    }
    fn Unadvise(&self, dwcookie: u32) -> Result<()> {
        unsafe { self.inner.Unadvise(dwcookie) }
    }
    fn SetOptions(&self, fos: FILEOPENDIALOGOPTIONS) -> Result<()> {
        unsafe { self.inner.SetOptions(fos) }
    }
    fn GetOptions(&self) -> Result<FILEOPENDIALOGOPTIONS> {
        unsafe { self.inner.GetOptions() }
    }
    fn SetDefaultFolder(&self, psi: Option<&IShellItem>) -> Result<()> {
        if let (Some(i), Ok(mut s)) = (psi, self.state.lock()) {
            if s.folder.is_none() {
                s.folder = item_path(i);
            }
        }
        unsafe { self.inner.SetDefaultFolder(psi) }
    }
    fn SetFolder(&self, psi: Option<&IShellItem>) -> Result<()> {
        if let (Some(i), Ok(mut s)) = (psi, self.state.lock()) {
            s.folder = item_path(i);
        }
        unsafe { self.inner.SetFolder(psi) }
    }
    fn GetFolder(&self) -> Result<IShellItem> {
        unsafe { self.inner.GetFolder() }
    }
    fn GetCurrentSelection(&self) -> Result<IShellItem> {
        unsafe { self.inner.GetCurrentSelection() }
    }
    fn SetFileName(&self, pszname: &PCWSTR) -> Result<()> {
        unsafe { self.inner.SetFileName(*pszname) }
    }
    fn GetFileName(&self) -> Result<PWSTR> {
        unsafe { self.inner.GetFileName() }
    }
    fn SetTitle(&self, psztitle: &PCWSTR) -> Result<()> {
        if let Ok(mut s) = self.state.lock() {
            s.title = pcwstr_to_string(*psztitle);
        }
        unsafe { self.inner.SetTitle(*psztitle) }
    }
    fn SetOkButtonLabel(&self, psztext: &PCWSTR) -> Result<()> {
        unsafe { self.inner.SetOkButtonLabel(*psztext) }
    }
    fn SetFileNameLabel(&self, pszlabel: &PCWSTR) -> Result<()> {
        unsafe { self.inner.SetFileNameLabel(*pszlabel) }
    }
    fn GetResult(&self) -> Result<IShellItem> {
        let first = self.state.lock().ok().and_then(|s| s.results.first().cloned());
        match first {
            Some(p) => unsafe {
                let w: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
                SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None)
            },
            None => unsafe { self.inner.GetResult() },
        }
    }
    fn AddPlace(&self, psi: Option<&IShellItem>, fdap: FDAP) -> Result<()> {
        unsafe { self.inner.AddPlace(psi, fdap) }
    }
    fn SetDefaultExtension(&self, pszdefaultextension: &PCWSTR) -> Result<()> {
        unsafe { self.inner.SetDefaultExtension(*pszdefaultextension) }
    }
    fn Close(&self, hr: HRESULT) -> Result<()> {
        unsafe { self.inner.Close(hr) }
    }
    fn SetClientGuid(&self, guid: *const GUID) -> Result<()> {
        unsafe { self.inner.SetClientGuid(guid) }
    }
    fn ClearClientData(&self) -> Result<()> {
        unsafe { self.inner.ClearClientData() }
    }
    fn SetFilter(&self, pfilter: Option<&IShellItemFilter>) -> Result<()> {
        unsafe { self.inner.SetFilter(pfilter) }
    }
}

impl IFileOpenDialog_Impl for Wrapper_Impl {
    fn GetResults(&self) -> Result<IShellItemArray> {
        let paths = self.state.lock().map(|s| s.results.clone()).unwrap_or_default();
        if paths.is_empty() { unsafe { self.inner.GetResults() } } else { items_to_array(&paths) }
    }
    fn GetSelectedItems(&self) -> Result<IShellItemArray> {
        let paths = self.state.lock().map(|s| s.results.clone()).unwrap_or_default();
        if paths.is_empty() { unsafe { self.inner.GetSelectedItems() } } else { items_to_array(&paths) }
    }
}
