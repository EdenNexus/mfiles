//! m-files desktop app (egui). Imports only from core.rs.
//!
//! Layout copies Windows 11 File Explorer: toolbar (back / forward / up / refresh, breadcrumb address bar,
//! search), command bar, navigation pane, file area, status bar. The "home" location is This PC itself:
//! the Folders block and the Devices and drives block with usage bars, exactly where Explorer puts them.

use crate::core::*;
use eframe::egui::{self, Align, Align2, Color32, FontId, Key, Layout, Rect, RichText, Rounding, Sense, Stroke, Vec2};
use egui_extras::{Column, Size, StripBuilder, TableBuilder};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Set when the user pressed Open in pick mode, so run() can exit with code 0 (cancel = 1).
static ACCEPTED: AtomicBool = AtomicBool::new(false);

const ACCENT: Color32 = Color32::from_rgb(0, 103, 192);
const FOLDER: Color32 = Color32::from_rgb(235, 176, 50);

// --------------------------------------------------------------------------
// State
// --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Open,
    OpenNewWindow,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    DeletePermanent,
    NewFolder,
    NewText,
    Refresh,
    Properties,
    Pin,
    Unpin,
    ShowInExplorer,
    Terminal,
    SelectAll,
    CopyPath,
    OpenDefault,
    Undo,
    Compress,
    ExtractAll,
}

enum Ev {
    Click { idx: usize, ctrl: bool, shift: bool },
    Double(usize),
    Secondary(usize),
    Act(Act),
}

struct Props {
    paths: Vec<PathBuf>,
    bytes: Arc<AtomicU64>,
    files: Arc<AtomicU64>,
    folders: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

struct OpDone {
    result: Result<Vec<PathBuf>, String>,
    label: String,
    undo: Option<Undo>,
}

/// What it takes to take an action back. Server deletes and permanent deletes cannot be undone, so they never get one.
enum Undo {
    MoveBack(Vec<(PathBuf, PathBuf)>),       // this PC: (where it is now, where it was)
    RemoteMoveBack(Vec<(PathBuf, PathBuf)>), // a server
    RemoveNew(Vec<PathBuf>),                 // this PC: items the action made go to the Recycle Bin
    RemoteRemove(Vec<PathBuf>),              // a server: items the action made are removed
    Restore(Vec<PathBuf>),                   // put back from the Recycle Bin
}

/// Everything worker threads send back to the UI thread.
enum Msg {
    Batch(u64, Vec<Entry>),
    Done(u64, Result<Option<std::time::SystemTime>, String>),
    Mtime(PathBuf, Option<std::time::SystemTime>),
    Drives(Vec<Drive>),
    Subdirs(PathBuf, Vec<PathBuf>),
    OpenErr(String),
    Preview(Result<Preview, String>),
    DbPage(PathBuf, usize, usize, Result<Vec<Vec<String>>, String>), // file, table index, page, rows
}

struct App {
    db: Db,
    cur: Option<PathBuf>, // None = This PC
    hist: Vec<Option<PathBuf>>,
    hi: usize,
    entries: Vec<Entry>,
    sel: HashSet<PathBuf>,
    anchor: Option<usize>,
    clip: Option<(Vec<PathBuf>, bool)>, // paths, is_cut
    drives: Vec<Drive>,
    folders: Vec<(String, PathBuf)>,
    pc_sel: Option<String>,
    // address bar
    addr: Option<String>,
    addr_focus: bool,
    // search
    search_text: String,
    search_focus: bool,
    search_rx: Option<Receiver<Entry>>,
    search_cancel: Arc<AtomicBool>,
    search_done: bool,
    in_search: bool,
    search_content: bool, // search inside files instead of names
    search_err: Arc<std::sync::Mutex<Option<String>>>,
    undo: Vec<(String, Undo)>,
    // editing
    rename: Option<(PathBuf, String)>,
    rename_focus: bool,
    confirm_delete: Option<Vec<PathBuf>>,
    props: Option<Props>,
    error: Option<String>,
    status: String,
    status_at: Instant,
    maxed: u8,
    viewer: Option<Preview>, // the file-opener pop-up
    md_cache: egui_commonmark::CommonMarkCache,
    img_zoom: f32, // image pop-up: 1.0 = fit to the window
    img_pan: Vec2,
    viewer_full: bool, // pop-up fills the whole window
    img_scale: f32, // real scale of the shown picture (1.0 = actual pixels), for the label
    db_sel: usize, // database pop-up: chosen table and page
    db_page: usize,
    db_loading: bool,
    table_header: bool, // table pop-up: first row is the header
    md_source: bool, // Markdown pop-up shows the source text instead of the formatted page
    viewer_wait: Option<String>, // name of the file being loaded for it
    page_at: Instant, // when the current page was shown: drives the fade-in and the growing usage bars
    // background work
    op_rx: Option<Receiver<OpDone>>,
    busy: Option<String>,
    // nav tree
    tree_open: HashSet<PathBuf>,
    tree_cache: HashMap<PathBuf, Vec<PathBuf>>,
    // misc
    scroll_to: Option<usize>,
    dir_mtime: Option<std::time::SystemTime>,
    last_poll: Instant,
    window_rect: Option<Rect>,
    // worker threads
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    load_gen: u64,
    load_cancel: Arc<AtomicBool>,
    loading: bool,
    load_incremental: bool,
    staging: Vec<Entry>,
    select_after_load: Vec<PathBuf>,
    mtime_inflight: bool,
    drives_inflight: bool,
    tree_pending: HashSet<PathBuf>,
    rename_after: bool,
    ssh_hosts: Vec<SshHost>,
    pick: Option<Pick>,
    pick_filter: usize,
}

/// `pick` = file chooser mode (see core.rs). Returns only after the window closes; in pick mode the
/// process then exits with 0 if a file was chosen and 1 if not.
pub fn run(start: Option<String>, pick: Option<Pick>) {
    let db = load_db();
    // The chooser has its own size (and never reuses the main window's saved position), so it always fits on screen.
    let saved: Option<[f32; 4]> = None; // always maximised: the old saved size and position are no longer used
    let [x, y, w, h] = saved.unwrap_or(if pick.is_some() { [160.0, 90.0, 1040.0, 660.0] } else { [120.0, 80.0, 1240.0, 780.0] });
    let mut vp = egui::ViewportBuilder::default()
        .with_title("m-files")
        .with_inner_size([w.max(700.0), h.max(450.0)]) // only the size "restore" goes back to
        .with_min_inner_size([640.0, 400.0])
        .with_visible(false) // shown only once it is maximised, so there is no jump from a small window
        .with_icon(egui::IconData { rgba: include_bytes!("../assets/logo_256.rgba").to_vec(), width: 256, height: 256 });
    if saved.is_some() {
        vp = vp.with_position([x.max(0.0), y.max(0.0)]);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    let is_pick = pick.is_some();
    let _ = eframe::run_native("m-files", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, db, start, pick)))));
    if is_pick {
        std::process::exit(if ACCEPTED.load(Ordering::Relaxed) { 0 } else { 1 });
    }
}

fn load_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let try_load = |fonts: &mut egui::FontDefinitions, key: &str, file: &str, front: bool| {
        if let Ok(bytes) = std::fs::read(format!("{}\\Fonts\\{}", win, file)) {
            fonts.font_data.insert(key.to_string(), egui::FontData::from_owned(bytes));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let is_prop = fam == egui::FontFamily::Proportional;
                let list = fonts.families.entry(fam).or_default();
                if front && is_prop {
                    list.insert(0, key.to_string());
                } else {
                    list.push(key.to_string());
                }
            }
        }
    };
    try_load(&mut fonts, "segoeui", "segoeui.ttf", true);
    try_load(&mut fonts, "seguisym", "seguisym.ttf", false);
    try_load(&mut fonts, "nirmala", "Nirmala.ttf", false); // Malayalam and other Indic names
    ctx.set_fonts(fonts);
}

fn apply_theme(ctx: &egui::Context, dark: bool) {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.selection.bg_fill = if dark { Color32::from_rgb(40, 70, 110) } else { Color32::from_rgb(204, 228, 247) };
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    if !dark {
        v.panel_fill = Color32::from_rgb(250, 250, 252);
        v.window_fill = Color32::WHITE;
    }
    v.widgets.hovered.weak_bg_fill = if dark { Color32::from_gray(60) } else { Color32::from_rgb(229, 241, 251) };
    v.widgets.inactive.rounding = Rounding::same(4.0);
    v.widgets.hovered.rounding = Rounding::same(4.0);
    v.widgets.active.rounding = Rounding::same(4.0);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(8.0, 4.0);
        for (_, f) in s.text_styles.iter_mut() {
            f.size *= 1.05;
        }
    });
}

impl App {
    fn new(cc: &eframe::CreationContext, db: Db, start: Option<String>, pick: Option<Pick>) -> App {
        load_fonts(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, db.dark);
        let start_loc = match start {
            Some(s) => parse_location(&s).ok().flatten(),
            None => db.last_path.as_ref().map(PathBuf::from).filter(|p| p.is_dir()),
        };
        let (tx, rx) = channel();
        let mut app = App {
            db,
            cur: None,
            hist: vec![None],
            hi: 0,
            entries: vec![],
            sel: HashSet::new(),
            anchor: None,
            clip: None,
            drives: vec![],
            folders: known_folders(),
            pc_sel: None,
            addr: None,
            addr_focus: false,
            search_text: String::new(),
            search_focus: false,
            search_rx: None,
            search_cancel: shared_flag(),
            search_done: true,
            in_search: false,
            search_content: false,
            search_err: Arc::new(std::sync::Mutex::new(None)),
            undo: vec![],
            rename: None,
            rename_focus: false,
            confirm_delete: None,
            props: None,
            error: None,
            status: String::new(),
            status_at: Instant::now(),
            maxed: 0,
            viewer: None,
            md_cache: egui_commonmark::CommonMarkCache::default(),
            img_zoom: 1.0,
            img_pan: Vec2::ZERO,
            viewer_full: false,
            img_scale: 1.0,
            db_sel: 0,
            db_page: 0,
            db_loading: false,
            table_header: true,
            md_source: false,
            viewer_wait: None,
            page_at: Instant::now(),
            op_rx: None,
            busy: None,
            tree_open: HashSet::new(),
            tree_cache: HashMap::new(),
            scroll_to: None,
            dir_mtime: None,
            last_poll: Instant::now(),
            window_rect: None,
            ctx: cc.egui_ctx.clone(),
            tx,
            rx,
            load_gen: 0,
            load_cancel: shared_flag(),
            loading: false,
            load_incremental: true,
            staging: vec![],
            select_after_load: vec![],
            mtime_inflight: false,
            drives_inflight: false,
            tree_pending: HashSet::new(),
            rename_after: false,
            ssh_hosts: ssh_hosts(),
            pick_filter: pick.as_ref().map(|p| p.filter_index).unwrap_or(0),
            pick,
        };
        app.request_drives();
        app.tree_open.insert(PathBuf::from("<pc>"));
        app.tree_open.insert(PathBuf::from("<qa>"));
        app.tree_open.insert(PathBuf::from("<ssh>"));
        if let Some(p) = start_loc {
            app.navigate(Some(p), true);
        } else {
            app.hist[0] = None;
        }
        app
    }

    // ---------------- navigation ----------------

    fn navigate(&mut self, loc: Option<PathBuf>, push: bool) {
        self.cancel_search();
        self.search_text.clear();
        self.sel.clear();
        self.anchor = None;
        self.rename = None;
        self.pc_sel = None;
        if push {
            self.hist.truncate(self.hi + 1);
            if self.hist.last() != Some(&loc) {
                self.hist.push(loc.clone());
            }
            self.hi = self.hist.len() - 1;
        }
        if let Some(p) = loc.as_ref().filter(|p| !is_virtual(p)) {
            for a in p.ancestors().skip(1) {
                self.tree_open.insert(a.to_path_buf());
            }
        }
        self.page_at = Instant::now();
        self.cur = loc;
        self.db.last_path = self.cur.as_ref().map(|p| p.to_string_lossy().into_owned());
        self.reload_with(true);
        if self.pick.is_none() {
            save_db(&self.db);
        }
    }

    fn go_back(&mut self) {
        if self.hi > 0 {
            self.hi -= 1;
            let l = self.hist[self.hi].clone();
            self.navigate(l, false);
        }
    }

    fn go_forward(&mut self) {
        if self.hi + 1 < self.hist.len() {
            self.hi += 1;
            let l = self.hist[self.hi].clone();
            self.navigate(l, false);
        }
    }

    fn go_up(&mut self) {
        if let Some(p) = self.cur.clone() {
            let parent = if is_remote(&p) { remote_parent(&p) } else if is_zip(&p) { zip_parent(&p) } else { p.parent().map(|x| x.to_path_buf()).filter(|x| !x.as_os_str().is_empty()) };
            self.navigate(parent, true);
        }
    }

    fn reload(&mut self) {
        self.reload_with(false);
    }

    /// Read the current folder on a worker thread, so a slow folder (network share, Google Drive) never
    /// freezes the window. `incremental`: show rows as they arrive (opening a folder); otherwise keep the
    /// old rows on screen until the new list is complete (refresh, auto-refresh).
    fn reload_with(&mut self, incremental: bool) {
        self.in_search = false;
        self.load_cancel.store(true, Ordering::Relaxed);
        self.load_gen += 1;
        self.staging.clear();
        match self.cur.clone() {
            None => {
                self.entries.clear();
                self.loading = false;
                self.dir_mtime = None;
                self.folders = known_folders();
                self.request_drives();
            }
            Some(p) => {
                if incremental {
                    self.entries.clear();
                    self.sel.clear();
                }
                self.load_incremental = incremental;
                self.loading = true;
                let cancel = shared_flag();
                self.load_cancel = cancel.clone();
                let (gen, tx, ctx, hidden) = (self.load_gen, self.tx.clone(), self.ctx.clone(), self.db.show_hidden);
                std::thread::spawn(move || {
                    if is_remote(&p) {
                        // one ssh round trip; the whole listing arrives at once
                        let (host, path) = remote_split(&p);
                        let r = remote_list(&host, &path, hidden);
                        if !cancel.load(Ordering::Relaxed) {
                            match r {
                                Ok(v) => {
                                    let _ = tx.send(Msg::Batch(gen, v));
                                    let _ = tx.send(Msg::Done(gen, Ok(None)));
                                }
                                Err(m) => {
                                    let _ = tx.send(Msg::Done(gen, Err(m)));
                                }
                            }
                            ctx.request_repaint();
                        }
                        return;
                    }
                    if is_zip(&p) {
                        let (archive, inner) = zip_split(&p);
                        let r = zip_list(&archive, &inner, hidden);
                        if !cancel.load(Ordering::Relaxed) {
                            match r {
                                Ok(v) => {
                                    let _ = tx.send(Msg::Batch(gen, v));
                                    let _ = tx.send(Msg::Done(gen, Ok(None)));
                                }
                                Err(m) => {
                                    let _ = tx.send(Msg::Done(gen, Err(m)));
                                }
                            }
                            ctx.request_repaint();
                        }
                        return;
                    }
                    let mtime = dir_mtime(&p);
                    let (tx2, ctx2, cancel2) = (tx.clone(), ctx.clone(), cancel.clone());
                    let r = list_dir_stream(&p, hidden, &mut |b| {
                        if cancel2.load(Ordering::Relaxed) {
                            return false;
                        }
                        let _ = tx2.send(Msg::Batch(gen, b));
                        ctx2.request_repaint();
                        true
                    });
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(Msg::Done(gen, r.map(|_| mtime)));
                        ctx.request_repaint();
                    }
                });
            }
        }
    }

    /// In pick mode the file-type box hides files that do not match (folders always stay).
    fn pick_keep(&self, e: &Entry) -> bool {
        match &self.pick {
            Some(p) if !p.filters.is_empty() => e.is_dir || matches_filter(&e.name, &p.filters[self.pick_filter.min(p.filters.len() - 1)].1),
            _ => true,
        }
    }

    fn accept_pick(&mut self, paths: Vec<PathBuf>) {
        let (out, multi) = match &self.pick {
            Some(p) => (p.out.clone(), p.multi),
            None => return,
        };
        if paths.iter().any(|p| is_virtual(p)) {
            self.error = Some("Pick a file on this PC. Copy it down from the server first.".into());
            return;
        }
        let paths = if multi { paths } else { paths.into_iter().take(1).collect() };
        match write_pick_result(&out, &paths) {
            Ok(()) => {
                ACCEPTED.store(true, Ordering::Relaxed);
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(m) => self.error = Some(m),
        }
    }

    /// Double-click / Enter / typed path on a file: choose it in pick mode, open it otherwise.
    fn open_file_path(&mut self, path: PathBuf) {
        if self.pick.is_some() {
            self.accept_pick(vec![path]);
        } else if is_zip_file(&path) {
            self.navigate(Some(zip_root(&path)), true); // an archive opens like a folder
        } else if should_launch(&path) {
            self.open_async(path); // programs, shortcuts, cloud docs: Windows starts them
        } else {
            self.open_viewer(path);
        }
    }

    /// Database pop-up: load another table or page in the background.
    fn db_fetch(&mut self, sel: usize, page: usize) {
        let (local, name) = match self.viewer.as_ref().and_then(|v| v.db_tables.get(sel).map(|t| (v.local.clone(), t.name.clone()))) {
            Some(x) => x,
            None => return,
        };
        self.db_sel = sel;
        self.db_page = page;
        self.db_loading = true;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = db_page(&local, &name, page);
            let _ = tx.send(Msg::DbPage(local, sel, page, r));
            ctx.request_repaint();
        });
    }

    /// HTML and PDF open in the built-in browser window (its own process, see web.rs).
    fn open_web(&mut self, p: &Preview) {
        let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--webview").arg(&p.local).arg("--title").arg(&p.name).spawn());
        match started {
            Ok(_) => self.say(format!("Opened {}", p.name)),
            Err(e) => self.error = Some(format!("Could not start the viewer: {e}")),
        }
    }

    /// The file opener: any file opens in a pop-up (text, code, images, everything else as hex).
    fn open_viewer(&mut self, path: PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.say(format!("{} {name}...", if is_remote(&path) { "Downloading" } else { "Opening" }));
        self.viewer_wait = Some(name);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = if is_virtual(&path) { virtual_fetch(&path).and_then(|local| load_preview(&path, &local)) } else { load_preview(&path, &path) };
            let _ = tx.send(Msg::Preview(r));
            ctx.request_repaint();
        });
    }

    fn pick_bar(&mut self, ctx: &egui::Context) {
        let pick = match self.pick.clone() {
            Some(p) => p,
            None => return,
        };
        let files: Vec<PathBuf> = self.entries.iter().filter(|e| !e.is_dir && self.sel.contains(&e.path)).map(|e| e.path.clone()).collect();
        let remote = self.cur.as_deref().map(is_remote).unwrap_or(false);
        let can = !files.is_empty() && files.len() == self.sel.len() && (pick.multi || files.len() == 1) && !remote;
        let mut names = files.iter().map(|p| format!("\"{}\"", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())).collect::<Vec<_>>().join(" ");
        let (mut accept, mut cancel, mut changed) = (false, false, false);
        egui::TopBottomPanel::bottom("pickbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("File name:");
                let w = (ui.available_width() - 420.0).max(120.0);
                ui.add(egui::TextEdit::singleline(&mut names).desired_width(w).interactive(false));
                if !pick.filters.is_empty() {
                    let cur_label = |i: usize| format!("{} ({})", pick.filters[i].0, pick.filters[i].1.join(";"));
                    egui::ComboBox::from_id_salt("pickfilter").selected_text(cur_label(self.pick_filter.min(pick.filters.len() - 1))).width(200.0).show_ui(ui, |ui| {
                        for i in 0..pick.filters.len() {
                            if ui.selectable_value(&mut self.pick_filter, i, cur_label(i)).clicked() {
                                changed = true;
                            }
                        }
                    });
                }
                if ui.add_enabled(can, egui::Button::new(RichText::new("Open").strong())).clicked() {
                    accept = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
            ui.add_space(4.0);
        });
        if changed {
            self.reload();
        }
        if accept {
            self.accept_pick(files);
        }
        if cancel {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn request_drives(&mut self) {
        if self.drives_inflight {
            return;
        }
        self.drives_inflight = true;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Drives(list_drives()));
            ctx.request_repaint();
        });
    }

    fn request_subdirs(&mut self, path: &Path) {
        if !self.tree_pending.insert(path.to_path_buf()) {
            return;
        }
        let (p, tx, ctx, hidden) = (path.to_path_buf(), self.tx.clone(), self.ctx.clone(), self.db.show_hidden);
        std::thread::spawn(move || {
            let v = subdirs(&p, hidden);
            let _ = tx.send(Msg::Subdirs(p, v));
            ctx.request_repaint();
        });
    }

    /// Opening an online-only file makes the sync client download it, which can take a while.
    fn open_async(&mut self, path: PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.say(format!("{} {name}...", if is_remote(&path) { "Downloading" } else { "Opening" }));
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let r = if is_virtual(&path) { virtual_fetch(&path).and_then(|local| open_item(&local)) } else { open_item(&path) };
            if let Err(m) = r {
                let _ = tx.send(Msg::OpenErr(m));
                ctx.request_repaint();
            }
        });
    }

    fn poll_msgs(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Batch(g, b) => {
                    if g != self.load_gen {
                        continue;
                    }
                    let b: Vec<Entry> = b.into_iter().filter(|e| self.pick_keep(e)).collect();
                    if self.load_incremental {
                        self.entries.extend(b);
                        sort_entries(&mut self.entries, self.db.sort_key, self.db.sort_asc);
                    } else {
                        self.staging.extend(b);
                    }
                }
                Msg::Done(g, r) => {
                    if g != self.load_gen {
                        continue;
                    }
                    self.loading = false;
                    match r {
                        Ok(mtime) => {
                            if !self.load_incremental {
                                self.entries = std::mem::take(&mut self.staging);
                                sort_entries(&mut self.entries, self.db.sort_key, self.db.sort_asc);
                            }
                            self.dir_mtime = mtime;
                            let existing: HashSet<PathBuf> = self.entries.iter().map(|e| e.path.clone()).collect();
                            self.sel.retain(|s| existing.contains(s));
                            if !self.select_after_load.is_empty() {
                                let want = std::mem::take(&mut self.select_after_load);
                                self.sel = want.into_iter().filter(|p| existing.contains(p)).collect();
                                self.anchor = self.entries.iter().position(|e| self.sel.contains(&e.path));
                                self.scroll_to = self.anchor;
                            }
                        }
                        Err(m) => {
                            self.dir_mtime = None;
                            self.select_after_load.clear();
                            self.entries.clear();
                            self.sel.clear();
                            self.error = Some(m);
                        }
                    }
                }
                Msg::Mtime(p, m) => {
                    self.mtime_inflight = false;
                    if self.cur.as_ref() == Some(&p) && !self.loading && !self.in_search && m != self.dir_mtime {
                        self.reload();
                    }
                }
                Msg::Drives(d) => {
                    self.drives_inflight = false;
                    self.drives = d;
                }
                Msg::Subdirs(p, v) => {
                    self.tree_pending.remove(&p);
                    self.tree_cache.insert(p, v);
                }
                Msg::OpenErr(m) => self.error = Some(m),
                Msg::DbPage(file, sel, page, r) => {
                    // an answer for a file or table that is no longer shown is dropped
                    if let Some(v) = self.viewer.as_mut().filter(|v| v.local == file && self.db_sel == sel && self.db_page == page) {
                        self.db_loading = false;
                        match r {
                            Ok(rows) => v.table = rows,
                            Err(m) => self.error = Some(m),
                        }
                    }
                }
                Msg::Preview(r) => {
                    self.viewer_wait = None;
                    match r {
                        Ok(p) if p.kind == PreviewKind::Web => {
                            self.viewer = None;
                            self.open_web(&p);
                        }
                        Ok(p) => {
                            self.md_source = false;
                            self.img_zoom = 1.0;
                            self.img_pan = Vec2::ZERO;
                            self.db_sel = 0;
                            self.db_page = 0;
                            self.db_loading = false;
                            self.viewer = Some(p);
                        }
                        Err(m) => self.error = Some(m),
                    }
                }
            }
        }
    }

    fn resort(&mut self) {
        sort_entries(&mut self.entries, self.db.sort_key, self.db.sort_asc);
        save_db(&self.db);
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_at = Instant::now();
    }

    // ---------------- search ----------------

    fn cancel_search(&mut self) {
        self.search_cancel.store(true, Ordering::Relaxed);
        self.search_rx = None;
    }

    fn start_search(&mut self) {
        let q = self.search_text.trim().to_string();
        let root = match self.cur.clone() {
            Some(r) if !q.is_empty() => r,
            _ => return,
        };
        self.cancel_search();
        let cancel = shared_flag();
        self.search_cancel = cancel.clone();
        let (tx, rx) = channel();
        let hidden = self.db.show_hidden;
        let content = self.search_content;
        let err = Arc::new(std::sync::Mutex::new(None));
        self.search_err = err.clone();
        std::thread::spawn(move || {
            if is_zip(&root) {
                return;
            }
            if is_remote(&root) {
                let (host, dir) = remote_split(&root);
                let r = remote_search(&host, &dir, &q, content, hidden, 3000, &cancel, &mut |e| {
                    let _ = tx.send(e);
                });
                if let Err(m) = r {
                    if let Ok(mut g) = err.lock() {
                        *g = Some(m);
                    }
                }
            } else if content {
                search_contents(&root, &q, hidden, 3000, &cancel, &mut |e| {
                    let _ = tx.send(e);
                });
            } else {
                search(&root, &q, hidden, 5000, &cancel, &mut |e| {
                    let _ = tx.send(e);
                });
            }
        });
        self.search_rx = Some(rx);
        self.search_done = false;
        self.in_search = true;
        self.entries.clear();
        self.sel.clear();
    }

    fn poll_search(&mut self) {
        if let Some(rx) = &self.search_rx {
            let mut got = false;
            loop {
                match rx.try_recv() {
                    Ok(e) => {
                        self.entries.push(e);
                        got = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.search_done = true;
                        break;
                    }
                }
            }
            if got {
                sort_entries(&mut self.entries, self.db.sort_key, self.db.sort_asc);
            }
            if self.search_done {
                self.search_rx = None;
                let m = self.search_err.lock().ok().and_then(|mut g| g.take());
                if let Some(m) = m {
                    self.error = Some(m);
                }
            }
        }
    }

    // ---------------- selection ----------------

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.entries.iter().filter(|e| self.sel.contains(&e.path)).map(|e| e.path.clone()).collect()
    }

    fn click_item(&mut self, idx: usize, ctrl: bool, shift: bool) {
        if idx >= self.entries.len() {
            return;
        }
        let path = self.entries[idx].path.clone();
        if shift && self.anchor.is_some() {
            let a = self.anchor.unwrap().min(self.entries.len() - 1);
            let (lo, hi) = (a.min(idx), a.max(idx));
            if !ctrl {
                self.sel.clear();
            }
            for i in lo..=hi {
                self.sel.insert(self.entries[i].path.clone());
            }
        } else if ctrl {
            if !self.sel.remove(&path) {
                self.sel.insert(path);
            }
            self.anchor = Some(idx);
        } else {
            self.sel.clear();
            self.sel.insert(path);
            self.anchor = Some(idx);
        }
    }

    fn open_entry(&mut self, idx: usize) {
        if let Some(e) = self.entries.get(idx).cloned() {
            if e.is_dir {
                self.navigate(Some(e.path), true);
            } else {
                self.open_file_path(e.path);
            }
        }
    }

    fn move_selection(&mut self, delta: isize, extend: bool) {
        if self.entries.is_empty() {
            return;
        }
        let cur = self
            .entries
            .iter()
            .position(|e| self.sel.contains(&e.path))
            .map(|i| if delta > 0 { self.entries.iter().rposition(|e| self.sel.contains(&e.path)).unwrap_or(i) } else { i });
        let next = match cur {
            None => if delta > 0 { 0 } else { self.entries.len() - 1 },
            Some(i) => (i as isize + delta).clamp(0, self.entries.len() as isize - 1) as usize,
        };
        if extend {
            let a = self.anchor.unwrap_or(next);
            self.anchor = Some(a);
            self.click_item(next, false, true);
        } else {
            self.click_item(next, false, false);
        }
        self.scroll_to = Some(next);
    }

    // ---------------- actions ----------------

    fn spawn_op(&mut self, label: &str, ctx: &egui::Context, f: impl FnOnce() -> Result<Vec<PathBuf>, String> + Send + 'static) -> bool {
        self.spawn_op_u(label, ctx, move || f().map(|p| (p, None)))
    }

    /// Like `spawn_op`, and the closure may also say how to undo what it did.
    fn spawn_op_u(&mut self, label: &str, ctx: &egui::Context, f: impl FnOnce() -> Result<(Vec<PathBuf>, Option<Undo>), String> + Send + 'static) -> bool {
        if self.busy.is_some() {
            self.say("Please wait for the current operation to finish.");
            return false;
        }
        let (tx, rx) = channel();
        let label_s = label.to_string();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let (result, undo) = match f() {
                Ok((p, u)) => (Ok(p), u),
                Err(m) => (Err(m), None),
            };
            let _ = tx.send(OpDone { result, label: label_s, undo });
            ctx2.request_repaint();
        });
        self.op_rx = Some(rx);
        self.busy = Some(label.to_string());
        true
    }

    fn poll_ops(&mut self) {
        let done = match &self.op_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(d) = done {
            self.op_rx = None;
            self.busy = None;
            self.tree_cache.clear();
            match d.result {
                Ok(paths) => {
                    if let Some(u) = d.undo {
                        self.undo.push((d.label.clone(), u));
                        if self.undo.len() > 50 {
                            self.undo.remove(0);
                        }
                    }
                    if self.rename_after {
                        self.rename_after = false;
                        if let Some(p) = paths.first() {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            self.rename = Some((p.clone(), name));
                            self.rename_focus = true;
                        }
                    }
                    if !paths.is_empty() {
                        self.select_after_load = paths.clone();
                    }
                    if !self.in_search {
                        self.reload();
                    }
                    self.say(format!("{} done", d.label));
                }
                Err(m) => {
                    self.rename_after = false;
                    self.reload();
                    self.error = Some(m);
                }
            }
        }
    }

    /// Paste is possible in a folder on this PC, and on a server when the clipboard holds copied local files (= upload).
    fn can_paste(&self) -> bool {
        let here = match &self.cur {
            Some(c) if !self.in_search => c,
            _ => return false,
        };
        if is_zip(here) {
            return false;
        }
        match &self.clip {
            None => false,
            Some((items, cut)) => {
                if is_remote(here) {
                    items.iter().all(|p| is_remote(p)) || (!*cut && items.iter().all(|p| !is_virtual(p)))
                } else {
                    !(*cut && items.iter().any(|p| is_virtual(p)))
                }
            }
        }
    }

    /// Why an action is not possible in the folder being shown (servers and archives have their limits).
    fn blocked(&self, a: &Act) -> Option<&'static str> {
        let cur = self.cur.as_deref()?;
        if is_zip(cur) {
            let no = matches!(a, Act::Cut | Act::Rename | Act::Delete | Act::DeletePermanent | Act::NewFolder | Act::NewText | Act::Paste | Act::Compress | Act::Properties | Act::Terminal) || writes(a);
            return if no { Some("Archives are read-only here. Copy files out (Copy, then Paste in a folder), or use Extract all.") } else { None };
        }
        if is_remote(cur) {
            if *a == Act::Properties {
                return Some("Properties are not available for SSH items yet.");
            }
            if *a == Act::Compress || writes(a) {
                return Some("Not available on a server: pinning, Show in Explorer and Compress.");
            }
        }
        None
    }

    /// Take back the last action that can be undone.
    fn run_undo(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            self.say("Please wait for the current operation to finish.");
            return;
        }
        let (label, u) = match self.undo.pop() {
            Some(x) => x,
            None => {
                self.say("Nothing to undo");
                return;
            }
        };
        self.tree_cache.clear();
        let name = format!("Undo {}", label.to_lowercase());
        self.spawn_op(&name, ctx, move || match u {
            Undo::MoveBack(pairs) => {
                let mut back = vec![];
                for (now, orig) in pairs.iter().rev() {
                    move_exact(now, orig)?;
                    back.push(orig.clone());
                }
                Ok(back)
            }
            Undo::RemoteMoveBack(pairs) => {
                let mut back = vec![];
                for (now, orig) in pairs.iter().rev() {
                    remote_move_exact(now, orig)?;
                    back.push(orig.clone());
                }
                Ok(back)
            }
            Undo::RemoveNew(paths) => recycle(&paths).map(|_| vec![]),
            Undo::RemoteRemove(paths) => remote_delete(&paths).map(|_| vec![]),
            Undo::Restore(paths) => restore_from_recycle(&paths).map(|_| paths),
        });
    }

    fn do_act(&mut self, act: Act, ctx: &egui::Context) {
        if let Some(why) = self.blocked(&act) {
            self.say(why);
            return;
        }
        let sel = self.selected_paths();
        match act {
            Act::Open => {
                if self.pick.is_some() {
                    let files: Vec<PathBuf> = self.entries.iter().filter(|e| !e.is_dir && self.sel.contains(&e.path)).map(|e| e.path.clone()).collect();
                    let multi = self.pick.as_ref().map(|p| p.multi).unwrap_or(false);
                    if !files.is_empty() && files.len() == sel.len() && (multi || files.len() == 1) {
                        self.accept_pick(files);
                        return;
                    }
                }
                if sel.len() == 1 {
                    if let Some(i) = self.entries.iter().position(|e| e.path == sel[0]) {
                        self.open_entry(i);
                    }
                } else {
                    for p in sel {
                        if p.is_file() {
                            self.open_async(p); // several files at once go to their default programs
                        }
                    }
                }
            }
            Act::OpenDefault => {
                for p in sel {
                    if !p.is_dir() {
                        self.open_async(p);
                    }
                }
            }
            Act::OpenNewWindow => {
                if let (Some(p), Ok(exe)) = (sel.first(), std::env::current_exe()) {
                    let _ = std::process::Command::new(exe).arg(p).spawn();
                }
            }
            Act::Cut | Act::Copy => {
                if !sel.is_empty() {
                    let cut = act == Act::Cut;
                    // The window toolkit only delivers Ctrl+V when the system clipboard holds text, so the
                    // paths go there too (handy for pasting into other programs as well).
                    ctx.copy_text(sel.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n"));
                    self.say(format!("{} item(s) {}", sel.len(), if cut { "cut" } else { "copied" }));
                    self.clip = Some((sel, cut));
                }
            }
            Act::Paste => {
                let dest = match (&self.cur, sel.first()) {
                    (Some(c), _) if !self.in_search => c.clone(),
                    _ => return,
                };
                if let Some((items, cut)) = self.clip.clone() {
                    let all = |f: fn(&Path) -> bool| items.iter().all(|p| f(p));
                    let none = |f: fn(&Path) -> bool| items.iter().all(|p| !f(p));
                    self.tree_cache.remove(&dest);
                    if is_remote(&dest) {
                        if all(is_remote) {
                            if cut {
                                if self.spawn_op_u("Move", ctx, move || {
                                    let made = remote_move(&items, &dest)?;
                                    let pairs = made.iter().cloned().zip(items.iter().cloned()).filter(|(a, b)| a != b).collect();
                                    Ok((made, Some(Undo::RemoteMoveBack(pairs))))
                                }) {
                                    self.clip = None;
                                }
                            } else {
                                self.spawn_op_u("Copy", ctx, move || remote_copy(&items, &dest).map(|m| (m.clone(), Some(Undo::RemoteRemove(m)))));
                            }
                        } else if none(is_virtual) {
                            if cut {
                                self.error = Some("Use Copy, not Cut, to upload: Cut would remove your files from this PC. Delete them yourself after the upload if you want.".into());
                            } else {
                                self.spawn_op_u("Upload", ctx, move || remote_upload(&items, &dest).map(|m| (m.clone(), Some(Undo::RemoteRemove(m)))));
                            }
                        } else {
                            self.error = Some("These items can't be pasted onto a server: archives are read-only, and items from different places can't be mixed.".into());
                        }
                        return;
                    }
                    if all(is_zip) {
                        if cut {
                            self.error = Some("Archives are read-only: use Copy to take files out.".into());
                        } else {
                            self.spawn_op_u("Extract", ctx, move || zip_extract_items(&items, &dest).map(|m| (m.clone(), Some(Undo::RemoveNew(m)))));
                        }
                        return;
                    }
                    if all(is_remote) {
                        if cut {
                            self.error = Some("Cut on a server moves things inside the server. To bring files to this PC use Copy, then Paste.".into());
                        } else {
                            self.spawn_op_u("Download", ctx, move || remote_download(&items, &dest).map(|m| (m.clone(), Some(Undo::RemoveNew(m)))));
                        }
                        return;
                    }
                    if !none(is_virtual) {
                        self.error = Some("Items from a server, an archive and this PC can't be pasted together.".into());
                        return;
                    }
                    let label = if cut { "Move" } else { "Copy" };
                    if self.spawn_op_u(label, ctx, move || {
                        let made = paste(&items, &dest, cut)?;
                        let undo = if cut {
                            Undo::MoveBack(made.iter().cloned().zip(items.iter().cloned()).filter(|(a, b)| a != b).collect())
                        } else {
                            Undo::RemoveNew(made.clone())
                        };
                        Ok((made, Some(undo)))
                    }) && cut
                    {
                        self.clip = None;
                    }
                }
            }
            Act::Rename => {
                if sel.len() == 1 {
                    let name = if is_remote(&sel[0]) { remote_name(&sel[0]) } else { sel[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() };
                    self.rename = Some((sel[0].clone(), name));
                    self.rename_focus = true;
                }
            }
            Act::Delete if sel.first().map(|p| is_remote(p)).unwrap_or(false) => {
                if !sel.is_empty() {
                    self.confirm_delete = Some(sel); // no Recycle Bin on a server: always ask
                }
            }
            Act::Delete => {
                if !sel.is_empty() {
                    let again = sel.clone();
                    self.spawn_op_u("Delete", ctx, move || recycle(&sel).map(|_| (vec![], Some(Undo::Restore(again)))));
                }
            }
            Act::DeletePermanent => {
                if !sel.is_empty() {
                    self.confirm_delete = Some(sel);
                }
            }
            Act::NewFolder | Act::NewText => {
                if let (Some(dir), false) = (self.cur.clone(), self.in_search) {
                    let folder = act == Act::NewFolder;
                    self.tree_cache.remove(&dir);
                    let label = if folder { "New folder" } else { "New file" };
                    if self.spawn_op_u(label, ctx, move || {
                        let r = if is_remote(&dir) {
                            if folder { remote_new_folder(&dir) } else { remote_new_file(&dir, "New Text Document.txt") }
                        } else if folder {
                            new_folder(&dir)
                        } else {
                            new_file(&dir, "New Text Document.txt")
                        };
                        r.map(|p| {
                            let undo = if is_remote(&p) { Undo::RemoteRemove(vec![p.clone()]) } else { Undo::RemoveNew(vec![p.clone()]) };
                            (vec![p], Some(undo))
                        })
                    }) {
                        self.rename_after = true;
                    }
                }
            }
            Act::Undo => self.run_undo(ctx),
            Act::Compress => {
                if !sel.is_empty() {
                    self.spawn_op_u("Compress", ctx, move || zip_create(&sel).map(|z| (vec![z.clone()], Some(Undo::RemoveNew(vec![z])))));
                }
            }
            Act::ExtractAll => {
                let archive = match (&self.cur, sel.first()) {
                    (Some(c), _) if is_zip(c) => zip_split(c).0,
                    (_, Some(p)) if is_zip_file(p) => p.clone(),
                    _ => return,
                };
                self.spawn_op_u("Extract", ctx, move || zip_extract_all(&archive).map(|d| (vec![d.clone()], Some(Undo::RemoveNew(vec![d])))));
            }
            Act::Refresh => {
                self.tree_cache.clear();
                self.reload();
                self.say("Refreshed");
            }
            Act::Properties => {
                let paths = if sel.is_empty() { self.cur.iter().cloned().collect() } else { sel };
                if paths.is_empty() {
                    return;
                }
                let p = Props {
                    paths: paths.clone(),
                    bytes: Arc::new(AtomicU64::new(0)),
                    files: Arc::new(AtomicU64::new(0)),
                    folders: Arc::new(AtomicU64::new(0)),
                    cancel: shared_flag(),
                };
                let (b, f, d, c) = (p.bytes.clone(), p.files.clone(), p.folders.clone(), p.cancel.clone());
                let ctx2 = ctx.clone();
                std::thread::spawn(move || {
                    for path in paths {
                        if path.is_dir() {
                            folder_stats(&path, &b, &f, &d, &c);
                        } else if let Ok(m) = std::fs::metadata(&path) {
                            b.fetch_add(m.len(), Ordering::Relaxed);
                            f.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    c.store(true, Ordering::Relaxed); // marks "finished"
                    ctx2.request_repaint();
                });
                self.props = Some(p);
            }
            Act::Pin => {
                for p in sel {
                    let s = p.to_string_lossy().into_owned();
                    if p.is_dir() && !self.db.pinned.contains(&s) {
                        self.db.pinned.push(s);
                    }
                }
                save_db(&self.db);
            }
            Act::Unpin => {
                let set: HashSet<String> = sel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                self.db.pinned.retain(|p| !set.contains(p));
                save_db(&self.db);
            }
            Act::ShowInExplorer => {
                if let Some(p) = sel.first() {
                    show_in_explorer(p);
                }
            }
            Act::Terminal => {
                let dir = match sel.first() {
                    Some(p) if p.is_dir() => Some(p.clone()),
                    _ => self.cur.clone(),
                };
                if let Some(d) = dir {
                    open_terminal(&d);
                }
            }
            Act::SelectAll => {
                self.sel = self.entries.iter().map(|e| e.path.clone()).collect();
                self.anchor = if self.entries.is_empty() { None } else { Some(0) };
            }
            Act::CopyPath => {
                let text: Vec<String> = sel.iter().map(|p| p.display().to_string()).collect();
                if !text.is_empty() {
                    ctx.copy_text(text.join("\r\n"));
                    self.say("Path copied");
                }
            }
        }
    }

    fn commit_rename(&mut self) {
        if let Some((path, name)) = self.rename.take() {
            let current = if is_remote(&path) { remote_name(&path) } else { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() };
            if current == name {
                return;
            }
            if let Some(parent) = path.parent() {
                self.tree_cache.remove(parent);
            }
            let ctx = self.ctx.clone();
            self.spawn_op_u("Rename", &ctx, move || {
                if is_remote(&path) {
                    let new = remote_rename(&path, &name)?;
                    let undo = if new == path { None } else { Some(Undo::RemoteMoveBack(vec![(new.clone(), path.clone())])) };
                    Ok((vec![new], undo))
                } else {
                    let new = rename(&path, &name)?;
                    let undo = if new == path { None } else { Some(Undo::MoveBack(vec![(new.clone(), path.clone())])) };
                    Ok((vec![new], undo))
                }
            });
        }
    }

    // ---------------- keyboard ----------------

    fn keys(&mut self, ctx: &egui::Context) {
        let typing = ctx.wants_keyboard_input();
        let mut acts: Vec<Act> = vec![];
        let mut nav: Option<i32> = None; // -1 back, 1 forward, 2 up
        let mut focus_addr = false;
        let mut focus_search = false;
        let (mut mv, mut extend, mut home_end) = (0isize, false, 0);
        let mut esc = false;
        let mut enter = false;
        ctx.input(|i| {
            let shift = i.modifiers.shift;
            let cmd = i.modifiers.command;
            let alt = i.modifiers.alt;
            for ev in &i.events {
                if typing {
                    break;
                }
                match ev {
                    egui::Event::Copy => acts.push(Act::Copy),
                    egui::Event::Cut => acts.push(Act::Cut),
                    egui::Event::Paste(_) => acts.push(Act::Paste),
                    _ => {}
                }
            }
            if alt && i.key_pressed(Key::ArrowLeft) { nav = Some(-1); }
            if alt && i.key_pressed(Key::ArrowRight) { nav = Some(1); }
            if alt && i.key_pressed(Key::ArrowUp) { nav = Some(2); }
            if alt && i.key_pressed(Key::Enter) { acts.push(Act::Properties); }
            if cmd && i.key_pressed(Key::L) { focus_addr = true; }
            if (cmd && i.key_pressed(Key::F)) || i.key_pressed(Key::F3) { focus_search = true; }
            if i.key_pressed(Key::F5) { acts.push(Act::Refresh); }
            if i.key_pressed(Key::Escape) { esc = true; }
            if typing {
                return;
            }
            if i.key_pressed(Key::Backspace) { nav = Some(-1); }
            if cmd && shift && i.key_pressed(Key::N) { acts.push(Act::NewFolder); }
            if cmd && !shift && i.key_pressed(Key::A) { acts.push(Act::SelectAll); }
            if cmd && !shift && i.key_pressed(Key::Z) { acts.push(Act::Undo); }
            if i.key_pressed(Key::F2) { acts.push(Act::Rename); }
            if i.key_pressed(Key::Delete) { acts.push(if shift { Act::DeletePermanent } else { Act::Delete }); }
            if i.key_pressed(Key::Enter) && !alt { enter = true; }
            if !alt && !cmd {
                if i.key_pressed(Key::ArrowDown) { mv = 1; }
                if i.key_pressed(Key::ArrowUp) { mv = -1; }
                if i.key_pressed(Key::PageDown) { mv = 12; }
                if i.key_pressed(Key::PageUp) { mv = -12; }
                if i.key_pressed(Key::Home) { home_end = -1; }
                if i.key_pressed(Key::End) { home_end = 1; }
                extend = shift;
            }
        });
        if self.viewer.is_some() {
            // the list behind the pop-up must not react (Delete, Enter, arrows ...); Left/Right switch files there
            acts.clear();
            nav = None;
            enter = false;
            mv = 0;
            home_end = 0;
            focus_addr = false;
            focus_search = false;
        }
        if esc && self.viewer.is_some() {
            self.viewer = None;
        } else if esc && self.rename.is_none() && self.addr.is_none() {
            if self.in_search || !self.search_text.is_empty() {
                self.cancel_search();
                self.search_text.clear();
                self.reload();
            } else if self.sel.is_empty() && self.pick.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.sel.clear();
            }
        }
        match nav {
            Some(-1) => self.go_back(),
            Some(1) => self.go_forward(),
            Some(2) => self.go_up(),
            _ => {}
        }
        if focus_addr {
            self.addr = Some(match &self.cur {
                Some(p) => p.display().to_string(),
                None => "This PC".into(),
            });
            self.addr_focus = true;
        }
        if focus_search {
            self.search_focus = true;
        }
        if enter && !self.sel.is_empty() {
            acts.push(Act::Open);
        }
        if mv != 0 {
            self.move_selection(mv, extend);
        }
        if home_end != 0 && !self.entries.is_empty() {
            let i = if home_end < 0 { 0 } else { self.entries.len() - 1 };
            self.click_item(i, false, extend);
            self.scroll_to = Some(i);
        }
        for a in acts {
            self.do_act(a, ctx);
        }
    }

    // ---------------- drawing: top ----------------

    fn crumbs(&self) -> Vec<(String, Option<PathBuf>)> {
        let mut out = vec![("This PC".to_string(), None)];
        if let Some(p) = &self.cur {
            if is_remote(p) {
                let (host, path) = remote_split(p);
                out.push((host.clone(), Some(remote_root(&host))));
                let mut acc = String::new();
                for seg in path.split('/').filter(|x| !x.is_empty()) {
                    acc.push('/');
                    acc.push_str(seg);
                    out.push((seg.to_string(), Some(remote_make(&host, &acc))));
                }
                return out;
            }
            if is_zip(p) {
                let (archive, inner) = zip_split(p);
                if let Some(parent) = archive.parent() {
                    out.extend(self.local_crumbs(parent));
                }
                out.push((archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), Some(zip_root(&archive))));
                let mut acc = String::new();
                for seg in inner.split('/').filter(|x| !x.is_empty()) {
                    acc.push('/');
                    acc.push_str(seg);
                    out.push((seg.to_string(), Some(zip_make(&archive, &acc))));
                }
                return out;
            }
            out.extend(self.local_crumbs(p));
        }
        out
    }

    fn local_crumbs(&self, p: &Path) -> Vec<(String, Option<PathBuf>)> {
        let mut out = vec![];
        let mut anc: Vec<&Path> = p.ancestors().filter(|a| !a.as_os_str().is_empty()).collect();
        anc.reverse();
        for a in anc {
            let label = match a.file_name() {
                Some(n) => n.to_string_lossy().into_owned(),
                None => {
                    let s = a.display().to_string();
                    let letter = s.chars().next().unwrap_or('C').to_ascii_uppercase();
                    match self.drives.iter().find(|d| d.letter == letter) {
                        Some(d) => drive_title(d),
                        None => s,
                    }
                }
            };
            out.push((label, Some(a.to_path_buf())));
        }
        out
    }

    fn top_bars(&mut self, ctx: &egui::Context) {
        let mut go: Option<Option<PathBuf>> = None;
        egui::TopBottomPanel::top("toolbar").frame(egui::Frame::none().fill(ctx.style().visuals.panel_fill).inner_margin(egui::Margin::symmetric(8.0, 6.0))).show(ctx, |ui| {
            StripBuilder::new(ui)
                .size(Size::exact(150.0))
                .size(Size::remainder())
                .size(Size::exact(290.0))
                .horizontal(|mut strip| {
                    strip.cell(|ui| {
                        ui.horizontal(|ui| {
                            if ui.add_enabled(self.hi > 0, egui::Button::new("⬅").frame(false)).on_hover_text("Back (Alt+Left)").clicked() {
                                self.go_back();
                            }
                            if ui.add_enabled(self.hi + 1 < self.hist.len(), egui::Button::new("➡").frame(false)).on_hover_text("Forward (Alt+Right)").clicked() {
                                self.go_forward();
                            }
                            if ui.add_enabled(self.cur.is_some(), egui::Button::new("⬆").frame(false)).on_hover_text("Up (Alt+Up)").clicked() {
                                self.go_up();
                            }
                            if ui.add(egui::Button::new("⟳").frame(false)).on_hover_text("Refresh (F5)").clicked() {
                                self.do_act(Act::Refresh, ctx);
                            }
                        });
                    });
                    strip.cell(|ui| self.address_bar(ui, &mut go));
                    strip.cell(|ui| {
                        let in_zip = self.cur.as_deref().map(is_zip).unwrap_or(false);
                        let name_of = |p: &Path| if is_remote(p) { remote_name(p) } else { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()) };
                        let hint = match &self.cur {
                            Some(p) if is_zip(p) => "Search (not inside archives)".to_string(),
                            Some(p) => format!("Search {}{}", name_of(p), if self.search_content { " (inside files)" } else { "" }),
                            None => "Search (open a folder first)".into(),
                        };
                        let enabled = self.cur.is_some() && !in_zip;
                        ui.horizontal(|ui| {
                            let tog = ui.add_enabled(enabled, egui::SelectableLabel::new(self.search_content, "📄")).on_hover_text("Search inside files (what is written in them) instead of file names");
                            if tog.clicked() {
                                self.search_content = !self.search_content;
                                if self.in_search && !self.search_text.trim().is_empty() {
                                    self.start_search();
                                }
                            }
                            let r = ui.add_enabled(enabled, egui::TextEdit::singleline(&mut self.search_text).hint_text(hint).desired_width(ui.available_width()));
                            if self.search_focus {
                                r.request_focus();
                                self.search_focus = false;
                            }
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                if self.search_text.trim().is_empty() {
                                    self.cancel_search();
                                    self.reload();
                                } else {
                                    self.start_search();
                                }
                            } else if r.changed() && self.search_text.is_empty() && self.in_search {
                                self.cancel_search();
                                self.reload();
                            }
                        });
                    });
                });
        });
        if let Some(l) = go {
            self.navigate(l, true);
        }
        egui::TopBottomPanel::top("commands").frame(egui::Frame::none().fill(ctx.style().visuals.panel_fill).inner_margin(egui::Margin::symmetric(8.0, 4.0))).show(ctx, |ui| {
            let can_edit = self.cur.is_some() && !self.in_search && !self.cur.as_deref().map(is_zip).unwrap_or(false);
            let has_sel = !self.sel.is_empty();
            let mut act: Option<Act> = None;
            ui.horizontal(|ui| {
                ui.add_enabled_ui(can_edit, |ui| {
                    ui.menu_button("➕ New", |ui| {
                        if ui.button("📁  Folder").clicked() { act = Some(Act::NewFolder); ui.close_menu(); }
                        if ui.button("📄  Text Document").clicked() { act = Some(Act::NewText); ui.close_menu(); }
                    });
                });
                if self.cur.as_deref().map(is_zip).unwrap_or(false) && ui.button("📦 Extract all").on_hover_text("Unpack the whole archive into a new folder next to it").clicked() { act = Some(Act::ExtractAll); }
                ui.separator();
                if ui.add_enabled(has_sel && self.blocked(&Act::Cut).is_none(), egui::Button::new("✂ Cut")).clicked() { act = Some(Act::Cut); }
                if ui.add_enabled(has_sel, egui::Button::new("⎘ Copy")).clicked() { act = Some(Act::Copy); }
                if ui.add_enabled(self.can_paste(), egui::Button::new("📋 Paste")).clicked() { act = Some(Act::Paste); }
                if ui.add_enabled(self.sel.len() == 1 && self.blocked(&Act::Rename).is_none(), egui::Button::new("✏ Rename")).clicked() { act = Some(Act::Rename); }
                if ui.add_enabled(has_sel && self.blocked(&Act::Delete).is_none(), egui::Button::new("🗑 Delete")).clicked() { act = Some(Act::Delete); }
                let tip = match self.undo.last() { Some((l, _)) => format!("Undo {} (Ctrl+Z)", l.to_lowercase()), None => "Nothing to undo".to_string() };
                if ui.add_enabled(!self.undo.is_empty() && self.busy.is_none(), egui::Button::new("↶ Undo")).on_hover_text(tip).clicked() { act = Some(Act::Undo); }
                ui.separator();
                ui.menu_button("⇅ Sort", |ui| {
                    let mut changed = false;
                    for (k, n) in [(SortKey::Name, "Name"), (SortKey::Modified, "Date modified"), (SortKey::Type, "Type"), (SortKey::Size, "Size")] {
                        if ui.radio_value(&mut self.db.sort_key, k, n).clicked() { changed = true; }
                    }
                    ui.separator();
                    if ui.radio_value(&mut self.db.sort_asc, true, "Ascending").clicked() { changed = true; }
                    if ui.radio_value(&mut self.db.sort_asc, false, "Descending").clicked() { changed = true; }
                    if changed { self.resort(); }
                });
                ui.menu_button("☰ View", |ui| {
                    let mut changed = false;
                    for (v, n) in [(ViewMode::Details, "Details"), (ViewMode::List, "List"), (ViewMode::Tiles, "Tiles")] {
                        if ui.radio_value(&mut self.db.view, v, n).clicked() { changed = true; }
                    }
                    ui.separator();
                    if ui.checkbox(&mut self.db.show_hidden, "Hidden items").clicked() { changed = true; self.reload(); }
                    if ui.checkbox(&mut self.db.dark, "Dark mode").clicked() { changed = true; apply_theme(ctx, self.db.dark); }
                    if changed { save_db(&self.db); }
                });
                if ui.add_enabled(self.cur.is_some(), egui::Button::new("⌨ Terminal")).clicked() { act = Some(Act::Terminal); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new("ⓘ Properties")).clicked() { act = Some(Act::Properties); }
                });
            });
            if let Some(a) = act {
                self.do_act(a, ctx);
            }
        });
    }

    fn address_bar(&mut self, ui: &mut egui::Ui, go: &mut Option<Option<PathBuf>>) {
        let bg = ui.visuals().extreme_bg_color;
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::Frame::none().fill(bg).stroke(stroke).rounding(Rounding::same(6.0)).inner_margin(egui::Margin::symmetric(6.0, 1.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(24.0);
            if self.addr.is_some() {
                let mut text = self.addr.take().unwrap();
                let r = ui.add(egui::TextEdit::singleline(&mut text).frame(false).desired_width(f32::INFINITY).vertical_align(Align::Center));
                if self.addr_focus {
                    r.request_focus();
                    // select all on first focus
                    if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()))));
                        st.store(ui.ctx(), r.id);
                    }
                    self.addr_focus = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    match parse_location(&text) {
                        Ok(Some(p)) if p.is_file() => self.open_file_path(p),
                        Ok(l) => *go = Some(l),
                        Err(m) => self.error = Some(m),
                    }
                } else if r.lost_focus() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    // cancelled
                } else {
                    self.addr = Some(text);
                }
                return;
            }
            let crumbs = self.crumbs();
            let avail = ui.available_width() - 30.0;
            // Drop leading crumbs that do not fit, like Explorer's "..." overflow.
            let mut start = 0;
            let width_of = |c: &[(String, Option<PathBuf>)]| c.iter().map(|(l, _)| l.chars().count() as f32 * 7.5 + 26.0).sum::<f32>();
            while start + 1 < crumbs.len() && width_of(&crumbs[start..]) > avail {
                start += 1;
            }
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if start > 0 {
                    ui.label("…");
                    ui.label(RichText::new("›").weak());
                }
                for (i, (label, loc)) in crumbs.iter().enumerate().skip(start) {
                    if ui.add(egui::Button::new(label).frame(false)).clicked() {
                        *go = Some(loc.clone());
                    }
                    if i + 1 < crumbs.len() {
                        ui.label(RichText::new("›").weak());
                    }
                }
                let rest = ui.allocate_response(Vec2::new(ui.available_width().max(10.0), 20.0), Sense::click());
                if rest.clicked() {
                    self.addr = Some(match &self.cur {
                        Some(p) => p.display().to_string(),
                        None => "This PC".into(),
                    });
                    self.addr_focus = true;
                }
            });
        });
    }

    // ---------------- drawing: nav pane ----------------

    fn nav_pane(&mut self, ctx: &egui::Context) {
        let mut go: Option<Option<PathBuf>> = None;
        egui::SidePanel::left("nav").resizable(true).default_width(240.0).width_range(160.0..=480.0).show(ctx, |ui| {
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(4.0);
                // Pinned folders only. The known folders already live under This PC, so no Quick access
                // block is shown until something is pinned (right-click a folder > Pin).
                let pinned: Vec<(String, PathBuf)> = self
                    .db
                    .pinned
                    .iter()
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                    .map(|p| (p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()), p))
                    .collect();
                if !pinned.is_empty() {
                    if self.section_header(ui, "<qa>", "📌", "Pinned") {
                        for (n, p) in pinned {
                            let sel = self.cur.as_ref() == Some(&p);
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                ui.label(RichText::new("📁").color(FOLDER));
                                if ui.selectable_label(sel, n).clicked() {
                                    go = Some(Some(p.clone()));
                                }
                            });
                        }
                    }
                    ui.add_space(6.0);
                }
                // This PC
                let pc_sel = self.cur.is_none();
                let open = self.tree_open.contains(Path::new("<pc>"));
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(if open { "▾" } else { "▸" }).frame(false).small()).clicked() {
                        toggle(&mut self.tree_open, PathBuf::from("<pc>"));
                    }
                    ui.label("🖥");
                    if ui.selectable_label(pc_sel, "This PC").clicked() {
                        go = Some(None);
                    }
                });
                if open {
                    let folders = self.folders.clone();
                    for (n, p) in folders.into_iter().filter(|(n, _)| n != "User") {
                        self.tree_node(ui, &p, &n, 1, &mut go);
                    }
                    let drives = self.drives.clone();
                    for d in drives {
                        let title = drive_title(&d);
                        self.tree_node(ui, &d.root, &title, 1, &mut go);
                    }
                }
                // SSH servers: a sibling of This PC, from ~/.ssh/config
                if !self.ssh_hosts.is_empty() {
                    ui.add_space(6.0);
                    if self.section_header(ui, "<ssh>", "🔒", "SSH servers") {
                        let cur_host = self.cur.as_deref().filter(|c| is_remote(c)).map(|c| remote_split(c).0);
                        for srv in group_servers(&self.ssh_hosts) {
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                ui.label("💻");
                                ui.label(RichText::new(&srv.name).strong()).on_hover_text(&srv.hostname);
                            });
                            for h in srv.logins {
                                let sel = cur_host.as_deref() == Some(h.alias.as_str());
                                ui.horizontal(|ui| {
                                    ui.add_space(44.0);
                                    ui.label("👤");
                                    let who = if h.user.is_empty() { h.alias.clone() } else { h.user.clone() };
                                    let tip = format!("{}@{}   (ssh name: {})", if h.user.is_empty() { "?" } else { &h.user }, h.hostname, h.alias);
                                    if ui.selectable_label(sel, who).on_hover_text(tip).clicked() {
                                        go = Some(Some(remote_root(&h.alias)));
                                    }
                                });
                            }
                        }
                    }
                }
            });
        });
        if let Some(l) = go {
            self.navigate(l, true);
        }
    }

    fn section_header(&mut self, ui: &mut egui::Ui, key: &str, icon: &str, title: &str) -> bool {
        let open = self.tree_open.contains(Path::new(key));
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(if open { "▾" } else { "▸" }).frame(false).small()).clicked() {
                toggle(&mut self.tree_open, PathBuf::from(key));
            }
            ui.label(icon);
            ui.label(RichText::new(title).strong());
        });
        open
    }

    fn tree_node(&mut self, ui: &mut egui::Ui, path: &Path, label: &str, depth: usize, go: &mut Option<Option<PathBuf>>) {
        let open = self.tree_open.contains(path);
        let is_drive = path.parent().is_none() || path.parent().map(|p| p.as_os_str().is_empty()).unwrap_or(false);
        if open && !self.tree_cache.contains_key(path) {
            self.request_subdirs(path);
        }
        let has_children = self.tree_cache.get(path).map(|c| !c.is_empty()).unwrap_or(true);
        let sel = self.cur.as_deref() == Some(path);
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 14.0);
            if has_children {
                if ui.add(egui::Button::new(if open { "▾" } else { "▸" }).frame(false).small()).clicked() {
                    toggle(&mut self.tree_open, path.to_path_buf());
                }
            } else {
                ui.add_space(18.0);
            }
            if is_drive {
                ui.label("💽");
            } else {
                ui.label(RichText::new("📁").color(FOLDER));
            }
            if ui.selectable_label(sel, label).clicked() {
                *go = Some(Some(path.to_path_buf()));
            }
        });
        if open {
            if let Some(children) = self.tree_cache.get(path).cloned() {
                for c in children {
                    let n = c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.tree_node(ui, &c, &n, depth + 1, go);
                }
            }
        }
    }

    // ---------------- drawing: status bar ----------------

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let mut txt = match &self.cur {
                    None => format!("{} folders, {} drives", self.folders.iter().filter(|(n, _)| n != "User").count(), self.drives.len()),
                    Some(_) => {
                        let mut t = if self.loading { format!("Loading... {} items so far", self.entries.len().max(self.staging.len())) } else { format!("{} items", self.entries.len()) };
                        if self.in_search {
                            t = format!("{} match(es){}", self.entries.len(), if self.search_done { "" } else { " (searching...)" });
                        }
                        if !self.sel.is_empty() {
                            let bytes: u64 = self.entries.iter().filter(|e| self.sel.contains(&e.path) && !e.is_dir).map(|e| e.size).sum();
                            t += &format!("   |   {} selected", self.sel.len());
                            if bytes > 0 {
                                t += &format!("  {}", fmt_size(bytes));
                            }
                        }
                        t
                    }
                };
                if let Some((items, cut)) = &self.clip {
                    txt += &format!("   |   {} on clipboard ({})", items.len(), if *cut { "cut" } else { "copy" });
                }
                ui.label(txt);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(b) = &self.busy {
                        ui.spinner();
                        ui.label(format!("{b}..."));
                    } else if self.loading {
                        ui.spinner();
                        ui.label("Loading...");
                    } else if self.status_at.elapsed() < Duration::from_secs(6) && !self.status.is_empty() {
                        ui.label(RichText::new(&self.status).weak());
                    }
                });
            });
        });
    }

    // ---------------- drawing: central ----------------

    fn central(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::none().fill(ctx.style().visuals.extreme_bg_color).inner_margin(egui::Margin::same(6.0))).show(ctx, |ui| {
            let rect = ui.available_rect_before_wrap();
            // Animation: the page fades in and settles down a few pixels each time the location changes.
            let age = self.page_at.elapsed().as_secs_f32();
            let t = ease_out((age / 0.22).min(1.0));
            if t < 1.0 {
                ui.set_opacity(t);
                ui.ctx().request_repaint();
            }
            // Indeterminate loading bar along the top edge while a folder is being read.
            if self.loading {
                let w = rect.width() * 0.25;
                let x = ((ui.input(|i| i.time) as f32 * 0.9) % 1.0) * (rect.width() + w) - w;
                let bar = Rect::from_min_max(egui::pos2((rect.left() + x).max(rect.left()), rect.top() - 6.0), egui::pos2((rect.left() + x + w).min(rect.right()), rect.top() - 4.0));
                if bar.width() > 0.0 {
                    ui.painter().rect_filled(bar, Rounding::same(1.0), Color32::from_rgb(38, 160, 218));
                }
                ui.ctx().request_repaint();
            }
            let bg = ui.interact(rect, ui.id().with("bg"), Sense::click());
            let mut evs: Vec<Ev> = vec![];
            if bg.clicked() {
                self.sel.clear();
                self.pc_sel = None;
            }
            let can_edit = self.cur.is_some() && !self.in_search && !self.cur.as_deref().map(is_zip).unwrap_or(false);
            bg.context_menu(|ui| {
                if self.cur.is_some() {
                    if ui.add_enabled(can_edit, egui::Button::new("📁  New folder")).clicked() { evs.push(Ev::Act(Act::NewFolder)); ui.close_menu(); }
                    if ui.add_enabled(can_edit, egui::Button::new("📄  New text document")).clicked() { evs.push(Ev::Act(Act::NewText)); ui.close_menu(); }
                    if ui.add_enabled(self.can_paste(), egui::Button::new("📋  Paste")).clicked() { evs.push(Ev::Act(Act::Paste)); ui.close_menu(); }
                    ui.separator();
                    if ui.button("⌨  Open terminal here").clicked() { evs.push(Ev::Act(Act::Terminal)); ui.close_menu(); }
                    if ui.button("ⓘ  Properties").clicked() { evs.push(Ev::Act(Act::Properties)); ui.close_menu(); }
                }
                if ui.button("⟳  Refresh").clicked() { evs.push(Ev::Act(Act::Refresh)); ui.close_menu(); }
            });
            ui.add_space((1.0 - t) * 10.0);
            match self.cur.clone() {
                None => self.this_pc(ui),
                Some(_) => match self.db.view {
                    ViewMode::Details => self.details_view(ui, &mut evs),
                    ViewMode::List => self.grid_view(ui, &mut evs, false),
                    ViewMode::Tiles => self.grid_view(ui, &mut evs, true),
                },
            }
            for ev in evs {
                match ev {
                    Ev::Click { idx, ctrl, shift } => self.click_item(idx, ctrl, shift),
                    Ev::Double(i) => self.open_entry(i),
                    Ev::Secondary(i) => {
                        if let Some(e) = self.entries.get(i) {
                            if !self.sel.contains(&e.path) {
                                self.click_item(i, false, false);
                            }
                        }
                    }
                    Ev::Act(a) => self.do_act(a, ctx),
                }
            }
        });
    }

    fn item_menu(&self, ui: &mut egui::Ui, evs: &mut Vec<Ev>) {
        let n = self.sel.len();
        let one_dir = n == 1 && self.entries.iter().any(|e| self.sel.contains(&e.path) && e.is_dir);
        let pinned = n == 1 && self.selected_paths().first().map(|p| self.db.pinned.contains(&p.to_string_lossy().into_owned())).unwrap_or(false);
        let one_zip = n == 1 && self.selected_paths().first().map(|p| is_zip_file(p)).unwrap_or(false);
        let in_zip = self.cur.as_deref().map(is_zip).unwrap_or(false);
        let blocked: Vec<Act> = [Act::Cut, Act::Rename, Act::Delete, Act::DeletePermanent, Act::Pin, Act::Unpin, Act::ShowInExplorer, Act::Properties, Act::Compress, Act::Terminal].into_iter().filter(|a| self.blocked(a).is_some()).collect();
        let push = |ui: &mut egui::Ui, evs: &mut Vec<Ev>, label: &str, a: Act| {
            if ui.add_enabled(!blocked.contains(&a), egui::Button::new(label)).clicked() {
                evs.push(Ev::Act(a));
                ui.close_menu();
            }
        };
        push(ui, evs, "Open", Act::Open);
        if !one_dir {
            push(ui, evs, "Open with default app", Act::OpenDefault);
        }
        if one_dir {
            push(ui, evs, "Open in new window", Act::OpenNewWindow);
            if pinned { push(ui, evs, "Unpin from sidebar", Act::Unpin); } else { push(ui, evs, "Pin to sidebar", Act::Pin); }
        }
        ui.separator();
        push(ui, evs, "✂  Cut", Act::Cut);
        push(ui, evs, "⎘  Copy", Act::Copy);
        if one_dir && self.clip.is_some() {
            // Paste into the right-clicked folder is done by opening it; keep menu honest.
        }
        push(ui, evs, "Copy as path", Act::CopyPath);
        ui.separator();
        if n == 1 { push(ui, evs, "✏  Rename", Act::Rename); }
        push(ui, evs, "🗑  Delete", Act::Delete);
        push(ui, evs, "Delete permanently…", Act::DeletePermanent);
        ui.separator();
        if one_zip || in_zip { push(ui, evs, "📦  Extract all", Act::ExtractAll); }
        if !in_zip { push(ui, evs, "🗜  Compress to ZIP file", Act::Compress); }
        ui.separator();
        if n == 1 { push(ui, evs, "Show in Windows Explorer", Act::ShowInExplorer); }
        push(ui, evs, "ⓘ  Properties", Act::Properties);
    }

    fn this_pc(&mut self, ui: &mut egui::Ui) {
        let mut nav: Option<PathBuf> = None;
        let dark = self.db.dark;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            let folders: Vec<(String, PathBuf)> = self.folders.iter().filter(|(n, _)| n != "User").cloned().collect();
            ui.label(RichText::new(format!("Folders ({})", folders.len())).strong().size(15.0));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (name, path) in &folders {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(250.0, 54.0), Sense::click());
                    let sel = self.pc_sel.as_deref() == Some(name.as_str());
                    paint_card(ui, rect, &resp, sel, dark);
                    let p = ui.painter_at(rect);
                    let glyph = match name.as_str() { "Desktop" => "🖥", "Downloads" => "⬇", "Documents" => "📄", "Pictures" => "🖼", "Music" => "🎵", "Videos" => "🎬", _ => "📁" };
                    p.text(rect.left_center() + Vec2::new(30.0, 0.0), Align2::CENTER_CENTER, glyph, FontId::proportional(26.0), FOLDER);
                    p.text(rect.left_center() + Vec2::new(58.0, -8.0), Align2::LEFT_CENTER, name, FontId::proportional(15.0), ui.visuals().text_color());
                    p.text(rect.left_center() + Vec2::new(58.0, 10.0), Align2::LEFT_CENTER, path.display().to_string(), FontId::proportional(11.0), ui.visuals().weak_text_color());
                    if resp.clicked() { self.pc_sel = Some(name.clone()); }
                    if resp.double_clicked() { nav = Some(path.clone()); }
                    resp.context_menu(|ui| {
                        if ui.button("Open").clicked() { nav = Some(path.clone()); ui.close_menu(); }
                        if ui.button("Open in new window").clicked() {
                            if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).arg(path).spawn(); }
                            ui.close_menu();
                        }
                    });
                }
            });
            ui.add_space(16.0);
            ui.label(RichText::new(format!("Devices and drives ({})", self.drives.len())).strong().size(15.0));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (di, d) in self.drives.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(330.0, 84.0), Sense::click());
                    let key = format!("drive:{}", d.letter);
                    let sel = self.pc_sel.as_deref() == Some(key.as_str());
                    paint_card(ui, rect, &resp, sel, dark);
                    let p = ui.painter_at(rect);
                    let glyph = match d.kind { DRIVE_REMOVABLE => "🔌", DRIVE_REMOTE => "🌐", DRIVE_CDROM => "💿", _ => "💽" };
                    p.text(rect.left_top() + Vec2::new(30.0, 30.0), Align2::CENTER_CENTER, glyph, FontId::proportional(30.0), Color32::from_gray(if dark { 190 } else { 90 }));
                    p.text(rect.left_top() + Vec2::new(58.0, 16.0), Align2::LEFT_CENTER, drive_title(d), FontId::proportional(15.0), ui.visuals().text_color());
                    // usage bar
                    let bar = Rect::from_min_size(rect.left_top() + Vec2::new(58.0, 32.0), Vec2::new(rect.width() - 74.0, 14.0));
                    p.rect_filled(bar, Rounding::same(3.0), if dark { Color32::from_gray(70) } else { Color32::from_gray(214) });
                    if d.total > 0 {
                        let used = (d.total - d.free.min(d.total)) as f32 / d.total as f32;
                        // the bar grows from empty to its value, one drive after the other
                        let grow = ease_out(((self.page_at.elapsed().as_secs_f32() - 0.12 - di as f32 * 0.07) / 0.7).clamp(0.0, 1.0));
                        if grow < 1.0 {
                            ui.ctx().request_repaint();
                        }
                        let fill = Rect::from_min_size(bar.min, Vec2::new(bar.width() * used * grow, bar.height()));
                        p.rect_filled(fill, Rounding::same(3.0), if used > 0.9 { Color32::from_rgb(196, 43, 28) } else { Color32::from_rgb(38, 160, 218) });
                        p.text(rect.left_top() + Vec2::new(58.0, 62.0), Align2::LEFT_CENTER, format!("{} free of {}", fmt_size(d.free), fmt_size(d.total)), FontId::proportional(12.0), ui.visuals().weak_text_color());
                    } else {
                        p.text(rect.left_top() + Vec2::new(58.0, 62.0), Align2::LEFT_CENTER, "Not ready", FontId::proportional(12.0), ui.visuals().weak_text_color());
                    }
                    if resp.clicked() { self.pc_sel = Some(key); }
                    if resp.double_clicked() && d.total > 0 { nav = Some(d.root.clone()); }
                    resp.context_menu(|ui| {
                        if ui.button("Open").clicked() { nav = Some(d.root.clone()); ui.close_menu(); }
                        if ui.button("Open in new window").clicked() {
                            if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).arg(&d.root).spawn(); }
                            ui.close_menu();
                        }
                    });
                }
            });
            if !self.ssh_hosts.is_empty() {
                let servers = group_servers(&self.ssh_hosts);
                ui.add_space(16.0);
                ui.label(RichText::new(format!("SSH servers ({})", servers.len())).strong().size(15.0));
                for srv in &servers {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label("💻");
                        ui.label(RichText::new(&srv.name).strong());
                        ui.label(RichText::new(format!("{}  ·  {} user{}", srv.hostname, srv.logins.len(), if srv.logins.len() == 1 { "" } else { "s" })).weak());
                    });
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        for h in &srv.logins {
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(330.0, 58.0), Sense::click());
                            let key = format!("ssh:{}", h.alias);
                            let sel = self.pc_sel.as_deref() == Some(key.as_str());
                            paint_card(ui, rect, &resp, sel, dark);
                            let p = ui.painter_at(rect);
                            p.text(rect.left_center() + Vec2::new(30.0, 0.0), Align2::CENTER_CENTER, "👤", FontId::proportional(26.0), Color32::from_gray(if dark { 190 } else { 90 }));
                            let who = if h.user.is_empty() { h.alias.clone() } else { h.user.clone() };
                            p.text(rect.left_center() + Vec2::new(58.0, -10.0), Align2::LEFT_CENTER, who, FontId::proportional(15.0), ui.visuals().text_color());
                            let mut detail = format!("ssh name: {}", h.alias);
                            if !h.port.is_empty() && h.port != "22" {
                                detail += &format!("   port {}", h.port);
                            }
                            p.text(rect.left_center() + Vec2::new(58.0, 10.0), Align2::LEFT_CENTER, detail, FontId::proportional(12.0), ui.visuals().weak_text_color());
                            if resp.clicked() { self.pc_sel = Some(key); }
                            if resp.double_clicked() { nav = Some(remote_root(&h.alias)); }
                            resp.context_menu(|ui| {
                                if ui.button("Open").clicked() { nav = Some(remote_root(&h.alias)); ui.close_menu(); }
                                if ui.button("Open in new window").clicked() {
                                    if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).arg(remote_root(&h.alias)).spawn(); }
                                    ui.close_menu();
                                }
                                if ui.button("Open SSH terminal").clicked() { open_terminal(&remote_root(&h.alias)); ui.close_menu(); }
                            });
                        }
                    });
                }
            }
        });
        if let Some(p) = nav {
            self.navigate(Some(p), true);
        }
    }

    fn details_view(&mut self, ui: &mut egui::Ui, evs: &mut Vec<Ev>) {
        let row_h = 24.0;
        let n = self.entries.len();
        let mut rename = self.rename.take();
        let mut rename_focus = self.rename_focus;
        let mut commit = false;
        let mut cancel = false;
        let scroll_to = self.scroll_to.take();
        let in_search = self.in_search;
        let (sort_key, sort_asc) = (self.db.sort_key, self.db.sort_asc);
        let mut new_sort: Option<SortKey> = None;
        let mods = ui.input(|i| i.modifiers);
        let any_cloud = self.entries.iter().any(|e| e.cloud);

        let mut table = TableBuilder::new(ui)
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(380.0).at_least(140.0).clip(true))
            .column(Column::initial(140.0).at_least(80.0))
            .column(Column::initial(190.0).at_least(80.0).clip(true))
            .column(Column::initial(90.0).at_least(60.0));
        if in_search {
            table = table.column(Column::remainder().at_least(150.0).clip(true));
        } else {
            table = table.column(Column::remainder().at_least(1.0));
        }
        if let Some(i) = scroll_to {
            table = table.scroll_to_row(i, Some(Align::Center));
        }
        table
            .header(26.0, |mut header| {
                let cols = [(SortKey::Name, "Name"), (SortKey::Modified, "Date modified"), (SortKey::Type, "Type"), (SortKey::Size, "Size")];
                for (k, label) in cols {
                    header.col(|ui| {
                        let arrow = if sort_key == k { if sort_asc { "  ▲" } else { "  ▼" } } else { "" };
                        if ui.add(egui::Label::new(RichText::new(format!("{label}{arrow}")).strong()).sense(Sense::click())).clicked() {
                            new_sort = Some(k);
                        }
                    });
                }
                header.col(|ui| {
                    if in_search {
                        ui.label(RichText::new("Location").strong());
                    }
                });
            })
            .body(|body| {
                body.rows(row_h, n, |mut row| {
                    let i = row.index();
                    let e = self.entries[i].clone();
                    let selected = self.sel.contains(&e.path);
                    row.set_selected(selected);
                    row.col(|ui| {
                        ui.add_space(4.0);
                        ui.label(RichText::new(icon_for(&e)).color(icon_color(&e)));
                        if any_cloud {
                            // fixed-width slot so names stay aligned; the cloud shows for online-only files
                            let (slot, r) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                            if e.cloud {
                                ui.painter().text(slot.center(), Align2::CENTER_CENTER, "☁", FontId::proportional(14.0), ACCENT);
                                r.on_hover_text("Online-only: it downloads when you open it");
                            }
                        }
                        let renaming = rename.as_ref().map(|(p, _)| p == &e.path).unwrap_or(false);
                        if renaming {
                            let (_, text) = rename.as_mut().unwrap();
                            let r = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width() - 6.0));
                            if rename_focus {
                                r.request_focus();
                                // select the base name only, like Explorer
                                let stem_len = if e.is_dir { text.chars().count() } else { text.rfind('.').filter(|&d| d > 0).map(|d| text[..d].chars().count()).unwrap_or(text.chars().count()) };
                                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem_len))));
                                    st.store(ui.ctx(), r.id);
                                }
                                rename_focus = false;
                            }
                            if r.lost_focus() {
                                if ui.input(|i| i.key_pressed(Key::Escape)) { cancel = true; } else { commit = true; }
                            }
                        } else {
                            let mut t = RichText::new(&e.name);
                            if e.hidden { t = t.weak(); }
                            ui.add(egui::Label::new(t).truncate());
                        }
                    });
                    row.col(|ui| { ui.label(fmt_date(e.modified)); });
                    row.col(|ui| { ui.add(egui::Label::new(type_name(&e)).truncate()); });
                    row.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !e.is_dir {
                                ui.add_space(6.0);
                                ui.label(fmt_size(e.size));
                            }
                        });
                    });
                    row.col(|ui| {
                        if in_search {
                            let loc = e.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                            if e.hit.is_empty() {
                                ui.add(egui::Label::new(RichText::new(loc).weak()).truncate());
                            } else {
                                let l = ui.add(egui::Label::new(format!("{}   ({})", e.hit, loc)).truncate());
                                l.on_hover_text(&e.hit);
                            }
                        }
                    });
                    let r = row.response();
                    if r.clicked() { evs.push(Ev::Click { idx: i, ctrl: mods.command, shift: mods.shift }); }
                    if r.double_clicked() { evs.push(Ev::Double(i)); }
                    if r.secondary_clicked() { evs.push(Ev::Secondary(i)); }
                    r.context_menu(|ui| self.item_menu(ui, evs));
                });
            });
        self.rename = rename;
        self.rename_focus = rename_focus;
        if cancel {
            self.rename = None;
        } else if commit {
            self.commit_rename();
        }
        if let Some(k) = new_sort {
            if self.db.sort_key == k { self.db.sort_asc = !self.db.sort_asc; } else { self.db.sort_key = k; self.db.sort_asc = true; }
            self.resort();
        }
        if n == 0 {
            let msg = if self.in_search { if self.search_done { "No items match your search." } else { "Searching..." } } else if self.loading { "Loading..." } else { "This folder is empty." };
            ui_empty(ui, msg);
        }
    }

    fn grid_view(&mut self, ui: &mut egui::Ui, evs: &mut Vec<Ev>, tiles: bool) {
        let (cw, ch) = if tiles { (290.0, 54.0) } else { (250.0, 26.0) };
        let mods = ui.input(|i| i.modifiers);
        let scroll_to = self.scroll_to.take();
        let n = self.entries.len();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                for i in 0..n {
                    let e = self.entries[i].clone();
                    let selected = self.sel.contains(&e.path);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(cw, ch), Sense::click());
                    if scroll_to == Some(i) { ui.scroll_to_rect(rect, Some(Align::Center)); }
                    if selected {
                        ui.painter().rect_filled(rect, Rounding::same(4.0), ui.visuals().selection.bg_fill);
                        ui.painter().rect_stroke(rect, Rounding::same(4.0), ui.visuals().selection.stroke);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, Rounding::same(4.0), ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let p = ui.painter_at(rect);
                    let tc = if e.hidden { ui.visuals().weak_text_color() } else { ui.visuals().text_color() };
                    if tiles {
                        p.text(rect.left_center() + Vec2::new(26.0, 0.0), Align2::CENTER_CENTER, icon_for(&e), FontId::proportional(28.0), icon_color(&e));
                        p.text(rect.left_center() + Vec2::new(52.0, -9.0), Align2::LEFT_CENTER, &e.name, FontId::proportional(14.0), tc);
                        let sub = if e.is_dir { type_name(&e) } else { format!("{}  ·  {}", type_name(&e), fmt_size(e.size)) };
                        p.text(rect.left_center() + Vec2::new(52.0, 10.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), ui.visuals().weak_text_color());
                    } else {
                        p.text(rect.left_center() + Vec2::new(14.0, 0.0), Align2::CENTER_CENTER, icon_for(&e), FontId::proportional(16.0), icon_color(&e));
                        p.text(rect.left_center() + Vec2::new(30.0, 0.0), Align2::LEFT_CENTER, &e.name, FontId::proportional(14.0), tc);
                    }
                    if e.cloud {
                        p.text(rect.right_center() - Vec2::new(14.0, 0.0), Align2::CENTER_CENTER, "☁", FontId::proportional(14.0), ACCENT);
                    }
                    if resp.clicked() { evs.push(Ev::Click { idx: i, ctrl: mods.command, shift: mods.shift }); }
                    if resp.double_clicked() { evs.push(Ev::Double(i)); }
                    if resp.secondary_clicked() { evs.push(Ev::Secondary(i)); }
                    resp.context_menu(|ui| self.item_menu(ui, evs));
                }
            });
        });
        if n == 0 {
            ui_empty(ui, if self.in_search { "No items match your search." } else if self.loading { "Loading..." } else { "This folder is empty." });
        }
    }

    // ---------------- dialogs ----------------

    fn viewer_window(&mut self, ctx: &egui::Context) {
        let p = match self.viewer.clone() {
            Some(p) => p,
            None => return,
        };
        let screen = ctx.screen_rect().size();
        let mut open = true;
        let mut open_default = false;
        let mut copy_path = false;
        // the other files of this folder, in the order of the list: what < and > step through
        let files: Vec<PathBuf> = self.entries.iter().filter(|e| !e.is_dir && !should_launch(&e.path)).map(|e| e.path.clone()).collect();
        let pos = files.iter().position(|f| *f == p.path);
        let mut step: Option<isize> = None;
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            self.viewer_full = !self.viewer_full;
        }
        if !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) { step = Some(-1); }
            if ctx.input(|i| i.key_pressed(Key::ArrowRight)) { step = Some(1); }
        }
        let vsize = if self.viewer_full {
            Vec2::new((screen.x - 24.0).max(300.0), (screen.y - 66.0).max(200.0))
        } else {
            Vec2::new((screen.x * 0.72).max(520.0), (screen.y * 0.78).max(360.0))
        };
        egui::Window::new(RichText::new(format!("{}  ", p.name)).strong())
            .id(egui::Id::new("viewer"))
            .open(&mut open)
            .collapsible(false)
            // One size for every file (it never follows the content); the Full screen button switches it
            // to the whole window. The extra numbers are the title bar and frame around the content.
            .resizable(false)
            .fixed_size(vsize)
            .max_size(vsize) // wide content (a Markdown table, a long line) must scroll, never stretch the pop-up
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(i) = pos {
                        if ui.add_enabled(i > 0, egui::Button::new(RichText::new(" < ").strong())).on_hover_text("Previous file (Left arrow)").clicked() { step = Some(-1); }
                        if ui.add_enabled(i + 1 < files.len(), egui::Button::new(RichText::new(" > ").strong())).on_hover_text("Next file (Right arrow)").clicked() { step = Some(1); }
                        ui.label(RichText::new(format!("{} / {}", i + 1, files.len())).weak());
                        ui.separator();
                    }
                    let kind = match p.kind {
                        PreviewKind::Text => "Text",
                        PreviewKind::Image => "Image",
                        PreviewKind::Binary => "Binary",
                        PreviewKind::Markdown => "Markdown",
                        PreviewKind::Table => "Table",
                        PreviewKind::Database => "SQLite database",
                        PreviewKind::Web => "Web page",
                    };
                    let mut info = format!("{kind}  ·  {}", fmt_size(p.size));
                    if p.kind == PreviewKind::Database {
                        info += &format!("  ·  {} tables", p.db_tables.len());
                    } else if p.kind == PreviewKind::Table {
                        let cols = p.table.iter().map(|r| r.len()).max().unwrap_or(0);
                        info += &format!("  ·  {} rows × {} columns", p.table.len().saturating_sub(self.table_header as usize), cols);
                    } else if matches!(p.kind, PreviewKind::Text | PreviewKind::Markdown) {
                        info += &format!("  ·  {} lines", p.lines.len());
                    }
                    if let Some(m) = p.modified {
                        info += &format!("  ·  {}", fmt_date(Some(m)));
                    }
                    ui.label(RichText::new(info).weak());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(if self.viewer_full { "Exit full screen" } else { "Full screen" }).on_hover_text("Fill the whole window (F11)").clicked() { self.viewer_full = !self.viewer_full; }
                        if ui.button("Open with default app").clicked() { open_default = true; }
                        if ui.button("Copy path").clicked() { copy_path = true; }
                        if p.kind == PreviewKind::Image {
                            if ui.button("100%").on_hover_text("Actual size").clicked() { self.img_zoom = f32::NAN; } // resolved below, needs the image size
                            if ui.button("Fit").on_hover_text("Fit to window (or double-click the image)").clicked() { self.img_zoom = 1.0; self.img_pan = Vec2::ZERO; }
                            if ui.button(" + ").clicked() { self.img_zoom = (self.img_zoom * 1.25).min(if p.name.to_lowercase().ends_with(".svg") { 8.0 } else { 64.0 }); }
                            if ui.button(" − ").clicked() { self.img_zoom = (self.img_zoom / 1.25).max(0.1); }
                            ui.label(RichText::new(format!("{:.0}%", self.img_scale * 100.0)).weak());
                        }
                        if p.kind == PreviewKind::Table {
                            let label = if self.md_source { "Show table" } else { "Show source" };
                            if ui.button(label).clicked() { self.md_source = !self.md_source; }
                            ui.checkbox(&mut self.table_header, "First row is header");
                        }
                        if p.kind == PreviewKind::Markdown {
                            let label = if self.md_source { "Show formatted" } else { "Show source" };
                            if ui.button(label).clicked() { self.md_source = !self.md_source; }
                        }
                    });
                });
                if !p.note.is_empty() {
                    ui.label(RichText::new(&p.note).weak().size(12.5));
                }
                ui.separator();
                match p.kind {
                    PreviewKind::Table if !self.md_source => {
                        grid(ui, &p.table, self.table_header, 0);
                    }
                    PreviewKind::Database => {
                        let mut pick: Option<usize> = None;
                        let mut go_page: Option<usize> = None;
                        egui::SidePanel::left("db_tables").resizable(true).default_width(240.0).width_range(150.0..=480.0).show_inside(ui, |ui| {
                            ui.add_space(2.0);
                            ui.label(RichText::new(format!("Tables ({})", p.db_tables.len())).strong());
                            ui.separator();
                            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                                for (i, t) in p.db_tables.iter().enumerate() {
                                    let tag = if t.is_view { "  (view)" } else { "" };
                                    let label = format!("{}{}\n{} rows · {} columns", t.name, tag, fmt_count(t.rows), t.columns);
                                    if ui.selectable_label(i == self.db_sel, label).clicked() && i != self.db_sel {
                                        pick = Some(i);
                                    }
                                }
                            });
                        });
                        egui::CentralPanel::default().frame(egui::Frame::none()).show_inside(ui, |ui| {
                            match p.db_tables.get(self.db_sel) {
                                None => {
                                    ui.label(RichText::new("This database has no tables.").weak());
                                }
                                Some(t) => {
                                    let pages = ((t.rows.max(0) as usize) + DB_PAGE - 1) / DB_PAGE;
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&t.name).strong());
                                        let from = self.db_page * DB_PAGE + 1;
                                        let shown = p.table.len().saturating_sub(1);
                                        if shown > 0 {
                                            ui.label(RichText::new(format!("rows {}–{} of {}", from, from + shown - 1, fmt_count(t.rows))).weak());
                                        } else {
                                            ui.label(RichText::new("no rows").weak());
                                        }
                                        if self.db_loading {
                                            ui.spinner();
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.add_enabled(self.db_page + 1 < pages.max(1), egui::Button::new(" > ")).on_hover_text("Next 500 rows").clicked() { go_page = Some(self.db_page + 1); }
                                            if ui.add_enabled(self.db_page > 0, egui::Button::new(" < ")).on_hover_text("Previous 500 rows").clicked() { go_page = Some(self.db_page - 1); }
                                            if pages > 1 {
                                                ui.label(RichText::new(format!("page {} / {}", self.db_page + 1, pages)).weak());
                                            }
                                        });
                                    });
                                    ui.separator();
                                    grid(ui, &p.table, true, self.db_sel * 1_000_000 + self.db_page);
                                }
                            }
                        });
                        if let Some(i) = pick {
                            self.db_fetch(i, 0);
                        } else if let Some(pg) = go_page {
                            self.db_fetch(self.db_sel, pg);
                        }
                    }
                    PreviewKind::Markdown if !self.md_source => {
                        let text = p.lines.join("\n");
                        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                            ui.set_max_width(ui.available_width().min(900.0));
                            egui_commonmark::CommonMarkViewer::new().show(ui, &mut self.md_cache, &text);
                        });
                    }
                    PreviewKind::Image => {
                        let uri = format!("file://{}", p.local.display());
                        // inside a ScrollArea that never scrolls: it keeps the pop-up at its own size (asking the window
                        // for "all the room" makes it grow to the screen) and leaves dragging free for panning
                        egui::ScrollArea::both().enable_scrolling(false).auto_shrink([false, false]).show(ui, |ui| {
                        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                        let img = egui::Image::new(uri);
                        match img.load_and_calc_size(ui, Vec2::splat(f32::INFINITY)) {
                            Some(nat) if nat.x > 0.0 && nat.y > 0.0 => {
                                // zoom 1.0 = fit the window (never enlarged past actual size); the wheel zooms toward the
                                // pointer, dragging pans, double-click goes back to fit
                                let fit = (rect.width() / nat.x).min(rect.height() / nat.y).min(1.0);
                                if self.img_zoom.is_nan() {
                                    self.img_zoom = 1.0 / fit; // "100%" button: actual size
                                }
                                let old_scale = fit * self.img_zoom;
                                let centre = rect.center() + self.img_pan;
                                let mut zoom_by = 1.0f32;
                                if resp.hovered() {
                                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                                    zoom_by = (scroll * 0.0025).exp() * ui.input(|i| i.zoom_delta());
                                }
                                if resp.double_clicked() {
                                    self.img_zoom = 1.0;
                                    self.img_pan = Vec2::ZERO;
                                } else {
                                    // a vector picture is drawn again at every size, so its zoom stops at a sane size
                                    let max_zoom = if p.name.to_lowercase().ends_with(".svg") { 8.0 } else { 64.0 };
                                    let new_zoom = (self.img_zoom * zoom_by).clamp(0.1, max_zoom);
                                    let k = new_zoom / self.img_zoom;
                                    if (k - 1.0).abs() > f32::EPSILON {
                                        let at = resp.hover_pos().unwrap_or(rect.center());
                                        let new_centre = at - (at - centre) * k;
                                        self.img_pan = new_centre - rect.center();
                                        self.img_zoom = new_zoom;
                                    }
                                    self.img_pan += resp.drag_delta();
                                }
                                if resp.dragged() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                } else if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                                }
                                let scale = fit * self.img_zoom;
                                self.img_scale = scale;
                                let size = nat * scale;
                                // keep the picture from being dragged completely out of view
                                let max_pan = (size * 0.5 + rect.size() * 0.5 - Vec2::splat(40.0)).max(Vec2::ZERO);
                                self.img_pan = self.img_pan.clamp(-max_pan, max_pan);
                                let img_rect = Rect::from_center_size(rect.center() + self.img_pan, size);
                                let filter = if scale >= 3.0 { egui::TextureOptions::NEAREST } else { egui::TextureOptions::LINEAR };
                                let _ = old_scale;
                                ui.scope(|ui| {
                                    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                                    img.texture_options(filter).paint_at(ui, img_rect);
                                });
                            }
                            _ => {
                                ui.put(rect, egui::Image::new(format!("file://{}", p.local.display())).shrink_to_fit());
                                ui.ctx().request_repaint();
                            }
                        }
                        });
                    }
                    _ => {
                        let mono = FontId::monospace(13.0);
                        let row_h = ui.fonts(|f| f.row_height(&mono)) + 2.0;
                        let width = p.lines.len().max(1).to_string().len();
                        let hex = p.kind == PreviewKind::Binary; // Text, and Markdown shown as source, get line numbers
                        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_h, p.lines.len(), |ui, range| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for i in range {
                                let line = &p.lines[i];
                                let txt = if hex { line.clone() } else { format!("{:>w$}  {}", i + 1, line, w = width) };
                                ui.add(egui::Label::new(RichText::new(txt).font(mono.clone())).extend());
                            }
                        });
                    }
                }
            });
        if let (Some(d), Some(i)) = (step, pos) {
            let j = i as isize + d;
            if j >= 0 && (j as usize) < files.len() {
                let target = files[j as usize].clone();
                self.sel.clear();
                self.sel.insert(target.clone());
                self.open_viewer(target);
            }
        }
        if copy_path {
            ctx.copy_text(p.path.display().to_string());
            self.say("Path copied".to_string());
        }
        if open_default {
            let target = p.path.clone();
            self.open_async(target);
        }
        if !open {
            self.viewer = None;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.viewer_window(ctx);
        // Rename popup for non-details views
        if self.db.view != ViewMode::Details && self.rename.is_some() {
            let mut commit = false;
            let mut cancel = false;
            let mut focus = self.rename_focus;
            egui::Window::new("Rename").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                if let Some((_, text)) = self.rename.as_mut() {
                    let r = ui.add(egui::TextEdit::singleline(text).desired_width(320.0));
                    if focus { r.request_focus(); focus = false; }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { commit = true; }
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() { commit = true; }
                        if ui.button("Cancel").clicked() { cancel = true; }
                    });
                }
            });
            self.rename_focus = focus;
            if cancel || ctx.input(|i| i.key_pressed(Key::Escape)) { self.rename = None; } else if commit { self.commit_rename(); }
        }
        // Permanent delete confirmation
        if let Some(items) = self.confirm_delete.clone() {
            let mut close = false;
            let mut yes = false;
            let on_server = items.first().map(|p| is_remote(p)).unwrap_or(false);
            let server = items.first().map(|p| remote_split(p).0).unwrap_or_default();
            egui::Window::new(if on_server { "Delete from server" } else { "Delete permanently" }).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                let one = items.first().map(|p| if is_remote(p) { remote_name(p) } else { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }).unwrap_or_default();
                let place = if on_server { format!(" from \"{server}\"") } else { String::new() };
                ui.label(if items.len() == 1 {
                    format!("Permanently delete \"{one}\"{place}?")
                } else {
                    format!("Permanently delete these {} items{place}?", items.len())
                });
                ui.label(RichText::new(if on_server { "A server has no Recycle Bin. Folders are deleted with everything inside. This cannot be undone." } else { "This skips the Recycle Bin and cannot be undone." }).color(Color32::from_rgb(196, 43, 28)));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Delete").color(Color32::from_rgb(196, 43, 28))).clicked() { yes = true; }
                    if ui.button("Cancel").clicked() { close = true; }
                });
            });
            if yes {
                self.confirm_delete = None;
                let it = items.clone();
                if on_server {
                    self.tree_cache.clear();
                    self.spawn_op("Delete", ctx, move || remote_delete(&it).map(|_| vec![]));
                } else {
                    self.spawn_op("Delete", ctx, move || delete_permanent(&it).map(|_| vec![]));
                }
            } else if close || ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.confirm_delete = None;
            }
        }
        // Error
        if let Some(m) = self.error.clone() {
            let mut open = true;
            egui::Window::new("m-files").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO).open(&mut open).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(&m);
                ui.add_space(6.0);
                if ui.button("OK").clicked() { self.error = None; }
            });
            if !open || ctx.input(|i| i.key_pressed(Key::Escape)) { self.error = None; }
        }
        // Properties
        if self.props.is_some() {
            let mut open = true;
            let p = self.props.as_ref().unwrap();
            let title = if p.paths.len() == 1 { format!("{} Properties", p.paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.paths[0].display().to_string())) } else { "Properties".into() };
            let finished = p.cancel.load(Ordering::Relaxed);
            egui::Window::new(title).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
                egui::Grid::new("props").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    if p.paths.len() == 1 {
                        let path = &p.paths[0];
                        let md = std::fs::metadata(path).ok();
                        let e = md.as_ref().map(|m| entry_from(path, m));
                        ui.label("Type:");
                        ui.label(e.as_ref().map(type_name).unwrap_or_default());
                        ui.end_row();
                        ui.label("Availability:");
                        ui.label(if e.as_ref().map(|x| x.cloud).unwrap_or(false) { "Online-only (downloads when opened)" } else { "Available on this device" });
                        ui.end_row();
                        ui.label("Location:");
                        ui.label(path.parent().map(|x| x.display().to_string()).unwrap_or_else(|| path.display().to_string()));
                        ui.end_row();
                        if let Some(d) = self.drives.iter().find(|d| d.root == *path) {
                            ui.label("Capacity:");
                            ui.label(fmt_size(d.total));
                            ui.end_row();
                            ui.label("Free space:");
                            ui.label(fmt_size(d.free));
                            ui.end_row();
                        }
                    } else {
                        ui.label("Items:");
                        ui.label(format!("{} selected", p.paths.len()));
                        ui.end_row();
                    }
                    ui.label("Size:");
                    let b = p.bytes.load(Ordering::Relaxed);
                    ui.label(format!("{} ({} bytes){}", fmt_size(b), b, if finished { "" } else { "  …counting" }));
                    ui.end_row();
                    ui.label("Contains:");
                    ui.label(format!("{} files, {} folders", p.files.load(Ordering::Relaxed), p.folders.load(Ordering::Relaxed)));
                    ui.end_row();
                    if p.paths.len() == 1 {
                        if let Ok(m) = std::fs::metadata(&p.paths[0]) {
                            ui.label("Created:");
                            ui.label(fmt_date(m.created().ok()));
                            ui.end_row();
                            ui.label("Modified:");
                            ui.label(fmt_date(m.modified().ok()));
                            ui.end_row();
                            ui.label("Attributes:");
                            use std::os::windows::fs::MetadataExt;
                            let a = m.file_attributes();
                            let mut at = vec![];
                            if m.permissions().readonly() { at.push("Read-only"); }
                            if a & 0x2 != 0 { at.push("Hidden"); }
                            if a & 0x4 != 0 { at.push("System"); }
                            ui.label(if at.is_empty() { "None".to_string() } else { at.join(", ") });
                            ui.end_row();
                        }
                    }
                });
            });
            if !finished {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            if !open {
                if let Some(p) = self.props.take() {
                    p.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

// --------------------------------------------------------------------------
// Helpers
// --------------------------------------------------------------------------

/// Actions that stay unavailable on SSH servers (upload = paste, and delete, are allowed there).
fn writes(a: &Act) -> bool {
    matches!(a, Act::Pin | Act::Unpin | Act::ShowInExplorer)
}

fn toggle(set: &mut HashSet<PathBuf>, p: PathBuf) {
    if !set.remove(&p) {
        set.insert(p);
    }
}

fn icon_color(e: &Entry) -> Color32 {
    if e.is_dir {
        return FOLDER;
    }
    match ext_of(&e.name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" => Color32::from_rgb(46, 160, 120),
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" => Color32::from_rgb(190, 90, 180),
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" => Color32::from_rgb(210, 90, 60),
        "zip" | "7z" | "rar" | "gz" | "tar" | "iso" => Color32::from_rgb(170, 130, 60),
        "exe" | "msi" | "bat" | "cmd" | "ps1" => Color32::from_rgb(90, 110, 190),
        "pdf" => Color32::from_rgb(200, 50, 50),
        "doc" | "docx" => Color32::from_rgb(40, 90, 180),
        "xls" | "xlsx" | "csv" => Color32::from_rgb(30, 130, 70),
        _ => Color32::from_gray(130),
    }
}

/// A table of text cells with a row-number column, resizable columns and a fixed header (scrolls both ways).
fn grid(ui: &mut egui::Ui, table: &[Vec<String>], has_header: bool, id: usize) {
    use egui_extras::{Column, TableBuilder};
    let cols = table.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    // starting column width from the longest of the first rows
    let widths: Vec<f32> = (0..cols)
        .map(|c| {
            let longest = table.iter().take(200).filter_map(|r| r.get(c)).map(|v| v.chars().count()).max().unwrap_or(4);
            (longest as f32 * 7.5 + 18.0).clamp(70.0, 320.0)
        })
        .collect();
    let header = has_header && !table.is_empty();
    let skip = header as usize;
    let n = table.len().saturating_sub(skip);
    egui::ScrollArea::horizontal().id_salt(("grid_h", id)).auto_shrink([false, false]).show(ui, |ui| {
        ui.push_id(("grid", id), |ui| {
            let mut tb = TableBuilder::new(ui).striped(true).resizable(true).vscroll(true).max_scroll_height(f32::INFINITY).column(Column::exact(52.0));
            for w in &widths {
                tb = tb.column(Column::initial(*w).at_least(40.0).clip(true));
            }
            let t = tb.header(24.0, |mut h| {
                h.col(|ui| { ui.label(RichText::new("#").weak()); });
                for c in 0..cols {
                    h.col(|ui| {
                        let name = if header { table[0].get(c).cloned().unwrap_or_default() } else { col_letters(c) };
                        ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                    });
                }
            });
            t.body(|body| {
                body.rows(22.0, n, |mut row| {
                    let i = row.index();
                    let r = &table[i + skip];
                    row.col(|ui| { ui.label(RichText::new((i + 1).to_string()).weak()); });
                    for c in 0..cols {
                        row.col(|ui| {
                            let v = r.get(c).map(|s| s.as_str()).unwrap_or("");
                            let one_line = if v.contains(['\r', '\n']) { v.replace(['\r', '\n'], " ") } else { v.to_string() };
                            ui.add(egui::Label::new(&one_line).truncate()).on_hover_text(v);
                        });
                    }
                });
            });
        });
    });
}

/// 0 -> A, 25 -> Z, 26 -> AA: column names for a table without a header row.
fn col_letters(mut c: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn paint_card(ui: &egui::Ui, rect: Rect, resp: &egui::Response, selected: bool, dark: bool) {
    // hover and selection fade in and out instead of switching
    let hov = ui.ctx().animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.14);
    let sel = ui.ctx().animate_bool_with_time(resp.id.with("sel"), selected, 0.14);
    let base = if dark { Color32::from_gray(38) } else { Color32::from_gray(247) };
    let fill = base.lerp_to_gamma(ui.visuals().widgets.hovered.weak_bg_fill, hov).lerp_to_gamma(ui.visuals().selection.bg_fill, sel);
    ui.painter().rect_filled(rect, Rounding::same(6.0), fill);
    if sel > 0.0 {
        let mut st = ui.visuals().selection.stroke;
        st.color = st.color.gamma_multiply(sel);
        ui.painter().rect_stroke(rect, Rounding::same(6.0), st);
    }
}

fn ui_empty(ui: &mut egui::Ui, msg: &str) {
    let r = ui.max_rect();
    ui.painter().text(r.center_top() + Vec2::new(0.0, 80.0), Align2::CENTER_CENTER, msg, FontId::proportional(15.0), ui.visuals().weak_text_color());
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.maxed < 3 {
            self.maxed += 1;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            if self.maxed == 3 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                self.page_at = Instant::now(); // start the fade-in when the window actually appears
            }
            ctx.request_repaint();
        }
        self.poll_msgs();
        self.poll_ops();
        self.poll_search();
        if self.search_rx.is_some() || self.busy.is_some() || self.loading {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        // Live refresh when something else changes the folder (or a drive appears). The checks run on
        // worker threads too: asking a sleeping network drive for its timestamp can take seconds.
        if self.last_poll.elapsed() > Duration::from_millis(1500) {
            self.last_poll = Instant::now();
            match self.cur.clone() {
                Some(p) if !is_virtual(&p) && !self.in_search && self.rename.is_none() && self.busy.is_none() && !self.loading && !self.mtime_inflight => {
                    self.mtime_inflight = true;
                    let (tx, ctx2) = (self.tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let m = dir_mtime(&p);
                        let _ = tx.send(Msg::Mtime(p, m));
                        ctx2.request_repaint();
                    });
                }
                None => self.request_drives(),
                _ => {}
            }
        }
        ctx.request_repaint_after(Duration::from_millis(1500));

        // Files dropped in from another window are copied into the current folder.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            if let (Some(dest), false) = (self.cur.clone(), self.in_search) {
                if is_zip(&dest) {
                    self.say("Archives are read-only: files can't be dropped into them.");
                } else if is_remote(&dest) {
                    self.tree_cache.remove(&dest);
                    self.spawn_op_u("Upload", ctx, move || remote_upload(&dropped, &dest).map(|m| (m.clone(), Some(Undo::RemoteRemove(m)))));
                } else {
                    self.spawn_op("Copy", ctx, move || paste(&dropped, &dest, false));
                }
            }
        }

        self.keys(ctx);
        let title = match &self.cur {
            _ if self.pick.is_some() => self.pick.as_ref().map(|p| format!("{} - m-files", p.title)).unwrap_or_default(),
            None => "This PC - m-files".to_string(),
            Some(p) if is_zip(p) => format!("{} - m-files", zip_name(p)),
            Some(p) => format!("{} - m-files", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        self.window_rect = ctx.input(|i| i.viewport().inner_rect).or(self.window_rect);

        self.top_bars(ctx);
        self.status_bar(ctx);
        self.pick_bar(ctx);
        self.nav_pane(ctx);
        self.central(ctx);
        self.dialogs(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel_search();
        if self.pick.is_some() {
            return; // a file chooser never rewrites the app's saved folder, size or position
        }
        if let Some(r) = self.window_rect {
            self.db.window = Some([r.min.x, r.min.y, r.width(), r.height()]);
        }
        save_db(&self.db);
    }
}
