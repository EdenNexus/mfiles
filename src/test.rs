//! Tests for core.rs. Run: cargo test
use crate::core::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("m-files-test-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn natural_order() {
    let mut v = vec!["file10", "file2", "File1", "a", "B"];
    v.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(v, vec!["a", "B", "File1", "file2", "file10"]);
}

#[test]
fn sizes_and_ext() {
    assert_eq!(fmt_size(0), "0 B");
    assert_eq!(fmt_size(1536), "1.50 KB");
    assert_eq!(fmt_size(5 * 1024 * 1024), "5.00 MB");
    assert_eq!(ext_of("a.tar.GZ"), "gz");
    assert_eq!(ext_of(".gitignore"), "");
    assert_eq!(ext_of("noext"), "");
}

#[test]
fn names() {
    let d = tmp("names");
    assert_eq!(unique_name(&d, "New folder"), "New folder");
    fs::create_dir(d.join("New folder")).unwrap();
    assert_eq!(unique_name(&d, "New folder"), "New folder (2)");
    fs::write(d.join("a.txt"), "x").unwrap();
    assert_eq!(copy_name(&d, "a.txt"), "a - Copy.txt");
    fs::write(d.join("a - Copy.txt"), "x").unwrap();
    assert_eq!(copy_name(&d, "a.txt"), "a - Copy (2).txt");
    assert!(valid_name("bad:name").is_err());
    assert!(valid_name("trailing.").is_err());
    assert!(valid_name("ok name.txt").is_ok());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn list_sort_hidden() {
    let d = tmp("list");
    fs::create_dir(d.join("zdir")).unwrap();
    fs::write(d.join("b.txt"), "bb").unwrap();
    fs::write(d.join("a.txt"), "a").unwrap();
    let mut v = list_dir(&d, false).unwrap();
    sort_entries(&mut v, SortKey::Name, true);
    let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["zdir", "a.txt", "b.txt"]); // folders first
    sort_entries(&mut v, SortKey::Size, false);
    assert_eq!(v[1].name, "b.txt");
    assert!(list_dir(&d.join("nope"), false).is_err());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn copy_move_rename_delete() {
    let d = tmp("ops");
    let src = d.join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub").join("f.txt"), "hello").unwrap();
    let dest = d.join("dest");
    fs::create_dir(&dest).unwrap();
    // copy
    let made = paste(&[src.clone()], &dest, false).unwrap();
    assert!(made[0].join("sub").join("f.txt").exists());
    assert!(src.exists());
    // copy again -> " - Copy"
    let made2 = paste(&[src.clone()], &dest, false).unwrap();
    assert!(made2[0].file_name().unwrap().to_string_lossy().contains("Copy"));
    // into itself refused
    assert!(paste(&[src.clone()], &src.join("sub"), false).is_err());
    // move
    let other = d.join("other");
    fs::create_dir(&other).unwrap();
    let moved = paste(&[made[0].clone()], &other, true).unwrap();
    assert!(moved[0].join("sub").join("f.txt").exists());
    assert!(!made[0].exists());
    // rename
    let r = rename(&moved[0], "renamed").unwrap();
    assert!(r.exists());
    assert!(rename(&r, "bad|name").is_err());
    // new folder / file
    let nf = new_folder(&d).unwrap();
    assert!(nf.is_dir());
    let nt = new_file(&d, "New Text Document.txt").unwrap();
    assert!(nt.is_file());
    // delete permanent
    delete_permanent(&[r.clone(), nf.clone()]).unwrap();
    assert!(!r.exists() && !nf.exists());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn recycle_bin() {
    let d = tmp("recycle");
    let f = d.join("bye.txt");
    fs::write(&f, "x").unwrap();
    recycle(&[f.clone()]).unwrap();
    assert!(!f.exists());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn search_finds() {
    let d = tmp("search");
    fs::create_dir_all(d.join("a").join("b")).unwrap();
    fs::write(d.join("a").join("b").join("Needle.txt"), "x").unwrap();
    fs::write(d.join("hay.txt"), "x").unwrap();
    let cancel = AtomicBool::new(false);
    let mut hits = vec![];
    search(&d, "needle", false, 100, &cancel, &mut |e| hits.push(e.name));
    assert_eq!(hits, vec!["Needle.txt"]);
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn drives_and_folders() {
    let drives = list_drives();
    assert!(!drives.is_empty());
    assert!(drives.iter().any(|d| d.total > 0 && d.free <= d.total));
    assert!(drive_title(&drives[0]).contains(':'));
    assert!(!known_folders().is_empty());
}

#[test]
fn locations() {
    assert_eq!(parse_location("This PC").unwrap(), None);
    assert!(parse_location("C:").unwrap().is_some());
    assert!(parse_location("%USERPROFILE%").unwrap().is_some());
    assert!(parse_location("Z:\\definitely\\not\\here").is_err());
}

#[test]
fn db_roundtrip() {
    let mut db = Db::default();
    db.show_hidden = true;
    db.sort_key = SortKey::Size;
    let s = serde_json::to_string(&db).unwrap();
    let back: Db = serde_json::from_str(&s).unwrap();
    assert!(back.show_hidden);
    assert_eq!(back.sort_key, SortKey::Size);
}

#[test]
fn streaming_batches_and_cancel() {
    let d = tmp("stream");
    for i in 0..1000 {
        fs::write(d.join(format!("f{i}.txt")), "x").unwrap();
    }
    let mut total = 0;
    list_dir_stream(&d, false, &mut |b| {
        total += b.len();
        true
    })
    .unwrap();
    assert_eq!(total, 1000);
    // stopping on the first batch must stop the scan
    let mut calls = 0;
    list_dir_stream(&d, false, &mut |_| {
        calls += 1;
        false
    })
    .unwrap();
    assert!(calls <= 1);
    assert!(list_dir_stream(&d.join("missing"), false, &mut |_| true).is_err());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn cloud_attributes() {
    assert!(is_online_only(0x400000)); // recall on data access (Google Drive / OneDrive placeholder)
    assert!(is_online_only(0x40000));  // recall on open
    assert!(is_online_only(0x1000));   // offline
    assert!(!is_online_only(0x20));    // plain archive file
    assert!(!is_online_only(0x80000)); // pinned = kept on this PC
}

#[test]
fn google_doc_stubs_are_cloud() {
    assert!(is_cloud_doc("Plan.gdoc"));
    assert!(is_cloud_doc("Budget.GSHEET"));
    assert!(!is_cloud_doc("notes.txt"));
    assert!(!is_cloud_doc("gdoc")); // no extension
}

#[test]
fn remote_paths() {
    let p = remote_make("myserver", "/mnt/data/");
    assert_eq!(p.to_string_lossy(), "ssh://myserver/mnt/data/");
    assert_eq!(remote_split(&p), ("myserver".to_string(), "/mnt/data".to_string()));
    assert_eq!(remote_split(&PathBuf::from("ssh://h")), ("h".to_string(), "/".to_string()));
    assert_eq!(remote_split(&PathBuf::from("ssh:\\h\\a\\b")), ("h".to_string(), "/a/b".to_string()));
    assert_eq!(remote_parent(&remote_make("h", "/a/b")).unwrap().to_string_lossy(), "ssh://h/a");
    assert_eq!(remote_parent(&remote_make("h", "/a")).unwrap().to_string_lossy(), "ssh://h/");
    assert!(remote_parent(&remote_make("h", "/")).is_none());
    assert_eq!(remote_name(&remote_make("h", "/a/my file.txt")), "my file.txt");
    assert_eq!(remote_name(&remote_root("h")), "h");
    assert_eq!(remote_join("/", "x"), "/x");
    assert_eq!(remote_join("/a/", "x"), "/a/x");
    assert!(is_remote(&p) && !is_remote(Path::new("C:\\x")));
}

#[test]
fn ssh_config_parsing() {
    let cfg = "# c\nHost myserver\n    HostName 1.2.3.4\n    User root\n    Port 2222\n\nHost a b\n  HostName h\nHost *\n  User nope\nHost !bad\nMatch all\n  User x\n";
    let h = parse_ssh_config(cfg);
    let names: Vec<_> = h.iter().map(|x| x.alias.as_str()).collect();
    assert_eq!(names, vec!["myserver", "a", "b"]);
    assert_eq!(h[0].hostname, "1.2.3.4");
    assert_eq!(h[0].user, "root");
    assert_eq!(h[0].port, "2222");
    assert_eq!(h[1].hostname, "h");
    assert_eq!(h[1].user, "");
}

#[test]
fn find_output_parsing() {
    let out = b"dd\t4096\t1700000000.5\tmy folder\0ff\t120\t1700000100.0\ta\tb.txt\0ld\t10\t1700000200.0\tlinkdir\0ff\t5\t1.0\t.hidden\0";
    let v = parse_find_output("h", "/srv", out, false);
    assert_eq!(v.len(), 3);
    assert!(v[0].is_dir && v[0].name == "my folder");
    assert_eq!(v[0].path.to_string_lossy(), "ssh://h/srv/my folder");
    assert!(!v[1].is_dir && v[1].size == 120 && v[1].name == "a\tb.txt"); // tab inside a name survives
    assert!(v[2].is_dir); // symlink to a folder
    assert_eq!(parse_find_output("h", "/srv", out, true).len(), 4);
}

#[test]
fn sftp_listing_parsing() {
    let txt = "sftp> ls -la \"/\"\ndrwxr-xr-x    5 root     root         4096 Nov 12 09:30 .\ndrwxr-xr-x    5 root     root         4096 Nov 12 09:30 ..\ndrwxr-xr-x    2 u        u            4096 Jan  3  2024 my docs\n-rw-r--r--    1 u        u           12345 Nov 14 12:00 report v2.pdf\nlrwxrwxrwx    1 u        u               4 Nov 14 12:00 lnk -> target\n";
    let v = parse_sftp_ls("h", "/", txt, true);
    assert_eq!(v.len(), 3);
    assert!(v[0].is_dir && v[0].name == "my docs");
    assert_eq!(v[1].name, "report v2.pdf");
    assert_eq!(v[1].size, 12345);
    assert!(v[1].modified.is_some());
    assert_eq!(v[2].name, "lnk");
}

#[test]
fn ssh_location_text() {
    let l = parse_location("ssh://somehost/mnt/x").unwrap().unwrap();
    assert_eq!(l.to_string_lossy(), "ssh://somehost/mnt/x");
    assert_eq!(parse_location("ssh://somehost").unwrap().unwrap().to_string_lossy(), "ssh://somehost/");
    assert!(parse_location("ssh://").is_err());
}

#[test]
fn pick_args_and_filters() {
    let a: Vec<String> = ["--pick", "--out", "r.txt", "--multi", "--title", "Open", "--types", "Images|*.png;*.JPG||All|*.*", "--type-index", "2", "D:\\x"].iter().map(|s| s.to_string()).collect();
    let p = parse_pick_args(&a[1..]).unwrap();
    assert!(p.multi && p.out == PathBuf::from("r.txt") && p.start.as_deref() == Some("D:\\x"));
    assert_eq!(p.filters.len(), 2);
    assert_eq!(p.filter_index, 1);
    assert!(parse_pick_args(&["--multi".to_string()]).is_none()); // --out is required
    let img = &p.filters[0].1;
    assert!(matches_filter("a.PNG", img) && matches_filter("b.jpg", img) && !matches_filter("c.txt", img));
    assert!(matches_filter("anything", &p.filters[1].1));
}

#[test]
fn pick_result_file() {
    let d = tmp("pick");
    let out = d.join("r.txt");
    write_pick_result(&out, &[PathBuf::from("C:\\a b.txt"), PathBuf::from("D:\\c.png")]).unwrap();
    assert_eq!(fs::read_to_string(&out).unwrap(), "C:\\a b.txt\nD:\\c.png");
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn file_opener_kinds() {
    let d = std::env::temp_dir().join(format!("mfiles_view_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let w = |n: &str, b: &[u8]| {
        let p = d.join(n);
        std::fs::write(&p, b).unwrap();
        p
    };
    // text, tabs expanded, crlf handled
    let t = w("a.rs", b"fn main() {\r\n\tprintln!(\"hi\");\r\n}\r\n");
    let p = load_preview(&t, &t).unwrap();
    assert_eq!(p.kind, PreviewKind::Text);
    assert_eq!(p.lines, vec!["fn main() {", "    println!(\"hi\");", "}"]);
    // an unknown extension that holds text is still text; utf-8 with accents and a BOM
    let t2 = w("notes.xyz", "\u{feff}caf\u{e9} \u{d55c}\u{ae00}\nline 2".as_bytes());
    let p = load_preview(&t2, &t2).unwrap();
    assert_eq!(p.kind, PreviewKind::Text);
    assert_eq!(p.lines[0], "caf\u{e9} \u{d55c}\u{ae00}");
    // utf-16 with a mark
    let mut u16b = vec![0xFF, 0xFE];
    for c in "hi\nthere".encode_utf16() {
        u16b.extend_from_slice(&c.to_le_bytes());
    }
    let t3 = w("u16.txt", &u16b);
    assert_eq!(load_preview(&t3, &t3).unwrap().lines, vec!["hi", "there"]);
    // binary -> hex dump
    let b = w("data.bin", &[0, 1, 2, 0x41, 0x42, 255, 254, 0, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0x7a]);
    let p = load_preview(&b, &b).unwrap();
    assert_eq!(p.kind, PreviewKind::Binary);
    assert_eq!(p.lines.len(), 2);
    assert!(p.lines[0].starts_with("00000000  00 01 02 41 42 ff fe 00  09 08 07 06 05 04 03 02  |...AB"));
    // known types without a preview still open (hex + note)
    let docx = w("doc.docx", b"PK fake");
    let p = load_preview(&docx, &docx).unwrap();
    assert_eq!(p.kind, PreviewKind::Binary);
    assert!(p.note.contains("Word document"));
    // PDF and HTML go to the built-in browser, Markdown is text drawn formatted
    let pdf = w("doc.pdf", b"%PDF-1.4 fake");
    assert_eq!(load_preview(&pdf, &pdf).unwrap().kind, PreviewKind::Web);
    let html = w("page.HTML", b"<h1>x</h1>");
    assert_eq!(load_preview(&html, &html).unwrap().kind, PreviewKind::Web);
    let mp4 = w("clip.MP4", b"fake");
    assert_eq!(load_preview(&mp4, &mp4).unwrap().kind, PreviewKind::Web);
    assert!(is_media(&mp4) && !is_audio(&mp4) && is_audio(Path::new("a.flac")));
    assert!(should_launch(Path::new("old.avi")) && should_launch(Path::new("x.wmv")) && !should_launch(Path::new("x.mkv")));
    let md = w("README.md", b"# Title\n\n* a\n* b\n");
    let p = load_preview(&md, &md).unwrap();
    assert_eq!(p.kind, PreviewKind::Markdown);
    assert_eq!(p.lines[0], "# Title");
    assert_eq!(crate::web::file_url(std::path::Path::new("D:\\a b\\c\u{e9}.html")), "file:///D:/a%20b/c%C3%A9.html");
    // images are drawn by the UI
    let img = w("pic.PNG", b"x");
    assert_eq!(load_preview(&img, &img).unwrap().kind, PreviewKind::Image);
    let svg = w("logo.SVG", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
    assert_eq!(load_preview(&svg, &svg).unwrap().kind, PreviewKind::Image);
    // big text is cut, and a cut multi-byte character is not an error
    let mut big = "a\u{e9}\n".repeat(PREVIEW_TEXT_BYTES / 3 + 10).into_bytes();
    big.push(b'z');
    let bg = w("big.log", &big);
    let p = load_preview(&bg, &bg).unwrap();
    assert!(p.truncated && p.kind == PreviewKind::Text && !p.note.is_empty());
    // empty file, folder, missing file
    let e = w("empty.txt", b"");
    assert_eq!(load_preview(&e, &e).unwrap().lines.len(), 0);
    assert!(load_preview(&d, &d).is_err());
    assert!(load_preview(&d.join("nope"), &d.join("nope")).is_err());
    // programs and shortcuts launch; documents are shown
    assert!(should_launch(Path::new("C:\\x\\setup.EXE")) && should_launch(Path::new("a.lnk")) && should_launch(Path::new("sheet.gsheet")));
    assert!(!should_launch(Path::new("a.rs")) && !should_launch(Path::new("a.pdf")) && !should_launch(Path::new("a.html")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn table_preview() {
    let rows = parse_delimited("name,age\r\n\"Smith, J\",42\r\n\"say \"\"hi\"\"\",\"two\nlines\"\r\n\r\nlast,", ',');
    assert_eq!(rows[0], vec!["name", "age"]);
    assert_eq!(rows[1], vec!["Smith, J", "42"]);
    assert_eq!(rows[2], vec!["say \"hi\"", "two\nlines"]);
    assert_eq!(rows[3], vec!["last", ""]);
    assert_eq!(rows.len(), 4);
    assert_eq!(parse_delimited("a\tb\tc\n1\t2\t3", '\t')[1], vec!["1", "2", "3"]);
    assert_eq!(table_delimiter("csv", "a;b;c\n1;2;3"), ';');
    assert_eq!(table_delimiter("csv", "a,b;x,c"), ',');
    assert_eq!(table_delimiter("tsv", "a,b"), '\t');
    let d = std::env::temp_dir().join(format!("mfiles_tbl_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("t.csv");
    std::fs::write(&f, "id,name\n1,Ann\n2,Bob\n").unwrap();
    let p = load_preview(&f, &f).unwrap();
    assert_eq!(p.kind, PreviewKind::Table);
    assert_eq!(p.table.len(), 3);
    assert_eq!(p.lines.len(), 3);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn sqlite_viewer() {
    let d = std::env::temp_dir().join(format!("mfiles_db_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("t.db");
    {
        let c = rusqlite::Connection::open(&f).unwrap();
        c.execute_batch("CREATE TABLE people(id INTEGER PRIMARY KEY, name TEXT, score REAL, pic BLOB);
            INSERT INTO people(name,score,pic) VALUES ('Ann', 1.5, x'0102'), ('Bob', NULL, NULL);
            CREATE TABLE \"odd name\"(x);
            CREATE VIEW v AS SELECT name FROM people;").unwrap();
        for i in 0..1200 {
            c.execute("INSERT INTO \"odd name\" VALUES (?1)", [i]).unwrap();
        }
    }
    assert!(is_sqlite(&f));
    let t = db_tables(&f).unwrap();
    assert_eq!(t.len(), 3);
    let people = t.iter().find(|x| x.name == "people").unwrap();
    assert_eq!((people.rows, people.columns, people.is_view), (2, 4, false));
    assert!(t.iter().any(|x| x.name == "v" && x.is_view));
    let odd = t.iter().find(|x| x.name == "odd name").unwrap();
    assert!(odd.rows >= 1200);
    let pg = db_page(&f, "people", 0).unwrap();
    assert_eq!(pg[0], vec!["id", "name", "score", "pic"]);
    assert_eq!(pg[1], vec!["1", "Ann", "1.5", "<blob 2 bytes>"]);
    assert_eq!(pg[2], vec!["2", "Bob", "NULL", "NULL"]);
    assert_eq!(db_page(&f, "odd name", 0).unwrap().len(), DB_PAGE + 1);
    assert_eq!(db_page(&f, "odd name", 2).unwrap().len(), 1 + (odd.rows as usize - 2 * DB_PAGE));
    assert!(db_page(&f, "nope", 0).is_err());
    // preview: a .db that is SQLite opens as a database; any other .db is just a binary file
    let p = load_preview(&f, &f).unwrap();
    assert_eq!(p.kind, PreviewKind::Database);
    assert_eq!(p.db_tables.len(), 3);
    assert!(!p.table.is_empty());
    let other = d.join("Thumbs.db");
    std::fs::write(&other, b"not sqlite at all").unwrap();
    assert!(!is_sqlite(&other));
    assert_ne!(load_preview(&other, &other).unwrap().kind, PreviewKind::Database);
    assert_eq!(fmt_count(999_999), "999,999");
    assert_eq!(fmt_count(DB_COUNT_CAP), "1,000,000");
    assert_eq!(fmt_count(DB_COUNT_CAP + 1), "1,000,000+");
    assert_eq!(fmt_count(-1), "?");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn remote_upload_delete_rules() {
    use std::collections::HashSet;
    // the top of a server is protected
    for bad in ["/", "/home", "/mnt/", "", "/mnt/../etc/x"] {
        assert!(remote_guard(bad).is_err(), "{bad} should be refused");
    }
    assert!(remote_guard("/mnt/data").is_ok());
    assert!(remote_guard("/tmp/x/file.txt").is_ok());
    // an upload never overwrites
    let mut names: HashSet<String> = ["a.txt".to_string()].into_iter().collect();
    assert_eq!(remote_free_name(&names, "b.txt"), "b.txt");
    assert_eq!(remote_free_name(&names, "a.txt"), "a - Copy.txt");
    names.insert("a - Copy.txt".into());
    assert_eq!(remote_free_name(&names, "a.txt"), "a - Copy (2).txt");
}

/// Real server round trip. Needs M_FILES_TEST_HOST (an ssh alias with a shell): run with `cargo test live_ssh -- --ignored`.
/// Everything it makes lives in /tmp/m-files-test-<pid> and is deleted again through remote_delete.
#[test]
#[ignore]
fn live_ssh_upload_and_delete() {
    let host = live_env("M_FILES_TEST_HOST");
    let base = format!("/tmp/m-files-test-{}", std::process::id());
    let dest = remote_make(host, &base);
    let mk = std::process::Command::new("ssh").args(["-o", "BatchMode=yes", host, &format!("mkdir -p '{base}'")]).status().unwrap();
    assert!(mk.success());
    // a file and a folder (names with spaces)
    let src = tmp("upload");
    fs::write(src.join("hello world.txt"), b"hello from m-files").unwrap();
    fs::create_dir_all(src.join("my folder").join("inner")).unwrap();
    fs::write(src.join("my folder").join("inner").join("deep file.txt"), b"deep").unwrap();
    let items = vec![src.join("hello world.txt"), src.join("my folder")];
    let made = remote_upload(&items, &dest).expect("upload");
    assert_eq!(made.len(), 2);
    let names: Vec<String> = remote_list(host, &base, true).unwrap().into_iter().map(|e| e.name).collect();
    assert!(names.contains(&"hello world.txt".to_string()) && names.contains(&"my folder".to_string()), "{names:?}");
    // second upload must not overwrite
    let again = remote_upload(&items[..1], &dest).expect("upload 2");
    assert_eq!(remote_name(&again[0]), "hello world - Copy.txt");
    // contents arrived
    let got = remote_fetch(&made[0]).unwrap();
    assert_eq!(fs::read(got).unwrap(), b"hello from m-files");
    let inner: Vec<String> = remote_list(host, &format!("{base}/my folder/inner"), true).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(inner, vec!["deep file.txt".to_string()]);
    // delete the folder (recursive) and one file
    remote_delete(&[made[1].clone(), again[0].clone()]).expect("delete");
    let left: Vec<String> = remote_list(host, &base, true).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(left, vec!["hello world.txt".to_string()]);
    // the guard stops a delete of a top folder
    assert!(remote_delete(&[remote_make(host, "/tmp")]).is_err());
    // clean up the test folder itself
    remote_delete(&[dest.clone()]).expect("cleanup");
    assert!(remote_list(host, "/tmp", true).unwrap().iter().all(|e| e.name != format!("m-files-test-{}", std::process::id())));
    let _ = fs::remove_dir_all(src);
}

/// Same round trip on a shell-less (SFTP-only, chrooted) account. Writes two uniquely named test items into
/// M_FILES_TEST_SFTP_DIR of the SFTP-only login M_FILES_TEST_SFTP_HOST and deletes exactly those again. Run: cargo test live_sftp -- --ignored
#[test]
#[ignore]
fn live_sftp_only_upload_and_delete() {
    let host = live_env("M_FILES_TEST_SFTP_HOST");
    let dest = remote_make(host, live_env("M_FILES_TEST_SFTP_DIR"));
    let id = std::process::id();
    let src = tmp("sftp_upload");
    let fname = format!("m-files-test-{id}.txt");
    let dname = format!("m-files-test-{id}-dir");
    fs::write(src.join(&fname), b"sftp test").unwrap();
    fs::create_dir_all(src.join(&dname).join("sub")).unwrap();
    fs::write(src.join(&dname).join("sub").join("x.txt"), b"x").unwrap();
    let made = remote_upload(&[src.join(&fname), src.join(&dname)], &dest).expect("upload");
    let names: Vec<String> = remote_list(host, live_env("M_FILES_TEST_SFTP_DIR"), true).unwrap().into_iter().map(|e| e.name).collect();
    assert!(names.contains(&fname) && names.contains(&dname), "{names:?}");
    remote_delete(&made).expect("delete");
    let after: Vec<String> = remote_list(host, live_env("M_FILES_TEST_SFTP_DIR"), true).unwrap().into_iter().map(|e| e.name).collect();
    assert!(!after.contains(&fname) && !after.contains(&dname), "{after:?}");
    let _ = fs::remove_dir_all(src);
}

#[test]
fn servers_grouped_by_address() {
    let cfg = "Host myserver\n HostName 1.2.3.4\n User root\nHost other\n HostName 5.6.7.8\n User root\nHost ceo\n HostName 1.2.3.4\n User sftp-a\nHost cmo\n HostName 1.2.3.4\n User sftp-b\nHost odd\n HostName 1.2.3.4\n Port 2222\n User root\n";
    let g = group_servers(&parse_ssh_config(cfg));
    assert_eq!(g.len(), 3, "same address+port = one server; another port = another");
    assert_eq!(g[0].name, "myserver");
    assert_eq!(g[0].logins.iter().map(|h| h.user.as_str()).collect::<Vec<_>>(), vec!["root", "sftp-a", "sftp-b"]);
    assert_eq!(g[1].logins.len(), 1);
}

#[test]
fn zip_roundtrip_and_paths() {
    let d = tmp("zip");
    fs::create_dir_all(d.join("proj").join("src").join("deep")).unwrap();
    fs::write(d.join("proj").join("readme.txt"), b"hello zip").unwrap();
    fs::write(d.join("proj").join("src").join("main.rs"), b"fn main() {}").unwrap();
    fs::write(d.join("proj").join("src").join("deep").join("x.txt"), b"x").unwrap();
    fs::write(d.join("solo.txt"), b"solo").unwrap();
    let z = zip_create(&[d.join("proj"), d.join("solo.txt")]).expect("create");
    assert!(z.ends_with("m-files-test-zip-".to_string() + &std::process::id().to_string() + ".zip") || z.extension().unwrap() == "zip");
    // a second one does not overwrite
    let z2 = zip_create(&[d.join("solo.txt")]).unwrap();
    assert_eq!(z2.file_name().unwrap().to_string_lossy(), "solo.zip");
    let z3 = zip_create(&[d.join("solo.txt")]).unwrap();
    assert_eq!(z3.file_name().unwrap().to_string_lossy(), "solo (2).zip");
    // paths
    let root = zip_root(&z);
    assert!(is_zip(&root) && is_virtual(&root) && !is_remote(&root));
    assert_eq!(zip_split(&root), (z.clone(), "/".to_string()));
    let sub = zip_make(&z, "/proj/src");
    assert_eq!(zip_split(&sub).1, "/proj/src");
    assert_eq!(zip_name(&sub), "src");
    assert_eq!(zip_parent(&sub).unwrap(), zip_make(&z, "/proj"));
    assert_eq!(zip_parent(&zip_make(&z, "/proj")).unwrap(), zip_root(&z));
    assert_eq!(zip_parent(&root), z.parent().map(|p| p.to_path_buf()));
    assert!(is_zip_file(&z) && !is_zip_file(&root));
    // listing: folders are derived from names
    let top: Vec<(String, bool)> = zip_list(&z, "/", true).unwrap().into_iter().map(|e| (e.name, e.is_dir)).collect();
    assert!(top.contains(&("proj".into(), true)) && top.contains(&("solo.txt".into(), false)), "{top:?}");
    let src: Vec<String> = zip_list(&z, "/proj/src", true).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(src, vec!["deep".to_string(), "main.rs".to_string()]);
    // open one file
    let got = zip_fetch(&zip_make(&z, "/proj/readme.txt")).unwrap();
    assert_eq!(fs::read(got).unwrap(), b"hello zip");
    // copy a folder out (twice: the 2nd must not overwrite)
    let out = tmp("zipout");
    let a = zip_extract_items(&[zip_make(&z, "/proj/src")], &out).unwrap();
    assert_eq!(fs::read(a[0].join("deep").join("x.txt")).unwrap(), b"x");
    let b = zip_extract_items(&[zip_make(&z, "/proj/src")], &out).unwrap();
    assert_eq!(b[0].file_name().unwrap().to_string_lossy(), "src - Copy");
    // extract everything next to the archive
    let all = zip_extract_all(&z).unwrap();
    assert_eq!(fs::read(all.join("proj").join("readme.txt")).unwrap(), b"hello zip");
    assert!(all.join("solo.txt").exists());
    // the address bar understands zip:// text
    assert_eq!(parse_location(&root.to_string_lossy()).unwrap().unwrap(), root);
    let _ = fs::remove_dir_all(d);
    let _ = fs::remove_dir_all(out);
}

#[test]
fn zip_slip_is_blocked() {
    use std::io::Write;
    let d = tmp("zipslip");
    let zp = d.join("evil.zip");
    {
        let f = fs::File::create(&zp).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("../escaped.txt", o).unwrap();
        w.write_all(b"bad").unwrap();
        w.start_file("ok/fine.txt", o).unwrap();
        w.write_all(b"fine").unwrap();
        w.finish().unwrap();
    }
    let out = zip_extract_all(&zp).unwrap();
    assert!(out.join("ok").join("fine.txt").exists());
    assert!(!d.join("escaped.txt").exists() && !out.join("escaped.txt").exists(), "an entry with .. must be skipped");
    let _ = fs::remove_dir_all(d);
}

#[test]
fn search_inside_file_contents() {
    let d = tmp("csearch");
    fs::create_dir_all(d.join("sub")).unwrap();
    fs::write(d.join("a.txt"), "first line\nthe NEEDLE is here\nlast").unwrap();
    fs::write(d.join("sub").join("b.log"), "nothing\nto see").unwrap();
    fs::write(d.join("sub").join("c.rs"), "// needle again\nfn x() {}").unwrap();
    fs::write(d.join("bin.dat"), [0u8, 1, 2, 110, 101, 101, 100, 108, 101]).unwrap(); // contains "needle" but is binary
    let cancel = AtomicBool::new(false);
    let mut hits: Vec<(String, String)> = vec![];
    search_contents(&d, "needle", true, 100, &cancel, &mut |e| hits.push((e.name, e.hit)));
    hits.sort();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].0, "a.txt");
    assert_eq!(hits[0].1, "line 2: the NEEDLE is here");
    assert_eq!(hits[1].0, "c.rs");
    let _ = fs::remove_dir_all(d);
}

/// Uses the real Recycle Bin: a temp file is recycled and put back. Run: cargo test live_recycle -- --ignored
#[test]
#[ignore]
fn live_recycle_restore() {
    let d = tmp("recycle");
    let f = d.join("restore me.txt");
    fs::write(&f, b"keep me").unwrap();
    let g = d.join("noext");
    fs::write(&g, b"x").unwrap();
    recycle(&[f.clone(), g.clone()]).unwrap();
    assert!(!f.exists() && !g.exists());
    restore_from_recycle(&[f.clone(), g.clone()]).expect("restore");
    assert_eq!(fs::read(&f).unwrap(), b"keep me");
    assert!(g.exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn move_exact_never_overwrites() {
    let d = tmp("moveexact");
    fs::write(d.join("a.txt"), "a").unwrap();
    fs::write(d.join("b.txt"), "b").unwrap();
    assert!(move_exact(&d.join("a.txt"), &d.join("b.txt")).is_err());
    move_exact(&d.join("a.txt"), &d.join("sub").join("c.txt")).unwrap();
    assert_eq!(fs::read(d.join("sub").join("c.txt")).unwrap(), b"a");
    let _ = fs::remove_dir_all(d);
}

/// Server write operations and searches on M_FILES_TEST_HOST (shell) + M_FILES_TEST_SFTP_HOST (SFTP only). Everything lives in
/// /tmp/m-files-w-<pid> and M_FILES_TEST_SFTP_DIR/m-files-w-<pid>-* and is removed again. Run: cargo test live_ssh_write -- --ignored
#[test]
#[ignore]
fn live_ssh_write_ops_and_search() {
    let host = live_env("M_FILES_TEST_HOST");
    let base = format!("/tmp/m-files-w-{}", std::process::id());
    let bp = remote_make(host, &base);
    assert!(std::process::Command::new("ssh").args(["-o", "BatchMode=yes", host, &format!("mkdir -p '{base}'")]).status().unwrap().success());
    let list = |dir: &str| -> Vec<String> { let mut v: Vec<String> = remote_list(host, dir, true).unwrap().into_iter().map(|e| e.name).collect(); v.sort(); v };

    // new folder + new file, unique names
    let f1 = remote_new_folder(&bp).unwrap();
    let f2 = remote_new_folder(&bp).unwrap();
    assert_eq!(remote_name(&f1), "New folder");
    assert_eq!(remote_name(&f2), "New folder (2)");
    let t = remote_new_file(&bp, "New Text Document.txt").unwrap();
    assert_eq!(remote_name(&t), "New Text Document.txt");
    assert_eq!(list(&base), vec!["New Text Document.txt", "New folder", "New folder (2)"]);

    // rename (and refuses to clobber)
    let r = remote_rename(&t, "notes needle.txt").unwrap();
    assert_eq!(remote_name(&r), "notes needle.txt");
    assert!(remote_rename(&r, "New folder").is_err());
    assert!(remote_rename(&r, "bad/name").is_err());
    // put some content in it so content search can find it
    let tmpf = tmp("w");
    fs::write(tmpf.join("c.txt"), "alpha\nfind the HAYSTACK here\n").unwrap();
    let up = remote_upload(&[tmpf.join("c.txt")], &f1).unwrap();
    assert_eq!(remote_name(&up[0]), "c.txt");

    // move into a folder, then back exactly (= undo)
    let moved = remote_move(&[r.clone()], &f2).unwrap();
    assert_eq!(moved[0], remote_make(host, &format!("{base}/New folder (2)/notes needle.txt")));
    assert_eq!(list(&base), vec!["New folder", "New folder (2)"]);
    assert!(remote_move(&[f2.clone()], &f2).is_err(), "into itself");
    remote_move_exact(&moved[0], &r).unwrap();
    assert!(list(&base).contains(&"notes needle.txt".to_string()));

    // copy inside the server (cp -a), twice => "- Copy"
    let c1 = remote_copy(&[f1.clone()], &bp).unwrap();
    assert_eq!(remote_name(&c1[0]), "New folder - Copy");
    assert_eq!(list(&format!("{base}/New folder - Copy")), vec!["c.txt"]);

    // search by name and by contents
    let cancel = AtomicBool::new(false);
    let mut names = vec![];
    remote_search(host, &base, "NEEDLE", false, true, 100, &cancel, &mut |e| names.push(e.path.to_string_lossy().into_owned())).unwrap();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].ends_with("notes needle.txt"));
    let mut hits = vec![];
    remote_search(host, &base, "haystack", true, true, 100, &cancel, &mut |e| hits.push((remote_name(&e.path), e.hit))).unwrap();
    hits.sort();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].1, "line 2: find the HAYSTACK here");

    // between servers: copy to the SFTP-only login through this PC, then remove it there
    let other = remote_make(live_env("M_FILES_TEST_SFTP_HOST"), live_env("M_FILES_TEST_SFTP_DIR"));
    let across = remote_copy(&[remote_make(host, &format!("{base}/New folder/c.txt"))], &other).unwrap();
    assert_eq!(across.len(), 1);
    let got = remote_fetch(&across[0]).unwrap();
    assert!(fs::read_to_string(got).unwrap().contains("HAYSTACK"));
    remote_delete(&across).unwrap();

    remote_delete(&[bp.clone()]).unwrap();
    assert!(remote_list(host, "/tmp", true).unwrap().iter().all(|e| e.name != format!("m-files-w-{}", std::process::id())));
    let _ = fs::remove_dir_all(tmpf);
}

/// Rename / new folder / move on the SFTP-only login, inside a throwaway folder in M_FILES_TEST_SFTP_DIR.
#[test]
#[ignore]
fn live_sftp_only_write_ops() {
    let host = live_env("M_FILES_TEST_SFTP_HOST");
    let root = remote_make(host, live_env("M_FILES_TEST_SFTP_DIR"));
    let top = remote_new_folder(&root).unwrap(); // "New folder" (or "New folder (n)" if someone made one)
    let a = remote_new_folder(&top).unwrap();
    let f = remote_new_file(&top, "x.txt").unwrap();
    let f2 = remote_rename(&f, "y.txt").unwrap();
    let moved = remote_move(&[f2.clone()], &a).unwrap();
    let inside: Vec<String> = remote_list(host, &remote_split(&a).1, true).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(inside, vec!["y.txt".to_string()]);
    remote_move_exact(&moved[0], &f2).unwrap();
    remote_delete(&[top]).unwrap();
}

/// Live tests need your own servers: they read the ssh aliases from the environment and are ignored by default.
fn live_env(key: &str) -> &'static str {
    Box::leak(std::env::var(key).unwrap_or_else(|_| panic!("set {key} to run this live test (see README)")).into_boxed_str())
}
