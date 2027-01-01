//! Gives `rustystudio.exe` its icon and what Windows shows in its properties. The version and the
//! rest of the texts come from `Cargo.toml`.

use std::io;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let is_windows = std::env::var_os("CARGO_CFG_TARGET_OS").is_some_and(|os| os == "windows");
    // The tools for this only exist where Windows programs are built on Windows.
    if is_windows && cfg!(windows) {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "RustyStudio")
            .set("FileDescription", "RustyStudio")
            .set("LegalCopyright", "GNU General Public License, version 3")
            .compile()?;
    }
    Ok(())
}
