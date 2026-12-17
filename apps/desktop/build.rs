//! Puts Orbit's icon into the Windows program. GPUI shows the icon numbered 1 in the window too.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/orbit.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/orbit.ico", "1")
        .set("ProductName", "Orbit")
        .set("FileDescription", "Orbit")
        .compile()?;
    Ok(())
}
