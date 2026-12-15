//! Terminal front end. Imports only from core.rs.
//!
//!   m-files --cli pc                 This PC: folders and drives
//!   m-files --cli ls [path] [-a]     list a folder (-a shows hidden)
//!   m-files --cli find <path> <text> search names under a folder

use crate::core::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

pub fn run(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("pc") => {
            println!("Folders");
            for (n, p) in known_folders() {
                println!("  {:<10} {}", n, p.display());
            }
            println!("Devices and drives");
            for d in list_drives() {
                let used = d.total.saturating_sub(d.free);
                println!("  {:<28} {} free of {}  ({} used)", drive_title(&d), fmt_size(d.free), fmt_size(d.total), fmt_size(used));
            }
            0
        }
        Some("ls") => {
            let hidden = args.iter().any(|a| a == "-a");
            let path = args.iter().skip(1).find(|a| *a != "-a").map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            match list_dir(&path, hidden) {
                Ok(mut v) => {
                    sort_entries(&mut v, SortKey::Name, true);
                    for e in &v {
                        println!("{:<17} {:<26} {:>10}  {}{}", fmt_date(e.modified), type_name(e), if e.is_dir { String::new() } else { fmt_size(e.size) }, e.name, if e.is_dir { "\\" } else { "" });
                    }
                    println!("{} item(s)", v.len());
                    0
                }
                Err(m) => {
                    eprintln!("{m}");
                    1
                }
            }
        }
        Some("find") if args.len() >= 3 => {
            let cancel = AtomicBool::new(false);
            let mut n = 0;
            search(&PathBuf::from(&args[1]), &args[2], false, 500, &cancel, &mut |e| {
                println!("{}", e.path.display());
                n += 1;
            });
            println!("{n} match(es)");
            0
        }
        Some("ssh") => {
            for h in ssh_hosts() {
                println!("  {:<14} {}@{}{}", h.alias, if h.user.is_empty() { "-" } else { &h.user }, h.hostname, if h.port.is_empty() { String::new() } else { format!(":{}", h.port) });
            }
            0
        }
        Some("ssh-ls") if args.len() >= 2 => {
            let host = canonical_host(&args[1]);
            let path = args.get(2).map(|s| s.as_str()).unwrap_or("/");
            let t = std::time::Instant::now();
            match remote_list(&host, path, true) {
                Ok(mut v) => {
                    sort_entries(&mut v, SortKey::Name, true);
                    for e in &v {
                        println!("{:<17} {:>10}  {}{}", fmt_date(e.modified), if e.is_dir { String::new() } else { fmt_size(e.size) }, e.name, if e.is_dir { "/" } else { "" });
                    }
                    println!("{} item(s) in {:.0} ms", v.len(), t.elapsed().as_secs_f64() * 1000.0);
                    0
                }
                Err(m) => {
                    eprintln!("{m}");
                    1
                }
            }
        }
        Some("bench") if args.len() >= 2 => {
            // Time to read a folder and sort it, the work m-files does before it can draw the list.
            let path = PathBuf::from(&args[1]);
            let mut times = vec![];
            let mut count = 0;
            for _ in 0..7 {
                let t = std::time::Instant::now();
                match list_dir(&path, false) {
                    Ok(mut v) => {
                        sort_entries(&mut v, SortKey::Name, true);
                        count = v.len();
                    }
                    Err(m) => {
                        eprintln!("{m}");
                        return 1;
                    }
                }
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let first = times[0];
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("{} items, first read {:.1} ms, median of 7 {:.1} ms", count, first, times[3]);
            0
        }
        _ => {
            eprintln!("usage: m-files --cli pc | ls [path] [-a] | find <path> <text> | bench <path> | ssh | ssh-ls <host> [path]");
            2
        }
    }
}
