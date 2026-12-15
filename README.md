# m-files

A fast, native file manager for Windows, written in Rust. It aims to replace File Explorer for everyday work: it opens a folder in under a second, browses SSH servers and zip files like folders, previews almost any file in a pop-up, and has undo.

> **Status: early (v0.1).** It works and is used daily, but it is young software. Windows 11 only so far. It has no tabs, thumbnails or the full Windows right-click menu yet (see [What is missing](#what-is-missing)).

## Why

Opening a folder in Explorer takes seconds. m-files reads and sorts a folder of 4,700 items in about 35 ms and shows it in under a second from a cold start.

Cold launch of a folder, from starting the program to the folder showing, median of several runs on one Windows 11 PC:

| Folder | m-files | Explorer: window appears | Explorer: item count shown |
|---|---|---|---|
| `C:\Windows\System32` (4,690 items, 5 runs) | 0.75 s | 3.5 s | 4.8 s |
| `C:\Windows\WinSxS` (24,358 items, 3 runs) | 0.96 s | 3.8 s | 5.1 s |

Reading and sorting only (`m-files --cli bench <path>`): 34 ms and 395 ms. Memory: about 120 to 130 MB.

Caveats: one machine, cold launches only. A fresh Explorer window also starts its own shell parts. Browsing inside an already open Explorer window is much closer, and that is not measured yet.

## Features

**Browsing**
- Explorer-style layout: back / forward / up, breadcrumb address bar (Ctrl+L to type a path, `%VARS%` work), navigation pane, Details / List / Tiles views, natural-order sorting, hidden items toggle, light and dark theme.
- Opens on **This PC** (known folders and drives with usage bars). Pin folders to the sidebar.
- Cut, copy, paste (name clashes become "name - Copy"), rename (F2), new folder (Ctrl+Shift+N), delete to the Recycle Bin, Shift+Delete to delete permanently (asks first), multi-select, drag files in from other windows, Properties with live folder size.
- Nothing that touches the disk runs on the window thread: folders load in batches on a worker, so a slow network share or a sleeping cloud drive cannot freeze the window. The folder refreshes by itself when something else changes it.
- Online-only files (OneDrive, Google Drive placeholders) get a cloud icon and are not downloaded until you open them.

**File viewer (pop-up)**: double-click or Enter opens a file in a pop-up. Esc closes it, `<` / `>` step through the folder, F11 or the button goes full screen.
- Text and code with line numbers; Markdown rendered; CSV / TSV as a table; SQLite databases (tables and paged rows, read-only).
- Images (png, jpg, gif, bmp, webp, ico, tiff, svg) with mouse-wheel zoom and drag to pan.
- HTML and PDF through the Edge WebView2 runtime that ships with Windows.
- Video and audio in a built-in player (Space, arrows, M, F). Anything else shows as a hex dump.

**Search**: recursive name search (Ctrl+F). The 📄 button switches to searching inside files (text files up to 20 MB, case-insensitive, shows the first matching line).

**Zip archives**: a `.zip` opens like a folder (or type `zip://C:/path/a.zip!/inside`). Archives are read-only: open files in the viewer, copy and paste them out, or **Extract all**. **Compress to ZIP file** is in the right-click menu. Names that try to escape the folder (`..`) are skipped. 7z, rar and tar are not supported.

**Undo** (Ctrl+Z): the last 50 actions of a session. Undoes rename, move, copy, new items, upload, download, extract, compress and delete to the Recycle Bin. It cannot undo deleting on a server or Shift+Delete.

**SSH servers**: every host in `~/.ssh/config` appears under **SSH servers**, grouped by address with their users. Open one like a folder, or type `ssh://<alias>/path`.
- Uses the system `ssh`, `scp` and `sftp` with your own keys (key logins only, no password prompts, nothing stored).
- Browse, open files (downloaded to a temp folder), download, upload, rename, new folder and file, move, copy (inside a server, or between servers through a temp folder), delete, and search by name or contents (`find` / `grep`, needs a shell).
- SFTP-only accounts (chrooted logins) work through an `sftp` fallback; searching contents needs a shell.
- Safety: nothing on a server is overwritten (a clash becomes "name - Copy" or "New folder (2)"), deleting always asks and refuses the top of a server (`/`, `/home`, ...), and a server delete cannot be undone.

## Install and build

Requirements: Windows 11, the [Rust toolchain](https://rustup.rs) with the MSVC target, and the WebView2 runtime (already on Windows 11) for HTML, PDF and video.

```powershell
git clone <this repo>
cd mfiles
cargo build --release
.\target\release\m-files.exe            # opens This PC
.\target\release\m-files.exe C:\Users   # opens a folder
```

Settings (last folder, view, sort, pinned folders) are saved in `db.json` next to the exe. Terminal front end: `m-files --cli pc | ls [path] [-a] | find <path> <text> | bench <path> | ssh | ssh-ls <host> [path]`.

Tests: `cargo test`. Tests marked `#[ignore]` use the real Recycle Bin or real servers and are skipped by default. To run the server ones set `M_FILES_TEST_HOST` (an ssh alias with a shell), `M_FILES_TEST_SFTP_HOST` (an SFTP-only alias) and `M_FILES_TEST_SFTP_DIR` (a writable folder there), then `cargo test -- --ignored`. They only create and remove uniquely named items.

## Optional: make m-files your default (changes Windows settings)

These scripts change per-user Windows settings (current user only, no admin). Each has an undo. Read them before running.

| Script | What it does | Undo |
|---|---|---|
| `default_files_app.ps1` | m-files opens folders and drives for programs that ask Windows to. | `-Undo` |
| `install_guard.ps1` | Builds a small background helper (starts at login) so Win+E, the taskbar folder icon and "show in folder" open m-files instead of an Explorer window. It hides the new Explorer window, reads its folder, closes it and opens the folder in m-files. The taskbar, Start menu and desktop are untouched. Pause it by creating `%LOCALAPPDATA%\m-files\guard.off`. | `-Undo` |
| `install_picker.ps1` | Replaces the Open file dialog for chosen programs (default `claude.exe`, change with `-Apps a.exe,b.exe`) with the m-files picker, using a small COM wrapper DLL (`picker\`). Other programs and Save dialogs are untouched; if m-files can't start, the normal dialog is used. | `-Undo` |

Windows 11 does not allow replacing Explorer completely: the desktop, taskbar and Start menu stay with `explorer.exe`, and folders clicked inside an Explorer window still open there unless the guard is on.

## What is missing

Tabs, thumbnails, drag and drop between folders inside the app, 7z / rar archives, network locations beyond mapped drives, OneDrive status icons, and the real Windows shell context menu (so extensions such as 7-Zip are absent). Editing files in the viewer is not supported either; the viewer is read-only.

## Project layout

`src/core.rs` disk, SSH and archive logic with no UI · `src/ui.rs` the egui window · `src/cli.rs` terminal front end · `src/web.rs` the WebView2 window for HTML, PDF and media · `src/main.rs` dispatch · `src/test.rs` tests · `picker\` and `guard\` are separate small crates · `assets\` logo.

Built with [egui / eframe](https://github.com/emilk/egui), [wry](https://github.com/tauri-apps/wry), [rusqlite](https://github.com/rusqlite/rusqlite) and the [zip](https://github.com/zip-rs/zip2) crate.

## License

[MIT](LICENSE).
