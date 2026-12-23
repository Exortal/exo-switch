fn main() {
    // Listing the commands makes each one need a permission, so the dashboard
    // page gets only what `main.rs` grants it.
    let commands = tauri_build::AppManifest::new().commands(&["start_backend", "set_glass"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands))
        .expect("tauri build");
}
