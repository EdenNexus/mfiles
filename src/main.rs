//! m-files: Windows File Explorer merged with This PC.
//!
//!   m-files.exe              open the desktop app
//!   m-files.exe <folder>     open the desktop app at a folder
//!   m-files.exe --cli ...    terminal version (see cli.rs)
//!   m-files.exe --webview <file> [--title T]   show an HTML or PDF file in a built-in browser window (see web.rs)
//!   m-files.exe --pick ...   file chooser mode, used by the Open dialog replacement (see core.rs)
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod cli;
mod core;
mod web;
use crate::core::parse_pick_args;
#[cfg(test)]
mod test;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "--cli").unwrap_or(false) {
        attach_console();
        std::process::exit(cli::run(&args[1..]));
    }
    if args.first().map(|a| a == "--webview").unwrap_or(false) {
        let title = args.iter().position(|a| a == "--title").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
        match args.get(1) {
            Some(f) => std::process::exit(web::run(f, &title)),
            None => std::process::exit(2),
        }
    }
    if args.first().map(|a| a == "--pick").unwrap_or(false) {
        // file chooser mode: exit code 0 = chosen (paths in the --out file), 1 = cancelled
        match parse_pick_args(&args[1..]) {
            Some(p) => ui::run(p.start.clone(), Some(p)),
            None => {
                eprintln!("usage: m-files --pick --out <file> [--multi] [--title T] [--types \"A|*.a||B|*.*\"] [--type-index N] [folder]");
                std::process::exit(2);
            }
        }
        return;
    }
    // A folder passed by Windows can arrive as  D:"  (a quoted "D:" loses its backslash), so quotes are trimmed
    ui::run(args.first().map(|a| a.trim_matches('"').to_string()), None);
}

/// A release build has no console of its own; borrow the parent's so --cli prints.
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(u32::MAX);
    }
}
