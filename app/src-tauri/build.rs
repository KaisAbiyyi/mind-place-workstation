fn main() {
    // Listing the commands makes every one of them need an explicit permission, so the window
    // can call only what a capability grants it (see `capabilities/`).
    let commands = &[
        "app_state",
        "choose_folder",
        "start_workstation",
        "operator_credential",
        "pick_project_folder",
        "change_home",
    ];
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("failed to run the Tauri build script");
}
