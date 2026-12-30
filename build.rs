fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    #[cfg(windows)]
    {
        // Use the same package metadata as the desktop shell, health endpoint,
        // and installer. A portable executable must identify its own version.
        tauri_winres::WindowsResource::new()
            .set("ProductName", "Exo Switch")
            .set("FileDescription", "Exo Switch router")
            .set("OriginalFilename", "exo-switch.exe")
            .set_icon("assets/icon.ico")
            .compile()
            .expect("embed Windows version and icon");
    }
}
