//! m-files core: everything that touches the disk, no UI.
//!
//! Functions and plain data structs only. `ui.rs` (desktop app) and `cli.rs` (terminal) both build on this.
//! Errors meant for the user are returned as `Err(String)` with a ready-to-show message.
//! `db.json` (next to the exe, or the project folder while developing) holds the saved settings.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::SystemTime;

// --------------------------------------------------------------------------
// Data
// --------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    /// Online-only placeholder (Google Drive, OneDrive...): listed from metadata, content not on this PC yet.
    pub cloud: bool,
    /// Search by contents: the first matching line ("line 12: ..."); empty otherwise.
    pub hit: String,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: PathBuf,   // C:\
    pub letter: char,
    pub label: String,   // volume label, may be empty
    pub kind: u32,       // GetDriveType value
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ViewMode {
    Details,
    List,
    Tiles,
}

/// Saved between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Db {
    pub last_path: Option<String>, // None = This PC
    pub view: ViewMode,
    pub show_hidden: bool,
    pub sort_key: SortKey,
    pub sort_asc: bool,
    pub dark: bool,
    pub pinned: Vec<String>,
    pub window: Option<[f32; 4]>, // x, y, w, h
}

impl Default for Db {
    fn default() -> Self {
        Db {
            last_path: None,
            view: ViewMode::Details,
            show_hidden: false,
            sort_key: SortKey::Name,
            sort_asc: true,
            dark: false,
            pinned: vec![],
            window: None,
        }
    }
}

pub fn db_path() -> PathBuf {
    // Next to the exe if writable there (installed), else the project folder.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // While developing the exe lives in target\debug|release; keep db.json in the project root.
            let in_target = dir.ancestors().any(|a| a.file_name().map_or(false, |n| n == "target"));
            if in_target {
                if let Some(root) = dir.ancestors().find(|a| a.join("Cargo.toml").exists()) {
                    return root.join("db.json");
                }
            }
            return dir.join("db.json");
        }
    }
    PathBuf::from("db.json")
}

pub fn load_db() -> Db {
    let p = db_path();
    match fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}')).unwrap_or_else(|_| {
            let _ = fs::rename(&p, p.with_extension("corrupt.json"));
            Db::default()
        }),
        Err(_) => Db::default(),
    }
}

pub fn save_db(db: &Db) {
    if let Ok(s) = serde_json::to_string_pretty(db) {
        let _ = fs::write(db_path(), s);
    }
}

// --------------------------------------------------------------------------
// Windows helpers
// --------------------------------------------------------------------------

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub const DRIVE_REMOVABLE: u32 = 2;
pub const DRIVE_FIXED: u32 = 3;
pub const DRIVE_REMOTE: u32 = 4;
pub const DRIVE_CDROM: u32 = 5;
pub const DRIVE_RAMDISK: u32 = 6;

pub fn list_drives() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    let mut out = vec![];
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = PathBuf::from(format!("{}:\\", letter));
        let w = wide(root.as_os_str());
        let kind = unsafe { GetDriveTypeW(w.as_ptr()) };
        let mut label = [0u16; 261];
        let mut label_s = String::new();
        let (mut total, mut free) = (0u64, 0u64);
        {
            let ok = unsafe {
                GetVolumeInformationW(
                    w.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if ok != 0 {
                label_s = from_wide(&label);
            }
            let mut avail = 0u64;
            let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
            if ok == 0 {
                total = 0;
                free = 0;
            }
        }
        out.push(Drive { root, letter, label: label_s, kind, total, free });
    }
    out
}

pub fn drive_title(d: &Drive) -> String {
    let base = if !d.label.is_empty() {
        d.label.clone()
    } else {
        match d.kind {
            DRIVE_REMOVABLE => "Removable Disk".into(),
            DRIVE_REMOTE => "Network Drive".into(),
            DRIVE_CDROM => "CD Drive".into(),
            DRIVE_RAMDISK => "RAM Disk".into(),
            _ => "Local Disk".into(),
        }
    };
    format!("{} ({}:)", base, d.letter)
}

/// Desktop, Documents, Downloads, Music, Pictures, Videos (the "Folders" block of This PC).
pub fn known_folders() -> Vec<(String, PathBuf)> {
    let home = match std::env::var_os("USERPROFILE") {
        Some(h) => PathBuf::from(h),
        None => return vec![],
    };
    let mut out = vec![];
    for (name, sub) in [
        ("Desktop", "Desktop"),
        ("Downloads", "Downloads"),
        ("Documents", "Documents"),
        ("Pictures", "Pictures"),
        ("Music", "Music"),
        ("Videos", "Videos"),
    ] {
        let mut p = home.join(sub);
        if !p.is_dir() {
            // OneDrive-redirected folders
            for key in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
                if let Some(od) = std::env::var_os(key) {
                    let q = PathBuf::from(od).join(sub);
                    if q.is_dir() {
                        p = q;
                        break;
                    }
                }
            }
        }
        if p.is_dir() {
            out.push((name.to_string(), p));
        }
    }
    out.push(("User".to_string(), home));
    out
}

pub fn open_item(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let op = wide("open".as_ref());
    let p = wide(path.as_os_str());
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if (r as isize) > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open {}", path.display()))
    }
}

/// Open Windows' own Properties sheet (used from the context menu on files).
pub fn show_in_explorer(path: &Path) {
    // m-files-guard (the helper that sends Explorer's folder windows to m-files) lets this one window through
    // when it sees a fresh allow_explorer file.
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        let dir = Path::new(&base).join("m-files");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("allow_explorer"), b"1");
    }
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn();
}

pub fn open_terminal(dir: &Path) {
    if is_remote(dir) {
        return open_remote_terminal(dir);
    }
    let _ = std::process::Command::new("cmd.exe")
        .args(["/c", "start", "", "/d"])
        .arg(dir)
        .arg("powershell.exe")
        .spawn();
}

/// Move to the Recycle Bin (undoable). Falls back to an error if Windows refuses.
pub fn recycle(paths: &[PathBuf]) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    if paths.is_empty() {
        return Ok(());
    }
    let mut from: Vec<u16> = vec![];
    for p in paths {
        from.extend(wide(p.as_os_str()));
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 {
        Err(format!("Could not move to Recycle Bin (code {r}). The item may be in use or protected."))
    } else {
        Ok(())
    }
}

// --------------------------------------------------------------------------
// Listing, sorting, search
// --------------------------------------------------------------------------

pub fn entry_from(path: &Path, md: &fs::Metadata) -> Entry {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let attrs = md.file_attributes();
    Entry {
        name,
        path: path.to_path_buf(),
        is_dir: md.is_dir(),
        size: if md.is_dir() { 0 } else { md.len() },
        modified: md.modified().ok(),
        hidden: attrs & 0x2 != 0 || attrs & 0x4 != 0, // HIDDEN or SYSTEM
        cloud: is_online_only(attrs) || (!md.is_dir() && is_cloud_doc(&name_for_cloud(path))),
        hit: String::new(),
    }
}

fn name_for_cloud(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Google Drive's Docs, Sheets, Slides... are stubs that open the online document in the browser.
pub fn is_cloud_doc(name: &str) -> bool {
    matches!(ext_of(name).as_str(), "gdoc" | "gsheet" | "gslides" | "gform" | "gdraw" | "gtable" | "gsite" | "gmap" | "gjam" | "gscript")
}

/// OFFLINE, RECALL_ON_OPEN or RECALL_ON_DATA_ACCESS: opening the file makes the sync client download it.
pub fn is_online_only(attrs: u32) -> bool {
    attrs & (0x1000 | 0x40000 | 0x400000) != 0
}

/// Read a folder in batches so a slow folder (network, Google Drive) can show rows as they arrive.
/// `on_batch` returns false to stop early (the user already moved on). Never touches file contents,
/// so online-only files are listed without being downloaded.
pub fn list_dir_stream(dir: &Path, show_hidden: bool, on_batch: &mut dyn FnMut(Vec<Entry>) -> bool) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("Cannot open {}: {}", dir.display(), e))?;
    let mut buf: Vec<Entry> = vec![];
    let mut last = std::time::Instant::now();
    let mut first = true;
    for de in rd.flatten() {
        let p = de.path();
        // The dir entry already carries size, dates and attributes from the directory scan (no extra
        // disk call per file). Only links are followed, so a shortcut to a folder still opens as a folder.
        let md = match de.metadata() {
            Ok(m) if m.file_type().is_symlink() || m.file_attributes() & 0x400 != 0 => fs::metadata(&p).unwrap_or(m),
            Ok(m) => m,
            Err(_) => continue,
        };
        let e = entry_from(&p, &md);
        if e.hidden && !show_hidden {
            continue;
        }
        buf.push(e);
        let due = if first { buf.len() >= 300 || last.elapsed().as_millis() >= 60 } else { buf.len() >= 4000 || last.elapsed().as_millis() >= 120 };
        if due {
            first = false;
            last = std::time::Instant::now();
            if !on_batch(std::mem::take(&mut buf)) {
                return Ok(());
            }
        }
    }
    if !buf.is_empty() {
        on_batch(buf);
    }
    Ok(())
}

pub fn list_dir(dir: &Path, show_hidden: bool) -> Result<Vec<Entry>, String> {
    let mut out = vec![];
    list_dir_stream(dir, show_hidden, &mut |b| {
        out.extend(b);
        true
    })?;
    Ok(out)
}

pub fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// Explorer-style natural order: "file2" before "file10", case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() { na.push(c); ai.next(); } else { break; }
                }
                let mut nb = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() { nb.push(c); bi.next(); } else { break; }
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

pub fn sort_entries(v: &mut [Entry], key: SortKey, asc: bool) {
    v.sort_by(|a, b| {
        // Folders always first, like Explorer.
        let o = b.is_dir.cmp(&a.is_dir);
        if o != Ordering::Equal {
            return o;
        }
        let o = match key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Size => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Type => type_name(a).to_lowercase().cmp(&type_name(b).to_lowercase()).then_with(|| natural_cmp(&a.name, &b.name)),
        };
        if asc { o } else { o.reverse() }
    });
}

pub fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

pub fn type_name(e: &Entry) -> String {
    if e.is_dir {
        return "File folder".into();
    }
    let ext = ext_of(&e.name);
    let known = match ext.as_str() {
        "" => return "File".into(),
        "txt" => "Text Document",
        "md" => "Markdown File",
        "pdf" => "PDF Document",
        "doc" | "docx" => "Word Document",
        "xls" | "xlsx" => "Excel Worksheet",
        "ppt" | "pptx" => "PowerPoint Presentation",
        "csv" => "CSV File",
        "json" => "JSON File",
        "xml" => "XML File",
        "html" | "htm" => "HTML Document",
        "css" => "CSS File",
        "js" => "JavaScript File",
        "py" => "Python File",
        "rs" => "Rust Source File",
        "toml" => "TOML File",
        "exe" => "Application",
        "dll" => "Application extension",
        "bat" | "cmd" => "Windows Batch File",
        "ps1" => "PowerShell Script",
        "lnk" => "Shortcut",
        "iso" => "Disc Image File",
        "zip" => "Compressed (zipped) Folder",
        "7z" | "rar" | "gz" | "tar" => "Archive",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" => return format!("{} File", ext.to_uppercase()),
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" => return format!("{} Audio File", ext.to_uppercase()),
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" => return format!("{} Video File", ext.to_uppercase()),
        _ => return format!("{} File", ext.to_uppercase()),
    };
    known.into()
}

/// A single-glyph icon for the entry. Plain text so no icon files are needed.
pub fn icon_for(e: &Entry) -> &'static str {
    if e.is_dir {
        return "📁";
    }
    match ext_of(&e.name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff" => "🖼",
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" => "🎵",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" => "🎬",
        "zip" | "7z" | "rar" | "gz" | "tar" | "iso" => "📦",
        "exe" | "msi" | "bat" | "cmd" | "ps1" => "⚙",
        "html" | "htm" => "🌐",
        "lnk" => "🔗",
        "pdf" | "doc" | "docx" | "txt" | "md" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" => "📄",
        "py" | "rs" | "js" | "json" | "toml" | "xml" | "css" | "c" | "cpp" | "h" | "java" => "📝",
        _ => "📄",
    }
}

pub fn fmt_size(n: u64) -> String {
    // Explorer's Size column shows KB rounded up for files; this is the readable form used everywhere else.
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{} B", n);
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 100.0 { format!("{:.0} {}", v, U[i]) } else if v >= 10.0 { format!("{:.1} {}", v, U[i]) } else { format!("{:.2} {}", v, U[i]) }
}

pub fn fmt_date(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => chrono::DateTime::<chrono::Local>::from(t).format("%d-%m-%Y %H:%M").to_string(),
        None => String::new(),
    }
}

/// Recursive name search under `root`. Streams hits through `on_hit`; stops at `limit` hits or when `cancel` is set.
pub fn search(root: &Path, query: &str, show_hidden: bool, limit: usize, cancel: &AtomicBool, on_hit: &mut dyn FnMut(Entry)) {
    let q = query.to_lowercase();
    let mut stack = vec![root.to_path_buf()];
    let mut hits = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(AtomicOrdering::Relaxed) {
            return;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for de in rd.flatten() {
            if cancel.load(AtomicOrdering::Relaxed) {
                return;
            }
            let md = match de.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let p = de.path();
            let e = entry_from(&p, &md);
            if e.hidden && !show_hidden {
                continue;
            }
            if e.name.to_lowercase().contains(&q) {
                on_hit(e.clone());
                hits += 1;
                if hits >= limit {
                    return;
                }
            }
            // Don't follow junctions/symlinks (reparse point 0x400) to avoid loops.
            if md.is_dir() && md.file_attributes() & 0x400 == 0 {
                stack.push(p);
            }
        }
    }
}

// --------------------------------------------------------------------------
// File operations
// --------------------------------------------------------------------------

fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// "New folder", "New folder (2)", ... first name not taken in `dir`.
pub fn unique_name(dir: &Path, base: &str) -> String {
    if !dir.join(base).exists() {
        return base.to_string();
    }
    let (stem, ext) = split_name(base);
    for n in 2.. {
        let cand = format!("{} ({}){}", stem, n, ext);
        if !dir.join(&cand).exists() {
            return cand;
        }
    }
    unreachable!()
}

/// Name for a pasted copy: same name if free, else "name - Copy", "name - Copy (2)", ...
pub fn copy_name(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let (stem, ext) = split_name(name);
    let first = format!("{} - Copy{}", stem, ext);
    if !dir.join(&first).exists() {
        return first;
    }
    for n in 2.. {
        let cand = format!("{} - Copy ({}){}", stem, n, ext);
        if !dir.join(&cand).exists() {
            return cand;
        }
    }
    unreachable!()
}

pub fn valid_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("A name cannot be empty.".into());
    }
    if name.chars().any(|c| "\\/:*?\"<>|".contains(c)) {
        return Err("A name can't contain any of the following characters:  \\ / : * ? \" < > |".into());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("A name cannot end with a period or a space.".into());
    }
    Ok(())
}

pub fn new_folder(dir: &Path) -> Result<PathBuf, String> {
    let p = dir.join(unique_name(dir, "New folder"));
    fs::create_dir(&p).map_err(|e| format!("Could not create folder: {e}"))?;
    Ok(p)
}

pub fn new_file(dir: &Path, base: &str) -> Result<PathBuf, String> {
    let p = dir.join(unique_name(dir, base));
    fs::File::create(&p).map_err(|e| format!("Could not create file: {e}"))?;
    Ok(p)
}

pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    valid_name(new_name)?;
    let parent = path.parent().ok_or("Cannot rename a drive.")?;
    let dest = parent.join(new_name);
    if dest == path {
        return Ok(dest);
    }
    // Case-only renames are fine on Windows; anything else must not clobber an existing item.
    if dest.exists() && dest.to_string_lossy().to_lowercase() != path.to_string_lossy().to_lowercase() {
        return Err(format!("\"{}\" already exists here.", new_name));
    }
    fs::rename(path, &dest).map_err(|e| format!("Could not rename: {e}"))?;
    Ok(dest)
}

pub fn delete_permanent(paths: &[PathBuf]) -> Result<(), String> {
    for p in paths {
        let md = fs::symlink_metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let r = if md.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) };
        r.map_err(|e| format!("Could not delete {}: {e}", p.display()))?;
    }
    Ok(())
}

pub fn copy_recursive(src: &Path, dest: &Path) -> Result<(), String> {
    let md = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if md.is_dir() {
        if dest.starts_with(src) {
            return Err("Cannot copy a folder into itself.".into());
        }
        fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        for de in fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?.flatten() {
            copy_recursive(&de.path(), &dest.join(de.file_name()))?;
        }
    } else {
        fs::copy(src, dest).map_err(|e| format!("Could not copy {}: {e}", src.display()))?;
    }
    Ok(())
}

/// Copy (or move when `cut`) `items` into `dest`. Returns the new paths.
pub fn paste(items: &[PathBuf], dest: &Path, cut: bool) -> Result<Vec<PathBuf>, String> {
    let mut made = vec![];
    for src in items {
        let name = src.file_name().ok_or("Cannot paste a drive.")?.to_string_lossy().into_owned();
        if cut && src.parent() == Some(dest) {
            made.push(src.clone()); // moving into the folder it is already in: nothing to do
            continue;
        }
        if src.is_dir() && dest.starts_with(src) {
            return Err(format!("Cannot move or copy \"{}\" into itself.", name));
        }
        let target = dest.join(copy_name(dest, &name));
        if cut {
            if fs::rename(src, &target).is_err() {
                // Different volume: copy then delete.
                copy_recursive(src, &target)?;
                delete_permanent(&[src.clone()])?;
            }
        } else {
            copy_recursive(src, &target)?;
        }
        made.push(target);
    }
    Ok(made)
}

/// Total size and counts of a folder, updated live so the UI can show progress.
pub fn folder_stats(root: &Path, bytes: &AtomicU64, files: &AtomicU64, folders: &AtomicU64, cancel: &AtomicBool) {
    let mut stack = vec![root.to_path_buf()];
    let mut seen: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = stack.pop() {
        if cancel.load(AtomicOrdering::Relaxed) || !seen.insert(dir.clone()) {
            return;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for de in rd.flatten() {
            let md = match de.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if md.is_dir() {
                if md.file_attributes() & 0x400 == 0 {
                    folders.fetch_add(1, AtomicOrdering::Relaxed);
                    stack.push(de.path());
                }
            } else {
                files.fetch_add(1, AtomicOrdering::Relaxed);
                bytes.fetch_add(md.len(), AtomicOrdering::Relaxed);
            }
        }
    }
}

pub fn subdirs(dir: &Path, show_hidden: bool) -> Vec<PathBuf> {
    let mut v: Vec<Entry> = list_dir(dir, show_hidden).unwrap_or_default().into_iter().filter(|e| e.is_dir).collect();
    sort_entries(&mut v, SortKey::Name, true);
    v.into_iter().map(|e| e.path).collect()
}

/// Parse text typed in the address bar. `Ok(None)` = This PC.
pub fn parse_location(text: &str) -> Result<Option<PathBuf>, String> {
    let t = text.trim().trim_matches('"');
    if t.is_empty() || t.eq_ignore_ascii_case("this pc") || t.eq_ignore_ascii_case("computer") {
        return Ok(None);
    }
    if let Some(rest) = t.strip_prefix("ssh://").or_else(|| t.strip_prefix("SSH://")) {
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if host.is_empty() {
            return Err("Type a server name after ssh://".into());
        }
        return Ok(Some(remote_make(&canonical_host(host), path)));
    }
    if t.len() > 6 && t[..6].eq_ignore_ascii_case("zip://") {
        let (a, inner) = zip_split(Path::new(t));
        return if a.is_file() { Ok(Some(zip_make(&a, &inner))) } else { Err(format!("Cannot find the archive {}", a.display())) };
    }
    // %VAR% expansion
    let mut s = t.to_string();
    while let (Some(a), Some(b)) = (s.find('%'), s.rfind('%')) {
        if a == b {
            break;
        }
        let var = &s[a + 1..b];
        let val = std::env::var(var).unwrap_or_default();
        s = format!("{}{}{}", &s[..a], val, &s[b + 1..]);
    }
    let mut p = PathBuf::from(&s);
    if s.len() == 2 && s.ends_with(':') {
        p = PathBuf::from(format!("{}\\", s));
    }
    if p.exists() {
        Ok(Some(p))
    } else {
        Err(format!("Windows can't find '{}'. Check the spelling and try again.", t))
    }
}

pub fn shared_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

// --------------------------------------------------------------------------
// SSH servers
//
// A remote location is a PathBuf holding "ssh://<host alias>/<absolute remote path>", for example
// "ssh://myserver/mnt/data". The alias comes from ~/.ssh/config, so the user's keys, ports and
// users are used as they are. Everything goes through the OpenSSH `ssh` and `scp` programs; nothing
// is stored. Read-only: browse, open (downloads to a temp folder first) and copy down to a local folder.
// --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct SshHost {
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: String,
}

pub fn is_remote(p: &Path) -> bool {
    p.to_string_lossy().starts_with("ssh://")
}

/// "ssh://host/a/b" -> ("host", "/a/b"). The path part always starts with "/" and has no trailing one (except root).
pub fn remote_split(p: &Path) -> (String, String) {
    let s = p.to_string_lossy().replace('\\', "/");
    let rest = match s.strip_prefix("ssh:") {
        Some(r) => r.trim_start_matches('/'), // tolerate "ssh:/h" if something collapsed the slashes
        None => s.as_str(),
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let mut path = path.to_string();
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path.is_empty() {
        path.push('/');
    }
    (host.to_string(), path)
}

pub fn remote_make(host: &str, path: &str) -> PathBuf {
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    PathBuf::from(format!("ssh://{host}{path}"))
}

pub fn remote_root(host: &str) -> PathBuf {
    remote_make(host, "/")
}

pub fn remote_join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{}/{}", dir.trim_end_matches('/'), name) }
}

/// Parent folder, or None when already at the server's root (the UI then goes back to This PC).
pub fn remote_parent(p: &Path) -> Option<PathBuf> {
    let (host, path) = remote_split(p);
    if path == "/" {
        return None;
    }
    let cut = path.rfind('/').unwrap_or(0);
    Some(remote_make(&host, if cut == 0 { "/" } else { &path[..cut] }))
}

pub fn remote_name(p: &Path) -> String {
    let (host, path) = remote_split(p);
    if path == "/" { host } else { path.rsplit('/').next().unwrap_or("").to_string() }
}

/// One physical server (same address and port) and the logins ("users") the config has for it.
#[derive(Clone, Debug)]
pub struct SshServer {
    pub name: String,     // the first alias for this address, e.g. "myserver"
    pub hostname: String, // address
    pub logins: Vec<SshHost>,
}

/// Group the config hosts by address (and port), in file order: several aliases for one machine with
/// different users (root, deploy, ...) become one server with several logins.
pub fn group_servers(hosts: &[SshHost]) -> Vec<SshServer> {
    let mut out: Vec<SshServer> = vec![];
    for h in hosts {
        let same = |s: &SshServer| s.hostname.eq_ignore_ascii_case(&h.hostname) && s.logins[0].port == h.port;
        match out.iter_mut().find(|s| same(s)) {
            Some(s) => s.logins.push(h.clone()),
            None => out.push(SshServer { name: h.alias.clone(), hostname: h.hostname.clone(), logins: vec![h.clone()] }),
        }
    }
    out
}

/// Hosts from ~/.ssh/config (wildcard patterns skipped), in file order.
pub fn parse_ssh_config(text: &str) -> Vec<SshHost> {
    let mut out: Vec<SshHost> = vec![];
    let mut current: Vec<usize> = vec![]; // indexes of the Host block being read
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let key = it.next().unwrap_or("").to_lowercase();
        let val = it.next().unwrap_or("").trim().trim_start_matches('=').trim().trim_matches('"').to_string();
        if key == "host" {
            current.clear();
            for a in val.split_whitespace() {
                if a.contains('*') || a.contains('?') || a.starts_with('!') {
                    continue;
                }
                out.push(SshHost { alias: a.to_string(), hostname: a.to_string(), user: String::new(), port: String::new() });
                current.push(out.len() - 1);
            }
        } else if key == "match" {
            current.clear();
        } else {
            for &i in &current {
                match key.as_str() {
                    "hostname" => out[i].hostname = val.clone(),
                    "user" => out[i].user = val.clone(),
                    "port" => out[i].port = val.clone(),
                    _ => {}
                }
            }
        }
    }
    out
}

pub fn ssh_hosts() -> Vec<SshHost> {
    let home = match std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        Some(h) => PathBuf::from(h),
        None => return vec![],
    };
    match fs::read_to_string(home.join(".ssh").join("config")) {
        Ok(t) => parse_ssh_config(t.trim_start_matches('\u{feff}')),
        Err(_) => vec![],
    }
}

/// Use the alias exactly as written in the config, whatever case the user typed.
pub fn canonical_host(host: &str) -> String {
    ssh_hosts().into_iter().find(|h| h.alias.eq_ignore_ascii_case(host)).map(|h| h.alias).unwrap_or_else(|| host.to_string())
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn run_ssh(host: &str, remote_cmd: &str) -> Result<std::process::Output, String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=12", "-o", "ServerAliveInterval=15", host, remote_cmd])
        .creation_flags(0x0800_0000) // no console window
        .output()
        .map_err(|e| format!("Could not run ssh: {e}. Is the OpenSSH client installed?"))
}

fn ssh_error(host: &str, stderr: &[u8]) -> String {
    let t = String::from_utf8_lossy(stderr).trim().to_string();
    let t = if t.is_empty() { "no answer".to_string() } else { t };
    format!("Could not read from \"{host}\": {t}")
}

/// Records are NUL-separated "<type><link type>\t<size>\t<mtime>\t<name>" from GNU find -printf.
pub fn parse_find_output(host: &str, dir: &str, out: &[u8], show_hidden: bool) -> Vec<Entry> {
    let mut v = vec![];
    for rec in out.split(|&b| b == 0) {
        if rec.is_empty() {
            continue;
        }
        let rec = String::from_utf8_lossy(rec);
        let mut f = rec.splitn(4, '\t');
        let (ty, size, mt, name) = match (f.next(), f.next(), f.next(), f.next()) {
            (Some(a), Some(b), Some(c), Some(d)) => (a, b, c, d),
            _ => continue,
        };
        let hidden = name.starts_with('.');
        if hidden && !show_hidden {
            continue;
        }
        let is_dir = ty.starts_with('d') || ty.ends_with('d'); // real folder, or a link that points to one
        v.push(Entry {
            name: name.to_string(),
            path: remote_make(host, &remote_join(dir, name)),
            is_dir,
            size: if is_dir { 0 } else { size.parse().unwrap_or(0) },
            modified: mt.parse::<f64>().ok().map(|s| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs_f64(s.max(0.0))),
            hidden,
            cloud: false,
            hit: String::new(),
        });
    }
    v
}

/// Fallback for SFTP-only accounts: parse `ls -la` lines from the sftp program. Symlinks show as files.
pub fn parse_sftp_ls(host: &str, dir: &str, text: &str, show_hidden: bool) -> Vec<Entry> {
    let mut v = vec![];
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with("sftp>") || line.len() < 10 {
            continue;
        }
        // perms links owner group size month day time/year name...
        let mut rest = line;
        let mut toks: Vec<&str> = vec![];
        for _ in 0..8 {
            rest = rest.trim_start();
            match rest.find(char::is_whitespace) {
                Some(i) => {
                    toks.push(&rest[..i]);
                    rest = &rest[i..];
                }
                None => break,
            }
        }
        if toks.len() < 8 {
            continue;
        }
        let name = rest.trim_start();
        let first = toks[0].chars().next().unwrap_or('-');
        if !"-dl".contains(first) || name == "." || name == ".." || name.is_empty() {
            continue;
        }
        let name = if first == 'l' { name.split(" -> ").next().unwrap_or(name) } else { name };
        let hidden = name.starts_with('.');
        if hidden && !show_hidden {
            continue;
        }
        let is_dir = first == 'd';
        v.push(Entry {
            name: name.to_string(),
            path: remote_make(host, &remote_join(dir, name)),
            is_dir,
            size: if is_dir { 0 } else { toks[4].parse().unwrap_or(0) },
            modified: parse_ls_date(toks[5], toks[6], toks[7]),
            hidden,
            cloud: false,
            hit: String::new(),
        });
    }
    v
}

fn parse_ls_date(mon: &str, day: &str, time_or_year: &str) -> Option<SystemTime> {
    use chrono::{Datelike, TimeZone};
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let m = months.iter().position(|x| x.eq_ignore_ascii_case(mon))? as u32 + 1;
    let d: u32 = day.parse().ok()?;
    let now = chrono::Local::now();
    let (year, hh, mm) = if let Some((h, mi)) = time_or_year.split_once(':') {
        let (h, mi): (u32, u32) = (h.parse().ok()?, mi.parse().ok()?);
        let mut y = now.year();
        // ls prints a time instead of a year for dates in the last 6 months, so a "future" date is last year's
        if chrono::NaiveDate::from_ymd_opt(y, m, d)? > now.date_naive() {
            y -= 1;
        }
        (y, h, mi)
    } else {
        (time_or_year.parse().ok()?, 0, 0)
    };
    let dt = chrono::Local.with_ymd_and_hms(year, m, d, hh, mm, 0).single()?;
    Some(dt.into())
}

fn sftp_only_hosts() -> &'static std::sync::Mutex<HashSet<String>> {
    static CELL: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

fn sftp_list(host: &str, dir: &str, show_hidden: bool) -> Result<Vec<Entry>, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new("sftp")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=12", "-b", "-", host])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not run sftp: {e}"))?;
    let quoted = format!("\"{}\"", dir.replace('\\', "\\\\").replace('"', "\\\""));
    if let Some(mut si) = child.stdin.take() {
        let _ = writeln!(si, "ls -la {quoted}");
    }
    let out = child.wait_with_output().map_err(|e| format!("sftp failed: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let entries = parse_sftp_ls(host, dir, &text, show_hidden);
    if !out.status.success() && entries.is_empty() {
        return Err(ssh_error(host, &out.stderr));
    }
    Ok(entries)
}

/// List a remote folder. Tries a fast shell `find` first; accounts that only allow SFTP (chrooted
/// accounts) are remembered and listed through sftp instead.
pub fn remote_list(host: &str, dir: &str, show_hidden: bool) -> Result<Vec<Entry>, String> {
    if sftp_only_hosts().lock().map(|s| s.contains(host)).unwrap_or(false) {
        return sftp_list(host, dir, show_hidden);
    }
    let cmd = format!("find {} -mindepth 1 -maxdepth 1 -printf '%y%Y\\t%s\\t%T@\\t%f\\0'", sh_quote(dir));
    let out = run_ssh(host, &cmd)?;
    let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
    // Chrooted SFTP-only accounts answer with a notice (on either stream) instead of running find.
    let both = format!("{} {}", stderr, String::from_utf8_lossy(&out.stdout).to_lowercase());
    let sftp_only = both.contains("sftp connections only") || both.contains("sftp only") || both.contains("internal-sftp");
    if !sftp_only && (out.status.success() || !out.stdout.is_empty()) {
        // find exits 1 when it could not read some entries; the rest is still a valid listing
        return Ok(parse_find_output(host, dir, &out.stdout, show_hidden));
    }
    let no_find = stderr.contains("command not found") || stderr.contains("subsystem") || out.status.code() == Some(127);
    if (sftp_only || no_find) && !stderr.contains("permission denied (publickey") {
        if let Ok(mut s) = sftp_only_hosts().lock() {
            s.insert(host.to_string());
        }
        return sftp_list(host, dir, show_hidden);
    }
    Err(ssh_error(host, &out.stderr))
}

fn remote_temp_dir(host: &str) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let d = std::env::temp_dir().join("m-files-remote").join(host).join(n.to_string());
    let _ = fs::create_dir_all(&d);
    d
}

/// Copy one remote file or folder into `into` (which must exist); returns the local path.
fn scp_down(host: &str, remote_path: &str, into: &Path) -> Result<PathBuf, String> {
    use std::os::windows::process::CommandExt;
    let name = remote_path.rsplit('/').next().unwrap_or("download").to_string();
    // cwd + relative target: a "C:\..." target would be read by scp as host "C"
    let out = std::process::Command::new("scp")
        .args(["-r", "-q", "-o", "BatchMode=yes", "-o", "ConnectTimeout=12", &format!("{host}:{remote_path}"), "."])
        .current_dir(into)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("Could not run scp: {e}"))?;
    if !out.status.success() {
        return Err(format!("Could not download \"{name}\" from \"{host}\": {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let got = into.join(&name);
    if got.exists() { Ok(got) } else { Err(format!("Download of \"{name}\" produced no file.")) }
}

/// Download one remote file to a temp folder so it can be opened with its Windows program.
pub fn remote_fetch(p: &Path) -> Result<PathBuf, String> {
    let (host, path) = remote_split(p);
    scp_down(&host, &path, &remote_temp_dir(&host))
}

/// Copy remote files/folders into a local folder; clashing names become "name - Copy".
pub fn remote_download(items: &[PathBuf], dest: &Path) -> Result<Vec<PathBuf>, String> {
    let mut made = vec![];
    for it in items {
        let (host, path) = remote_split(it);
        let staged = scp_down(&host, &path, &remote_temp_dir(&host))?;
        made.extend(paste(&[staged], dest, true)?);
    }
    Ok(made)
}

// ---- changing things on a server: upload and delete -------------------------------------------

/// Servers have no Recycle Bin, so deleting is final. Paths at the top of a server ("/", "/home", "/mnt") are refused.
pub fn remote_guard(path: &str) -> Result<(), String> {
    let depth = path.split('/').filter(|c| !c.is_empty() && *c != ".").count();
    if depth < 2 || path.split('/').any(|c| c == "..") {
        return Err(format!("\"{path}\" is too close to the top of the server to delete from here."));
    }
    Ok(())
}

/// The name an upload gets: the same name when it is free, else "name - Copy", "name - Copy (2)", ...
pub fn remote_free_name(existing: &HashSet<String>, name: &str) -> String {
    if !existing.contains(name) {
        return name.to_string();
    }
    let (stem, ext) = split_name(name);
    let first = format!("{} - Copy{}", stem, ext);
    if !existing.contains(&first) {
        return first;
    }
    for n in 2.. {
        let cand = format!("{} - Copy ({}){}", stem, n, ext);
        if !existing.contains(&cand) {
            return cand;
        }
    }
    unreachable!()
}

/// Copy local files/folders up into a server folder. Nothing on the server is ever overwritten: a clashing
/// name becomes "name - Copy". Returns the new remote paths.
pub fn remote_upload(items: &[PathBuf], dest: &Path) -> Result<Vec<PathBuf>, String> {
    use std::os::windows::process::CommandExt;
    let (host, dir) = remote_split(dest);
    let mut existing: HashSet<String> = remote_list(&host, &dir, true)?.into_iter().map(|e| e.name).collect();
    let mut made = vec![];
    for src in items {
        let name = src.file_name().ok_or("Cannot upload a drive.")?.to_string_lossy().into_owned();
        let parent = src.parent().ok_or("Cannot upload a drive.")?;
        if !src.exists() {
            return Err(format!("\"{name}\" no longer exists."));
        }
        let target = remote_free_name(&existing, &name);
        // cwd + bare name: a "C:\..." source would be read by scp as host "C"
        let out = std::process::Command::new("scp")
            .args(["-r", "-q", "-o", "BatchMode=yes", "-o", "ConnectTimeout=12", &name, &format!("{host}:{}", remote_join(&dir, &target))])
            .current_dir(parent)
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("Could not run scp: {e}"))?;
        if !out.status.success() {
            return Err(format!("Could not upload \"{name}\" to \"{host}\": {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        existing.insert(target.clone());
        made.push(remote_make(&host, &remote_join(&dir, &target)));
    }
    Ok(made)
}

fn sftp_batch(host: &str, cmds: &[String]) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new("sftp")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=12", "-b", "-", host])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not run sftp: {e}"))?;
    if let Some(mut si) = child.stdin.take() {
        for c in cmds {
            let _ = writeln!(si, "{c}");
        }
    }
    let out = child.wait_with_output().map_err(|e| format!("sftp failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{} {}", String::from_utf8_lossy(&out.stderr).trim(), String::from_utf8_lossy(&out.stdout).lines().last().unwrap_or("").trim()).trim().to_string())
    }
}

fn sftp_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Delete through sftp (accounts without a shell). A link is removed as a link, never followed.
fn sftp_delete(host: &str, path: &str) -> Result<(), String> {
    fn collect(host: &str, dir: &str, cmds: &mut Vec<String>) -> Result<(), String> {
        for e in sftp_list(host, dir, true)? {
            let p = remote_join(dir, &e.name);
            if e.is_dir {
                collect(host, &p, cmds)?;
                cmds.push(format!("rmdir {}", sftp_quote(&p)));
            } else {
                cmds.push(format!("rm {}", sftp_quote(&p)));
            }
        }
        Ok(())
    }
    let parent = path.rsplit_once('/').map(|(a, _)| if a.is_empty() { "/" } else { a }).unwrap_or("/");
    let name = path.rsplit('/').next().unwrap_or("");
    let is_dir = sftp_list(host, parent, true)?.into_iter().find(|e| e.name == name).map(|e| e.is_dir).ok_or_else(|| format!("\"{name}\" was not found on \"{host}\"."))?;
    let mut cmds = vec![];
    if is_dir {
        collect(host, path, &mut cmds)?;
        cmds.push(format!("rmdir {}", sftp_quote(path)));
    } else {
        cmds.push(format!("rm {}", sftp_quote(path)));
    }
    sftp_batch(host, &cmds).map_err(|e| format!("Could not delete \"{name}\" on \"{host}\": {e}"))
}

/// Delete files/folders on a server for good (`rm -rf`, or sftp on shell-less accounts).
pub fn remote_delete(items: &[PathBuf]) -> Result<(), String> {
    for it in items {
        let (host, path) = remote_split(it);
        remote_guard(&path)?;
        let name = remote_name(it);
        if !sftp_only_hosts().lock().map(|s| s.contains(&host)).unwrap_or(false) {
            let out = run_ssh(&host, &format!("rm -rf -- {}", sh_quote(&path)))?;
            if out.status.success() {
                continue;
            }
            let both = format!("{} {}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout)).to_lowercase();
            let sftp_only = both.contains("sftp connections only") || both.contains("sftp only") || both.contains("internal-sftp") || both.contains("command not found") || out.status.code() == Some(127);
            if !sftp_only {
                return Err(format!("Could not delete \"{name}\" on \"{host}\": {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
            if let Ok(mut set) = sftp_only_hosts().lock() {
                set.insert(host.clone());
            }
        }
        sftp_delete(&host, &path)?;
    }
    Ok(())
}

fn open_remote_terminal(p: &Path) {
    let (host, path) = remote_split(p);
    let _ = std::process::Command::new("cmd.exe")
        .args(["/c", "start", "", "ssh", "-t", &host, &format!("cd {} && exec $SHELL -l", sh_quote(&path))])
        .spawn();
}

// --------------------------------------------------------------------------
// Pick mode: m-files as a file chooser (the Windows "Open" dialog replacement)
//
//   m-files.exe --pick --out <file> [--multi] [--title T] [--types "Images|*.png;*.jpg||All|*.*"] [--type-index N] [start folder]
//
// The chosen paths are written to <file>, one per line (UTF-8); exit code 0 = chosen, 1 = cancelled.
// --------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pick {
    pub out: PathBuf,
    pub multi: bool,
    pub title: String,
    pub filters: Vec<(String, Vec<String>)>, // (label, patterns like "*.png")
    pub filter_index: usize,                 // 0-based
    pub start: Option<String>,
}

pub fn parse_pick_args(args: &[String]) -> Option<Pick> {
    let mut p = Pick { title: "Open".into(), ..Default::default() };
    let mut i = 0;
    let mut have_out = false;
    while i < args.len() {
        match args[i].as_str() {
            "--out" if i + 1 < args.len() => {
                p.out = PathBuf::from(&args[i + 1]);
                have_out = true;
                i += 1;
            }
            "--multi" => p.multi = true,
            "--title" if i + 1 < args.len() => {
                p.title = args[i + 1].clone();
                i += 1;
            }
            "--types" if i + 1 < args.len() => {
                p.filters = parse_filters(&args[i + 1]);
                i += 1;
            }
            "--type-index" if i + 1 < args.len() => {
                p.filter_index = args[i + 1].parse::<usize>().unwrap_or(1).saturating_sub(1);
                i += 1;
            }
            a if !a.starts_with("--") && p.start.is_none() => p.start = Some(a.to_string()),
            _ => {}
        }
        i += 1;
    }
    if p.filter_index >= p.filters.len() {
        p.filter_index = 0;
    }
    if have_out { Some(p) } else { None }
}

/// "Images|*.png;*.jpg||All files|*.*" -> [("Images", ["*.png","*.jpg"]), ("All files", ["*.*"])]
pub fn parse_filters(text: &str) -> Vec<(String, Vec<String>)> {
    text.split("||")
        .filter_map(|part| {
            let (label, specs) = part.split_once('|')?;
            let pats: Vec<String> = specs.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if pats.is_empty() { None } else { Some((label.to_string(), pats)) }
        })
        .collect()
}

pub fn matches_filter(name: &str, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let n = name.to_lowercase();
    patterns.iter().any(|p| {
        let p = p.to_lowercase();
        if p == "*" || p == "*.*" {
            true
        } else if let Some(ext) = p.strip_prefix("*.") {
            n.ends_with(&format!(".{ext}"))
        } else {
            n == p
        }
    })
}

pub fn write_pick_result(out: &Path, paths: &[PathBuf]) -> Result<(), String> {
    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    fs::write(out, text.join("\n")).map_err(|e| format!("Could not write the result: {e}"))
}

// ---------------------------------------------------------------------------
// File opener (the pop-up viewer): what a file is and how to show it
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewKind {
    Text,   // readable text, code, data: shown with line numbers
    Image,  // drawn by the UI from the file
    Markdown, // text that the UI draws formatted (the source is in `lines`)
    Database, // SQLite file: tables on the left, rows of the chosen table on the right
    Table,  // csv / tsv: shown as a grid (rows in `table`, the source in `lines`)
    Web,    // HTML and PDF: shown by the built-in browser window (web.rs)
    Binary, // anything else: header facts and a hex dump
}

#[derive(Clone, Debug)]
pub struct Preview {
    pub path: PathBuf,  // the file as the user knows it (may be ssh://...)
    pub local: PathBuf, // the readable copy on this PC (same as path unless it was downloaded)
    pub name: String,
    pub kind: PreviewKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub lines: Vec<String>, // text lines, or hex dump lines
    pub table: Vec<Vec<String>>, // rows of cells, for PreviewKind::Table; for a Database the current page, column names first
    pub db_tables: Vec<DbTable>,
    pub truncated: bool,    // only the first part of a big file is shown
    pub note: String,       // one line of explanation shown above the content
}

pub const PREVIEW_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const PREVIEW_HEX_BYTES: usize = 64 * 1024;

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff", "svg"];
const MARKDOWN_EXTS: &[&str] = &["md", "markdown", "mdown", "mkd"];
const TABLE_EXTS: &[&str] = &["csv", "tsv", "tab", "psv"];
const DB_EXTS: &[&str] = &["db", "sqlite", "sqlite3", "db3", "sqlitedb", "s3db"];
const WEB_EXTS: &[&str] = &["html", "htm", "xhtml", "pdf"];
/// Video and audio the built-in browser can play itself (Edge: H.264/AAC mp4, webm, mp3, wav, ogg, flac ...).
const MEDIA_EXTS: &[&str] = &["mp4", "m4v", "webm", "ogv", "mov", "mkv", "mp3", "wav", "ogg", "oga", "flac", "m4a", "aac", "opus", "weba"];
const AUDIO_EXTS: &[&str] = &["mp3", "wav", "ogg", "oga", "flac", "m4a", "aac", "opus", "weba"];
const LAUNCH_EXTS: &[&str] = &["exe", "msi", "lnk", "bat", "cmd", "com", "scr", "url", "msix", "appx", "appref-ms", "avi", "wmv", "flv", "mpg", "mpeg", "3gp", "wma", "mts"]; // the last ones are media the built-in player cannot play: the default player opens them
const NO_PREVIEW: &[(&str, &str)] = &[
    ("doc", "Word document"), ("docx", "Word document"), ("xls", "Excel workbook"), ("xlsx", "Excel workbook"),
    ("ppt", "PowerPoint presentation"), ("pptx", "PowerPoint presentation"), ("odt", "OpenDocument text"), ("ods", "OpenDocument sheet"),
    ("mp3", "Audio"), ("wav", "Audio"), ("flac", "Audio"), ("m4a", "Audio"), ("ogg", "Audio"), ("aac", "Audio"),
    ("mp4", "Video"), ("mkv", "Video"), ("avi", "Video"), ("mov", "Video"), ("webm", "Video"), ("wmv", "Video"),
    ("zip", "Zip archive"), ("7z", "7-Zip archive"), ("rar", "RAR archive"), ("gz", "Compressed file"), ("tar", "Tar archive"), ("iso", "Disk image"),
    ("dll", "Program library"), ("sys", "System driver"), ("ttf", "Font"), ("otf", "Font"), ("woff", "Font"), ("woff2", "Font"),
    ("db", "Database"), ("sqlite", "SQLite database"), ("psd", "Photoshop image"),
];

fn ext_lower(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Programs, shortcuts and cloud-doc stubs are started by Windows, not shown in the viewer.
pub fn is_media(path: &Path) -> bool {
    MEDIA_EXTS.contains(&ext_lower(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).as_str())
}

pub fn is_audio(path: &Path) -> bool {
    AUDIO_EXTS.contains(&ext_lower(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).as_str())
}

pub fn should_launch(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    LAUNCH_EXTS.contains(&ext_lower(&name).as_str()) || is_cloud_doc(&name)
}

/// "A\nB\r\nC" -> lines, tabs expanded, so the viewer can draw one fixed-height row per line.
fn split_lines(text: &str) -> Vec<String> {
    text.lines().map(|l| l.replace('\t', "    ")).collect()
}

pub fn hex_dump(bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(16)
        .enumerate()
        .map(|(i, c)| {
            let mut hex = String::new();
            for j in 0..16 {
                match c.get(j) {
                    Some(b) => hex += &format!("{b:02x} "),
                    None => hex += "   ",
                }
                if j == 7 {
                    hex.push(' ');
                }
            }
            let ascii: String = c.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
            format!("{:08x}  {} |{}|", i * 16, hex, ascii)
        })
        .collect()
}

/// Text if the bytes look like text (UTF-8, UTF-16 with a mark, or a legacy 8-bit text), else None.
fn decode_text(b: &[u8]) -> Option<String> {
    if b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) {
        let le = b[0] == 0xFF;
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    let head = &b[..b.len().min(8192)];
    if head.contains(&0) {
        return None;
    }
    let body = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    // a cut-off multi-byte character at the end of a truncated read is not an error
    let s = match std::str::from_utf8(body) {
        Ok(s) => s.to_string(),
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&body[..e.valid_up_to()]).into_owned(),
        Err(_) => {
            let lossy = String::from_utf8_lossy(body).into_owned();
            let bad = lossy.chars().filter(|&c| c == '\u{FFFD}').count();
            let ctrl = head.iter().filter(|&&x| x < 9 || (14..32).contains(&x)).count();
            if bad * 50 > lossy.chars().count().max(1) || ctrl * 50 > head.len().max(1) {
                return None;
            }
            lossy
        }
    };
    Some(s)
}

/// Read what the viewer needs. `path` is what the user opened; `local` is a readable copy on this PC.
pub fn load_preview(path: &Path, local: &Path) -> Result<Preview, String> {
    use std::io::Read;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let meta = fs::metadata(local).map_err(|e| format!("Can't open '{}': {e}", name))?;
    if meta.is_dir() {
        return Err(format!("'{name}' is a folder."));
    }
    let size = meta.len();
    let mut p = Preview { path: path.to_path_buf(), local: local.to_path_buf(), name: name.clone(), kind: PreviewKind::Binary, size, modified: meta.modified().ok(), lines: vec![], table: vec![], db_tables: vec![], truncated: false, note: String::new() };
    let ext = ext_lower(&name);
    if IMAGE_EXTS.contains(&ext.as_str()) {
        p.kind = PreviewKind::Image;
        return Ok(p);
    }
    if WEB_EXTS.contains(&ext.as_str()) || MEDIA_EXTS.contains(&ext.as_str()) {
        p.kind = PreviewKind::Web;
        return Ok(p);
    }
    let mut db_note = String::new();
    if DB_EXTS.contains(&ext.as_str()) && is_sqlite(local) {
        match db_tables(local) {
            Ok(tables) => {
                if let Some(t) = tables.first() {
                    p.table = db_page(local, &t.name, 0).unwrap_or_default();
                }
                p.kind = PreviewKind::Database;
                p.db_tables = tables;
                return Ok(p);
            }
            Err(e) => db_note = format!("Could not read this database ({e}). "),
        }
    }
    let md = MARKDOWN_EXTS.contains(&ext.as_str());
    let known = NO_PREVIEW.iter().find(|(e, _)| *e == ext).map(|(_, t)| *t);
    let mut buf = Vec::new();
    let want = if known.is_some() { PREVIEW_HEX_BYTES } else { PREVIEW_TEXT_BYTES };
    fs::File::open(local).and_then(|f| f.take(want as u64).read_to_end(&mut buf)).map_err(|e| format!("Can't read '{name}': {e}"))?;
    p.truncated = size > buf.len() as u64;
    if known.is_none() {
        if let Some(t) = decode_text(&buf) {
            p.kind = if md { PreviewKind::Markdown } else { PreviewKind::Text };
            p.lines = split_lines(&t);
            if TABLE_EXTS.contains(&ext.as_str()) {
                p.kind = PreviewKind::Table;
                p.table = parse_delimited(&t, table_delimiter(&ext, &t));
            }
            if p.truncated {
                p.note = format!("Showing the first {} of {}.", fmt_size(buf.len() as u64), fmt_size(size));
            }
            return Ok(p);
        }
        buf.truncate(PREVIEW_HEX_BYTES);
        p.truncated = size > buf.len() as u64;
    }
    p.lines = hex_dump(&buf);
    p.note = match known {
        Some(t) => format!("{t}: this type has no built-in preview. Use \"Open with default app\" to see it; the first bytes are shown below."),
        None => format!("{db_note}Not a text file: showing the first bytes as hex."),
    };
    Ok(p)
}

/// Cell separator of a table file: by extension, and for .csv also `;` (Excel in many countries) when that is what the header uses.
pub fn table_delimiter(ext: &str, text: &str) -> char {
    match ext {
        "tsv" | "tab" => '\t',
        "psv" => '|',
        _ => {
            let first = text.lines().next().unwrap_or("");
            let (c, sc) = (first.matches(',').count(), first.matches(';').count());
            if sc > c { ';' } else { ',' }
        }
    }
}

/// Split delimited text into rows of cells. Quoted cells may hold the separator, line breaks and "" for a quote.
pub fn parse_delimited(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = vec![];
    let mut row: Vec<String> = vec![];
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cell.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                cell.push(c);
            }
        } else if c == '"' && cell.is_empty() {
            quoted = true;
        } else if c == delim {
            row.push(std::mem::take(&mut cell));
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut cell));
            rows.push(std::mem::take(&mut row));
        } else {
            cell.push(c);
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    // a blank line is not a row
    rows.retain(|r| !(r.len() == 1 && r[0].is_empty()));
    rows
}

// ---------------------------------------------------------------------------
// SQLite files (.db and friends), read-only
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DbTable {
    pub name: String,
    pub is_view: bool,
    pub rows: i64,    // counted up to DB_COUNT_CAP; -1 = could not be counted
    pub columns: usize,
}

pub const DB_PAGE: usize = 500;
pub const DB_COUNT_CAP: i64 = 1_000_000;

pub fn is_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 16];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).is_ok() && &b == b"SQLite format 3\0"
}

fn db_open(path: &Path) -> Result<rusqlite::Connection, String> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    let _ = c.busy_timeout(std::time::Duration::from_millis(1500));
    Ok(c)
}

fn quote_ident(n: &str) -> String {
    format!("\"{}\"", n.replace('"', "\"\""))
}

/// 1234567 -> "1,234,567"; the cap shows as "1,000,000+".
pub fn fmt_count(n: i64) -> String {
    if n < 0 {
        return "?".into();
    }
    let digits = n.min(DB_COUNT_CAP).to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n > DB_COUNT_CAP { out + "+" } else { out }
}

/// Tables and views of a SQLite file with their row and column counts.
pub fn db_tables(path: &Path) -> Result<Vec<DbTable>, String> {
    let c = db_open(path)?;
    let mut stmt = c.prepare("SELECT name, type FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY type DESC, name COLLATE NOCASE").map_err(|e| e.to_string())?;
    let list: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(|r| r.ok()).collect();
    let mut out = vec![];
    for (name, kind) in list {
        let q = quote_ident(&name);
        let rows = c.query_row(&format!("SELECT COUNT(*) FROM (SELECT 1 FROM {q} LIMIT {})", DB_COUNT_CAP + 1), [], |r| r.get::<_, i64>(0)).unwrap_or(-1);
        let columns = c.prepare(&format!("SELECT * FROM {q} LIMIT 0")).map(|s| s.column_count()).unwrap_or(0);
        out.push(DbTable { name, is_view: kind == "view", rows, columns });
    }
    Ok(out)
}

/// One page of a table: the first row holds the column names, then up to DB_PAGE rows of text.
pub fn db_page(path: &Path, table: &str, page: usize) -> Result<Vec<Vec<String>>, String> {
    use rusqlite::types::ValueRef;
    let c = db_open(path)?;
    let mut stmt = c.prepare(&format!("SELECT * FROM {} LIMIT {} OFFSET {}", quote_ident(table), DB_PAGE, page * DB_PAGE)).map_err(|e| e.to_string())?;
    let cols: Vec<String> = stmt.column_names().into_iter().map(|s| s.to_string()).collect();
    let n = cols.len();
    let mut out = vec![cols];
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let mut cells = Vec::with_capacity(n);
        for i in 0..n {
            cells.push(match row.get_ref(i).map_err(|e| e.to_string())? {
                ValueRef::Null => "NULL".to_string(),
                ValueRef::Integer(v) => v.to_string(),
                ValueRef::Real(v) => v.to_string(),
                ValueRef::Text(b) => String::from_utf8_lossy(b).replace(['\r', '\n'], " "),
                ValueRef::Blob(b) => format!("<blob {} bytes>", b.len()),
            });
        }
        out.push(cells);
    }
    Ok(out)
}

// --------------------------------------------------------------------------
// Zip archives as folders
//
// A place inside an archive is a PathBuf holding "zip://<archive path with />!/<path inside>", for example
// "zip://C:/data/a.zip!/docs/notes". Archives are read-only: browse, open, copy out, extract. Creating a zip
// is a separate action on selected files.
// --------------------------------------------------------------------------

pub fn is_zip(p: &Path) -> bool {
    p.to_string_lossy().starts_with("zip://")
}

/// A folder that is not a real folder on this PC (server or archive).
pub fn is_virtual(p: &Path) -> bool {
    is_remote(p) || is_zip(p)
}

pub fn is_zip_file(p: &Path) -> bool {
    !is_virtual(p) && p.extension().map(|e| e.to_string_lossy().eq_ignore_ascii_case("zip")).unwrap_or(false)
}

pub fn zip_make(archive: &Path, inner: &str) -> PathBuf {
    let inner = format!("/{}", inner.trim_matches('/'));
    PathBuf::from(format!("zip://{}!{}", archive.to_string_lossy().replace('\\', "/"), inner))
}

pub fn zip_root(archive: &Path) -> PathBuf {
    zip_make(archive, "/")
}

/// "zip://C:/a.zip!/x/y" -> (C:\a.zip, "/x/y"). The inner part always starts with "/" and has no trailing one (except root).
pub fn zip_split(p: &Path) -> (PathBuf, String) {
    let s = p.to_string_lossy().replace('\\', "/");
    let rest = s.strip_prefix("zip://").unwrap_or(&s);
    match rest.rfind("!/") {
        Some(i) => {
            let inner = rest[i + 1..].trim_end_matches('/');
            (PathBuf::from(&rest[..i]), if inner.is_empty() { "/".into() } else { inner.to_string() })
        }
        None => (PathBuf::from(rest), "/".into()),
    }
}

pub fn zip_name(p: &Path) -> String {
    let (a, inner) = zip_split(p);
    if inner == "/" {
        a.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        inner.rsplit('/').next().unwrap_or("").to_string()
    }
}

/// One level up. From the top of an archive that is the folder holding the archive (`None` = This PC).
pub fn zip_parent(p: &Path) -> Option<PathBuf> {
    let (a, inner) = zip_split(p);
    if inner == "/" {
        return a.parent().map(|x| x.to_path_buf()).filter(|x| !x.as_os_str().is_empty());
    }
    let cut = inner.rfind('/').unwrap_or(0);
    Some(zip_make(&a, if cut == 0 { "/" } else { &inner[..cut] }))
}

fn zip_time(d: Option<zip::DateTime>) -> Option<SystemTime> {
    use chrono::TimeZone;
    let d = d?;
    let local = chrono::Local.with_ymd_and_hms(d.year() as i32, d.month() as u32, d.day() as u32, d.hour() as u32, d.minute() as u32, d.second() as u32).single()?;
    Some(local.into())
}

fn zip_open(archive: &Path) -> Result<zip::ZipArchive<fs::File>, String> {
    let f = fs::File::open(archive).map_err(|e| format!("Cannot open {}: {e}", archive.display()))?;
    zip::ZipArchive::new(f).map_err(|e| format!("\"{}\" is not a zip archive I can read: {e}", archive.display()))
}

/// The entries directly inside `inner` (folders are made up from the file names, so archives without folder records work).
pub fn zip_list(archive: &Path, inner: &str, show_hidden: bool) -> Result<Vec<Entry>, String> {
    let mut z = zip_open(archive)?;
    let prefix = if inner.trim_matches('/').is_empty() { String::new() } else { format!("{}/", inner.trim_matches('/')) };
    let mut dirs: std::collections::BTreeMap<String, Option<SystemTime>> = Default::default();
    let mut files: Vec<Entry> = vec![];
    for i in 0..z.len() {
        let f = match z.by_index_raw(i) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let name = f.name().replace('\\', "/");
        let name = name.trim_start_matches('/');
        let rest = match name.strip_prefix(&prefix) {
            Some(r) if !r.is_empty() => r,
            _ => continue,
        };
        match rest.find('/') {
            Some(k) => {
                dirs.entry(rest[..k].to_string()).or_insert_with(|| zip_time(f.last_modified()));
            }
            None if f.is_dir() => {
                dirs.entry(rest.to_string()).or_insert_with(|| zip_time(f.last_modified()));
            }
            None => files.push(Entry {
                name: rest.to_string(),
                path: zip_make(archive, &format!("{}{}", prefix, rest)),
                is_dir: false,
                size: f.size(),
                modified: zip_time(f.last_modified()),
                hidden: rest.starts_with('.'),
                cloud: false,
                hit: String::new(),
            }),
        }
    }
    let mut out: Vec<Entry> = dirs
        .into_iter()
        .map(|(n, m)| Entry { path: zip_make(archive, &format!("{}{}", prefix, n)), hidden: n.starts_with('.'), name: n, is_dir: true, size: 0, modified: m, cloud: false, hit: String::new() })
        .collect();
    out.extend(files);
    out.retain(|e| show_hidden || !e.hidden);
    Ok(out)
}

/// Safe relative path for an entry name (no "..", no drive, no leading slash): zip-slip protection.
fn zip_safe_rel(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let mut out = PathBuf::new();
    for c in name.split('/') {
        match c {
            "" | "." => {}
            ".." => return None,
            c if c.contains(':') => return None,
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() { None } else { Some(out) }
}

fn zip_write_entry(z: &mut zip::ZipArchive<fs::File>, index: usize, target: &Path) -> Result<(), String> {
    let mut f = z.by_index(index).map_err(|e| format!("Could not read the archive: {e}"))?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut out = fs::File::create(target).map_err(|e| format!("Could not write {}: {e}", target.display()))?;
    std::io::copy(&mut f, &mut out).map_err(|e| format!("Could not extract {}: {e}", target.display()))?;
    Ok(())
}

/// Extract a file or folder of an archive into the existing local folder `into`; returns the new path.
fn zip_extract_one(archive: &Path, inner: &str, into: &Path, name_override: Option<&str>) -> Result<PathBuf, String> {
    let mut z = zip_open(archive)?;
    let key = inner.trim_matches('/').to_string();
    let leaf = key.rsplit('/').next().unwrap_or("").to_string();
    let leaf = name_override.map(|s| s.to_string()).unwrap_or(leaf);
    let target = into.join(copy_name(into, &leaf));
    let dir_prefix = format!("{key}/");
    let mut found = false;
    for i in 0..z.len() {
        let (n, is_dir) = match z.by_index_raw(i) {
            Ok(f) => (f.name().replace('\\', "/").trim_start_matches('/').to_string(), f.is_dir()),
            Err(_) => continue,
        };
        if n == key && !is_dir {
            found = true;
            zip_write_entry(&mut z, i, &target)?;
        } else if let Some(rest) = n.strip_prefix(&dir_prefix) {
            found = true;
            if rest.is_empty() {
                fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
            } else if let Some(rel) = zip_safe_rel(rest) {
                if is_dir {
                    fs::create_dir_all(target.join(rel)).map_err(|e| e.to_string())?;
                } else {
                    zip_write_entry(&mut z, i, &target.join(rel))?;
                }
            }
        } else if key.is_empty() {
            // whole archive
            found = true;
            if let Some(rel) = zip_safe_rel(&n) {
                if is_dir {
                    fs::create_dir_all(target.join(rel)).map_err(|e| e.to_string())?;
                } else {
                    zip_write_entry(&mut z, i, &target.join(rel))?;
                }
            }
        }
    }
    if !found {
        return Err(format!("\"{leaf}\" was not found in the archive."));
    }
    if key.is_empty() && !target.exists() {
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    }
    Ok(target)
}

/// One archive file to a temp folder so it can be opened or previewed with its normal program.
pub fn zip_fetch(p: &Path) -> Result<PathBuf, String> {
    let (a, inner) = zip_split(p);
    zip_extract_one(&a, &inner, &remote_temp_dir("zip"), None)
}

/// Copy items of archives out into a local folder; clashing names become "name - Copy".
pub fn zip_extract_items(items: &[PathBuf], dest: &Path) -> Result<Vec<PathBuf>, String> {
    let mut made = vec![];
    for it in items {
        let (a, inner) = zip_split(it);
        made.push(zip_extract_one(&a, &inner, dest, None)?);
    }
    Ok(made)
}

/// Extract a whole archive into a new folder named like the archive, next to it.
pub fn zip_extract_all(archive: &Path) -> Result<PathBuf, String> {
    let parent = archive.parent().ok_or("This archive has no folder.")?;
    let stem = archive.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "archive".into());
    zip_extract_one(archive, "", parent, Some(&stem))
}

/// Pack files and folders into a new zip next to the first item ("name.zip", "name (2).zip", ...).
pub fn zip_create(items: &[PathBuf]) -> Result<PathBuf, String> {
    use std::io::Write;
    let first = items.first().ok_or("Nothing to compress.")?;
    let parent = first.parent().ok_or("Cannot compress a drive.")?;
    let base = if items.len() == 1 {
        first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "archive".into())
    } else {
        parent.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Archive".into())
    };
    let out_path = parent.join(unique_name(parent, &format!("{base}.zip")));
    let file = fs::File::create(&out_path).map_err(|e| format!("Could not create {}: {e}", out_path.display()))?;
    let mut w = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    fn add(w: &mut zip::ZipWriter<fs::File>, opts: zip::write::SimpleFileOptions, src: &Path, rel: &str, skip: &Path) -> Result<(), String> {
        if src == skip {
            return Ok(()); // never pack the archive into itself
        }
        let md = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
        if md.is_dir() {
            w.add_directory(format!("{rel}/"), opts).map_err(|e| e.to_string())?;
            for de in fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?.flatten() {
                add(w, opts, &de.path(), &format!("{rel}/{}", de.file_name().to_string_lossy()), skip)?;
            }
        } else {
            w.start_file(rel, opts).map_err(|e| e.to_string())?;
            let mut f = fs::File::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
            std::io::copy(&mut f, w).map_err(|e| format!("{}: {e}", src.display()))?;
        }
        Ok(())
    }
    let r = (|| {
        for it in items {
            let name = it.file_name().ok_or("Cannot compress a drive.")?.to_string_lossy().into_owned();
            add(&mut w, opts, it, &name, &out_path)?;
        }
        w.flush().map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    })();
    if let Err(e) = r {
        drop(w);
        let _ = fs::remove_file(&out_path);
        return Err(e);
    }
    w.finish().map_err(|e| format!("Could not finish the archive: {e}"))?;
    Ok(out_path)
}

/// Resolve a server or archive file to a local copy (downloaded / extracted to a temp folder).
pub fn virtual_fetch(p: &Path) -> Result<PathBuf, String> {
    if is_zip(p) { zip_fetch(p) } else { remote_fetch(p) }
}

// --------------------------------------------------------------------------
// Servers: rename, new folder/file, move, copy
// --------------------------------------------------------------------------

/// Run a shell command on a server; accounts without a shell (SFTP only) run the sftp commands instead.
fn remote_exec(host: &str, shell_cmd: &str, sftp_cmds: &[String], what: &str) -> Result<(), String> {
    let sftp_only = sftp_only_hosts().lock().map(|s| s.contains(host)).unwrap_or(false);
    if !sftp_only {
        let out = run_ssh(host, shell_cmd)?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let both = format!("{} {}", err, String::from_utf8_lossy(&out.stdout)).to_lowercase();
        let no_shell = both.contains("sftp connections only") || both.contains("sftp only") || both.contains("internal-sftp") || both.contains("command not found") || out.status.code() == Some(127);
        if !no_shell {
            return Err(format!("Could not {what} on \"{host}\": {err}"));
        }
        if let Ok(mut set) = sftp_only_hosts().lock() {
            set.insert(host.to_string());
        }
    }
    sftp_batch(host, sftp_cmds).map_err(|e| format!("Could not {what} on \"{host}\": {e}"))
}

fn remote_names(host: &str, dir: &str) -> Result<HashSet<String>, String> {
    Ok(remote_list(host, dir, true)?.into_iter().map(|e| e.name).collect())
}

/// "New folder", "New folder (2)", ... first name not in `existing`.
pub fn remote_unique_name(existing: &HashSet<String>, base: &str) -> String {
    if !existing.contains(base) {
        return base.to_string();
    }
    let (stem, ext) = split_name(base);
    for n in 2.. {
        let cand = format!("{} ({}){}", stem, n, ext);
        if !existing.contains(&cand) {
            return cand;
        }
    }
    unreachable!()
}

fn remote_valid_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("A name cannot be empty.".into());
    }
    if name.contains('/') || name.contains('\0') {
        return Err("A name can't contain a slash.".into());
    }
    if name == "." || name == ".." {
        return Err("That name is not allowed.".into());
    }
    Ok(())
}

pub fn remote_rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    remote_valid_name(new_name)?;
    let (host, p) = remote_split(path);
    remote_guard(&p)?;
    let parent = remote_parent(path).ok_or("Cannot rename the top of a server.")?;
    let (_, dir) = remote_split(&parent);
    let dest = remote_join(&dir, new_name);
    if dest == p {
        return Ok(remote_make(&host, &dest));
    }
    if remote_names(&host, &dir)?.contains(new_name) {
        return Err(format!("\"{new_name}\" already exists here."));
    }
    remote_exec(&host, &format!("mv -n -- {} {}", sh_quote(&p), sh_quote(&dest)), &[format!("rename {} {}", sftp_quote(&p), sftp_quote(&dest))], "rename")?;
    Ok(remote_make(&host, &dest))
}

pub fn remote_new_folder(dir: &Path) -> Result<PathBuf, String> {
    let (host, d) = remote_split(dir);
    let name = remote_unique_name(&remote_names(&host, &d)?, "New folder");
    let p = remote_join(&d, &name);
    remote_exec(&host, &format!("mkdir -- {}", sh_quote(&p)), &[format!("mkdir {}", sftp_quote(&p))], "create the folder")?;
    Ok(remote_make(&host, &p))
}

pub fn remote_new_file(dir: &Path, base: &str) -> Result<PathBuf, String> {
    let (host, d) = remote_split(dir);
    let name = remote_unique_name(&remote_names(&host, &d)?, base);
    let p = remote_join(&d, &name);
    // sftp can only upload files: an empty local file
    let empty = remote_temp_dir(&host).join("empty");
    fs::write(&empty, b"").map_err(|e| e.to_string())?;
    let put = format!("put {} {}", sftp_quote(&empty.to_string_lossy().replace('\\', "/")), sftp_quote(&p));
    remote_exec(&host, &format!("set -C; : > {}", sh_quote(&p)), &[put], "create the file")?;
    Ok(remote_make(&host, &p))
}

/// Move items inside one server into a folder of the same server. Returns the new paths, aligned with `items`.
pub fn remote_move(items: &[PathBuf], dest: &Path) -> Result<Vec<PathBuf>, String> {
    let (dhost, ddir) = remote_split(dest);
    let existing = remote_names(&dhost, &ddir)?;
    let mut taken = existing;
    let mut made = vec![];
    for it in items {
        let (h, p) = remote_split(it);
        if h != dhost {
            return Err("Items can only be moved inside one server. Copy them instead.".into());
        }
        remote_guard(&p)?;
        let name = remote_name(it);
        if ddir == p || ddir.starts_with(&format!("{p}/")) {
            return Err(format!("Cannot move \"{name}\" into itself."));
        }
        if remote_parent(it).map(|x| remote_split(&x).1) == Some(ddir.clone()) {
            made.push(it.clone()); // already there
            continue;
        }
        let target = remote_free_name(&taken, &name);
        let tp = remote_join(&ddir, &target);
        remote_exec(&h, &format!("mv -n -- {} {}", sh_quote(&p), sh_quote(&tp)), &[format!("rename {} {}", sftp_quote(&p), sftp_quote(&tp))], "move")?;
        taken.insert(target);
        made.push(remote_make(&h, &tp));
    }
    Ok(made)
}

/// Move one item to an exact path on the same server (undo of a move/rename). Refuses to overwrite.
pub fn remote_move_exact(from: &Path, to: &Path) -> Result<(), String> {
    let (h, a) = remote_split(from);
    let (h2, b) = remote_split(to);
    if h != h2 {
        return Err("Cannot move between servers.".into());
    }
    remote_guard(&a)?;
    let (_, dir) = remote_split(&remote_parent(to).ok_or("Bad target.")?);
    if remote_names(&h, &dir)?.contains(&remote_name(to)) {
        return Err(format!("\"{}\" already exists, so the item can't go back.", remote_name(to)));
    }
    remote_exec(&h, &format!("mv -n -- {} {}", sh_quote(&a), sh_quote(&b)), &[format!("rename {} {}", sftp_quote(&a), sftp_quote(&b))], "move back")
}

/// Copy items (from any server) into a server folder. Same server with a shell: `cp -a` there. Otherwise the
/// items travel through a temp folder on this PC. Nothing is overwritten; clashing names become "name - Copy".
pub fn remote_copy(items: &[PathBuf], dest: &Path) -> Result<Vec<PathBuf>, String> {
    let (dhost, ddir) = remote_split(dest);
    let mut taken = remote_names(&dhost, &ddir)?;
    let mut made = vec![];
    for it in items {
        let (h, p) = remote_split(it);
        let name = remote_name(it);
        let sftp_only = sftp_only_hosts().lock().map(|s| s.contains(&dhost)).unwrap_or(false);
        if h == dhost && !sftp_only {
            if ddir == p || ddir.starts_with(&format!("{p}/")) {
                return Err(format!("Cannot copy \"{name}\" into itself."));
            }
            let target = remote_free_name(&taken, &name);
            let tp = remote_join(&ddir, &target);
            let out = run_ssh(&h, &format!("cp -a -- {} {}", sh_quote(&p), sh_quote(&tp)))?;
            if out.status.success() {
                taken.insert(target);
                made.push(remote_make(&h, &tp));
                continue;
            }
            let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
            if !(err.contains("sftp") || err.contains("command not found")) {
                return Err(format!("Could not copy \"{name}\": {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
        }
        // through this PC
        let staged = scp_down(&h, &p, &remote_temp_dir(&h))?;
        let up = remote_upload(&[staged], dest)?;
        for u in up {
            taken.insert(remote_name(&u));
            made.push(u);
        }
    }
    Ok(made)
}

// --------------------------------------------------------------------------
// Search on servers, and search by contents
// --------------------------------------------------------------------------

/// Run a command on a server and hand every `sep`-terminated record to `on_rec` while it arrives.
/// Stops (and kills the ssh process) when `cancel` is set. Returns the stderr text.
fn ssh_stream(host: &str, cmd: &str, sep: u8, cancel: &AtomicBool, on_rec: &mut dyn FnMut(&[u8]) -> bool) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Read};
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=12", "-o", "ServerAliveInterval=15", host, cmd])
        .creation_flags(0x0800_0000)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not run ssh: {e}"))?;
    let stdout = child.stdout.take().ok_or("no output")?;
    let mut stderr = child.stderr.take().ok_or("no output")?;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        let mut buf = vec![];
        loop {
            buf.clear();
            match r.read_until(sep, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if buf.last() == Some(&sep) {
                        buf.pop();
                    }
                    if tx.send(buf.clone()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut stop = false;
    loop {
        if cancel.load(AtomicOrdering::Relaxed) {
            stop = true;
            break;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(rec) => {
                if !on_rec(&rec) {
                    stop = true;
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if stop {
        let _ = child.kill();
    }
    let _ = reader.join();
    let mut err = String::new();
    let _ = stderr.read_to_string(&mut err);
    let _ = child.wait();
    Ok(err)
}

fn find_glob_escape(q: &str) -> String {
    let mut o = String::new();
    for c in q.chars() {
        if "*?[]\\".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// Search a server folder (and everything below) by name, or by contents when `content`. Needs a shell on the server.
pub fn remote_search(host: &str, dir: &str, query: &str, content: bool, show_hidden: bool, limit: usize, cancel: &AtomicBool, on_hit: &mut dyn FnMut(Entry)) -> Result<(), String> {
    let mut hits = 0usize;
    let hidden_filter = |name: &str| !show_hidden && name.starts_with('.');
    if !content {
        let cmd = format!("find {} -mindepth 1 -iname {} -printf '%y%Y\\t%s\\t%T@\\t%p\\0' 2>/dev/null | head -z -n {}", sh_quote(dir), sh_quote(&format!("*{}*", find_glob_escape(query))), limit);
        let err = ssh_stream(host, &cmd, 0, cancel, &mut |rec| {
            let rec = String::from_utf8_lossy(rec).to_string();
            let mut f = rec.splitn(4, '\t');
            if let (Some(ty), Some(size), Some(mt), Some(path)) = (f.next(), f.next(), f.next(), f.next()) {
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                if hidden_filter(&name) {
                    return true;
                }
                let is_dir = ty.starts_with('d') || ty.ends_with('d');
                on_hit(Entry {
                    name,
                    path: remote_make(host, path),
                    is_dir,
                    size: if is_dir { 0 } else { size.parse().unwrap_or(0) },
                    modified: mt.parse::<f64>().ok().map(|s| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs_f64(s.max(0.0))),
                    hidden: false,
                    cloud: false,
                    hit: String::new(),
                });
                hits += 1;
            }
            hits < limit
        })?;
        if hits == 0 && !cancel.load(AtomicOrdering::Relaxed) && (err.to_lowercase().contains("sftp") || err.contains("command not found")) {
            return Err(format!("Searching \"{host}\" needs a shell on the server; this login only allows SFTP."));
        }
        return Ok(());
    }
    // grep -Z: a NUL replaces the ':' after the file name, so any file name is safe to parse
    let cmd = format!("grep -rIZn -m1 -i -F -s -e {} -- {} 2>/dev/null | head -n {}", sh_quote(query), sh_quote(dir), limit);
    let err = ssh_stream(host, &cmd, b'\n', cancel, &mut |rec| {
        if let Some(z) = rec.iter().position(|&b| b == 0) {
            let path = String::from_utf8_lossy(&rec[..z]).to_string();
            let rest = String::from_utf8_lossy(&rec[z + 1..]).to_string();
            let (line, text) = rest.split_once(':').unwrap_or(("", &rest));
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            if hidden_filter(&name) {
                return true;
            }
            on_hit(Entry {
                name,
                path: remote_make(host, &path),
                is_dir: false,
                size: 0,
                modified: None,
                hidden: false,
                cloud: false,
                hit: format!("line {}: {}", line, snippet(text)),
            });
            hits += 1;
        }
        hits < limit
    })?;
    if hits == 0 && !cancel.load(AtomicOrdering::Relaxed) && (err.to_lowercase().contains("sftp") || err.contains("command not found")) {
        return Err(format!("Searching \"{host}\" needs a shell on the server; this login only allows SFTP."));
    }
    Ok(())
}

fn snippet(line: &str) -> String {
    let t = line.trim();
    let mut s: String = t.chars().take(140).collect();
    if t.chars().count() > 140 {
        s.push('…');
    }
    s
}

/// Search the text inside files under `root`. Binary files, files over 20 MB and (when asked) hidden items are skipped.
pub fn search_contents(root: &Path, query: &str, show_hidden: bool, limit: usize, cancel: &AtomicBool, on_hit: &mut dyn FnMut(Entry)) {
    let q = query.to_lowercase();
    let mut stack = vec![root.to_path_buf()];
    let mut hits = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(AtomicOrdering::Relaxed) {
            return;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for de in rd.flatten() {
            if cancel.load(AtomicOrdering::Relaxed) {
                return;
            }
            let md = match de.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let p = de.path();
            let e = entry_from(&p, &md);
            if e.hidden && !show_hidden {
                continue;
            }
            if md.is_dir() {
                if md.file_attributes() & 0x400 == 0 {
                    stack.push(p);
                }
                continue;
            }
            // online-only files would be downloaded by reading them
            if e.cloud || md.len() > 20 * 1024 * 1024 || md.len() == 0 {
                continue;
            }
            let bytes = match fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let text = match decode_text(&bytes) {
                Some(t) => t,
                None => continue,
            };
            if let Some((i, line)) = text.lines().enumerate().find(|(_, l)| l.to_lowercase().contains(&q)) {
                let mut e = e;
                e.hit = format!("line {}: {}", i + 1, snippet(line));
                on_hit(e);
                hits += 1;
                if hits >= limit {
                    return;
                }
            }
        }
    }
}

// --------------------------------------------------------------------------
// Undo helpers
// --------------------------------------------------------------------------

/// Put items that were sent to the Recycle Bin back where they were (the Windows "Restore" verb).
pub fn restore_from_recycle(paths: &[PathBuf]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if paths.is_empty() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("m-files-undo-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let list = dir.join("paths.txt");
    let script = dir.join("restore.ps1");
    // The Recycle Bin remembers long folder names; a path with 8.3 short names (C:\Users\USERNA~1) must match them.
    let long = |p: &PathBuf| -> String {
        match (p.parent().and_then(|d| fs::canonicalize(d).ok()), p.file_name()) {
            (Some(d), Some(n)) => d.join(n).to_string_lossy().trim_start_matches(r"\\?\").to_string(),
            _ => p.to_string_lossy().into_owned(),
        }
    };
    fs::write(&list, paths.iter().map(long).collect::<Vec<_>>().join("\r\n")).map_err(|e| e.to_string())?;
    fs::write(
        &script,
        r#"param($list)
$ErrorActionPreference = 'Stop'
$sh = New-Object -ComObject Shell.Application
$bin = $sh.Namespace(10)
$bad = @()
foreach ($w in (Get-Content -LiteralPath $list -Encoding UTF8)) {
  if (-not $w) { continue }
  $dir = Split-Path $w -Parent
  $leaf = Split-Path $w -Leaf
  $stem = [IO.Path]::GetFileNameWithoutExtension($leaf)
  $best = $null; $bestDate = [datetime]::MinValue
  foreach ($i in $bin.Items()) {
    $orig = $bin.GetDetailsOf($i, 1)
    $nm = $bin.GetDetailsOf($i, 0)
    if (($orig -ieq $dir) -and (($nm -ieq $leaf) -or ($nm -ieq $stem))) {
      $d = $i.ExtendedProperty('System.Recycle.DateDeleted')
      if ($null -eq $d) { $d = [datetime]::MinValue }
      if ($null -eq $best -or $d -ge $bestDate) { $best = $i; $bestDate = $d }
    }
  }
  if ($null -eq $best) { $bad += $w; continue }
  $best.InvokeVerb('undelete')
  Start-Sleep -Milliseconds 400
  if (-not (Test-Path -LiteralPath $w)) { $bad += $w }
}
if ($bad.Count -gt 0) { Write-Output ('NOT RESTORED: ' + ($bad -join '; ')); exit 3 }
"#,
    )
    .map_err(|e| e.to_string())?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg(&list)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("Could not run PowerShell: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    if out.status.success() {
        Ok(())
    } else {
        let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("Could not restore from the Recycle Bin. {}", if t.is_empty() { e } else { t }))
    }
}

/// Move `from` back to exactly `to` on this PC (undo of a move or rename); refuses to overwrite.
pub fn move_exact(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        return Err(format!("\"{}\" already exists, so the item can't go back.", to.display()));
    }
    if let Some(parent) = to.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(from, to).is_err() {
        copy_recursive(from, to)?;
        delete_permanent(&[from.to_path_buf()])?;
    }
    Ok(())
}
