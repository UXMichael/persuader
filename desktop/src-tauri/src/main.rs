//! persuader's desktop app: a Tauri window around the web frontend in
//! `desktop/src`. So far it manages the config files; the agent itself will be
//! driven as a separate `persuader --acp` process.

// No console window behind the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;

fn main() {
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            config::load_config,
            config::save_config
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("could not start persuader desktop: {error}");
        std::process::exit(1);
    }
}
