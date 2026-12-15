//! Test harness: loads m_files_picker.dll directly (no registry change), asks it for the Open dialog and prints
//! what the dialog returns. Add "picker_test.exe" to apps= in m-files-picker.txt to exercise the wrapper.
use std::ffi::c_void;
use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;

const CLSID: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4dde_A5A1_60F82A20AEF7);

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    unsafe {
        if std::env::args().nth(1).as_deref() == Some("com") {
            // the real path every program uses: CoCreateInstance through the registry
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let dlg: IFileOpenDialog = CoCreateInstance(&CLSID, None, CLSCTX_INPROC_SERVER).expect("CoCreateInstance");
            let loaded = GetModuleHandleW(PCWSTR(w("m_files_picker.dll").as_ptr())).is_ok();
            let genuine = dlg.cast::<IFileDialogCustomize>().is_ok();
            println!("registry override active (m_files_picker.dll loaded): {loaded}; genuine Windows object (passthrough): {genuine}");
            return;
        }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let dll = std::env::args().nth(1).expect("usage: picker_test <path to m_files_picker.dll> [multi]");
        let multi = std::env::args().nth(2).as_deref() == Some("multi");
        let h = LoadLibraryW(PCWSTR(w(&dll).as_ptr())).expect("load dll");
        let f = GetProcAddress(h, windows::core::s!("DllGetClassObject")).expect("export");
        let f: unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> windows::core::HRESULT = std::mem::transmute(f);
        let mut raw: *mut c_void = std::ptr::null_mut();
        f(&CLSID, &IClassFactory::IID, &mut raw).ok().expect("class object");
        let factory = IClassFactory::from_raw(raw);
        let dlg: IFileOpenDialog = factory.CreateInstance(None).expect("create dialog");
        if std::env::args().nth(2).as_deref() == Some("noshow") {
            // create the dialog only, to prove a program that is not on the list still gets a working Windows dialog
            let o = dlg.GetOptions().unwrap();
            let genuine = dlg.cast::<IFileDialog>().is_ok() && dlg.cast::<IFileDialogCustomize>().is_ok();
            println!("created; options={:#x}; supports IFileDialogCustomize (genuine object): {}", o.0, genuine);
            return;
        }
        let (n1, s1, n2, s2) = (w("Images"), w("*.png;*.jpg"), w("All files"), w("*.*"));
        let specs = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(n1.as_ptr()), pszSpec: PCWSTR(s1.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(n2.as_ptr()), pszSpec: PCWSTR(s2.as_ptr()) },
        ];
        dlg.SetFileTypes(&specs).unwrap();
        dlg.SetTitle(PCWSTR(w("Pick something").as_ptr())).unwrap();
        if let Some(folder) = std::env::args().nth(3) {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w(&folder).as_ptr()), None).unwrap();
            dlg.SetFolder(&item).unwrap();
        }
        if multi {
            let o = dlg.GetOptions().unwrap();
            dlg.SetOptions(o | FOS_ALLOWMULTISELECT).unwrap();
        }
        match dlg.Show(None) {
            Ok(()) => {
                let arr = dlg.GetResults().unwrap();
                let n = arr.GetCount().unwrap();
                println!("picked {n}");
                for i in 0..n {
                    let it = arr.GetItemAt(i).unwrap();
                    let s = it.GetDisplayName(SIGDN_FILESYSPATH).unwrap();
                    println!("  {}", s.to_string().unwrap());
                }
                let one = dlg.GetResult().unwrap();
                println!("GetResult: {}", one.GetDisplayName(SIGDN_FILESYSPATH).unwrap().to_string().unwrap());
            }
            Err(e) => println!("Show returned {:?}", e.code()),
        }
    }
}
