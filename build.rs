// Embeds assets/logo.ico as the exe icon (Explorer, taskbar, Start menu).
fn main() {
    println!("cargo:rerun-if-changed=assets/logo.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/logo.ico");
    res.set("ProductName", "m-files");
    res.set("FileDescription", "m-files");
    if let Err(e) = res.compile() {
        println!("cargo:warning=icon not embedded: {e}");
    }
}
