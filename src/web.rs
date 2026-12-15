//! Built-in browser window for the file opener: renders HTML pages and PDF files.
//!
//! It is the Edge WebView2 runtime that ships with Windows 10/11 (the same engine as Edge). A PDF is shown by
//! Edge's own PDF viewer (zoom, search, pages), HTML by the normal web engine with its relative images and
//! style sheets. It runs as its own small process (`m-files.exe --webview <file>`) so a page that misbehaves can
//! never take the file manager down.
use crate::core::{is_audio, is_media};
use wry::WebViewBuilderExtWindows;
use std::path::{Path, PathBuf};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, WindowBuilder};
use wry::{WebContext, WebViewBuilder};

/// `file:///D:/a b/c.html` for a Windows path (spaces and non-ASCII are percent-encoded).
pub fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let p = p.strip_prefix("//?/").unwrap_or(&p).to_string();
    let mut out = String::from("file:///");
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A dark player page around the file: native controls plus Space (play/pause), Left/Right (seek 5 s),
/// Up/Down (volume), M (mute), F (full screen).
fn player_page(path: &Path, name: &str) -> String {
    let url = file_url(path);
    let tag = if is_audio(path) { "audio" } else { "video" };
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{n}</title><style>
html,body{{margin:0;height:100%;background:#000;color:#cfcfcf;font:15px 'Segoe UI',sans-serif;overflow:hidden}}
video{{width:100%;height:100%;outline:none;background:#000}}
.a{{display:flex;flex-direction:column;align-items:center;justify-content:center;height:100%;gap:24px;background:radial-gradient(circle at 50% 40%,#1c2a44,#0a0d14)}}
.a h1{{font-weight:400;font-size:24px;margin:0;color:#fff}} audio{{width:min(720px,88%);outline:none}}
#msg{{position:fixed;left:0;right:0;top:40%;text-align:center;padding:20px;display:none;background:#000c;color:#fff}}
</style></head><body>
{body}
<div id="msg">This file's format or codec can't be played by the built-in player.<br>Close this window and use "Open with default app".</div>
<script>
const p=document.getElementById('p');p.focus();
p.addEventListener('error',()=>{{document.getElementById('msg').style.display='block'}});
document.addEventListener('keydown',e=>{{
 if(e.code==='Space'){{e.preventDefault();p.paused?p.play():p.pause()}}
 else if(e.code==='ArrowLeft'){{e.preventDefault();p.currentTime=Math.max(0,p.currentTime-5)}}
 else if(e.code==='ArrowRight'){{e.preventDefault();p.currentTime=Math.min(p.duration||1e9,p.currentTime+5)}}
 else if(e.code==='ArrowUp'){{e.preventDefault();p.volume=Math.min(1,p.volume+0.1)}}
 else if(e.code==='ArrowDown'){{e.preventDefault();p.volume=Math.max(0,p.volume-0.1)}}
 else if(e.code==='KeyM'){{p.muted=!p.muted}}
 else if(e.code==='KeyF'&&p.requestFullscreen){{document.fullscreenElement?document.exitFullscreen():p.requestFullscreen()}}
}});
</script></body></html>"#,
        n = esc(name),
        body = if tag == "audio" {
            format!(r#"<div class="a"><h1>{}</h1><audio id="p" controls autoplay src="{}"></audio></div>"#, esc(name), url)
        } else {
            format!(r#"<video id="p" controls autoplay src="{}"></video>"#, url)
        }
    )
}

/// Returns the process exit code: 0 closed normally, 1 the web engine could not start.
pub fn run(file: &str, title: &str) -> i32 {
    let path = Path::new(file.trim_matches('"'));
    if !path.exists() {
        return 2;
    }
    let name = if title.is_empty() { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { title.to_string() };
    let event_loop = EventLoopBuilder::new().build();
    let rgba = include_bytes!("../assets/logo_256.rgba").to_vec();
    let window = match WindowBuilder::new()
        .with_title(format!("{name} - m-files"))
        .with_maximized(true)
        .with_window_icon(Icon::from_rgba(rgba, 256, 256).ok())
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(_) => return 1,
    };
    // video and audio play inside a small generated page next to the user data
    let mut page_file: Option<PathBuf> = None;
    let target: PathBuf = if is_media(path) {
        let f = std::env::var("LOCALAPPDATA").map(|b| Path::new(&b).join("m-files")).unwrap_or_else(|_| std::env::temp_dir()).join(format!("player-{}.html", std::process::id()));
        let _ = std::fs::create_dir_all(f.parent().unwrap_or(Path::new(".")));
        if std::fs::write(&f, player_page(path, &name)).is_err() {
            return 1;
        }
        page_file = Some(f.clone());
        f
    } else {
        path.to_path_buf()
    };
    let data = std::env::var("LOCALAPPDATA").map(|b| Path::new(&b).join("m-files").join("webview")).ok();
    let mut ctx = WebContext::new(data);
    let _view = match WebViewBuilder::with_web_context(&mut ctx)
        .with_additional_browser_args("--autoplay-policy=no-user-gesture-required")
        .with_url(file_url(&target))
        .build(&window)
    {
        Ok(v) => v,
        Err(_) => return 1,
    };
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            if let Some(f) = &page_file {
                let _ = std::fs::remove_file(f);
            }
            *flow = ControlFlow::Exit;
        }
    });
}
