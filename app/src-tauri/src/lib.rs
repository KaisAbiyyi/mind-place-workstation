#![forbid(unsafe_code)]

//! Thin Tauri 2 desktop shell library for Mind Place Workstation.

/// Starts the empty Tauri 2 shell application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running Mind Place Workstation Tauri shell");
}
