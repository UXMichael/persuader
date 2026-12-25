//! persuader's desktop app: a Tauri window around the web frontend in
//! `desktop/src`. It manages the config files and runs the agent as a separate
//! `persuader --acp` process.

// No console window behind the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod boards;
mod config;
mod extensions;
mod library;
mod llm;
mod review;
mod settings;
mod terminal;
mod usage;
mod worktrees;

/// Keeps the window on the app's own pages. Model output can contain links;
/// a foreign page must never load where the app's commands are available.
fn stay_in_app<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("stay-in-app")
        .on_navigation(|_, url| is_app_url(url))
        .build()
}

fn is_app_url(url: &tauri::Url) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", _) | ("http" | "https", Some("tauri.localhost")) => true,
        // The Vite server of `tauri dev`.
        ("http", Some("localhost")) => cfg!(debug_assertions) && url.port() == Some(1420),
        _ => false,
    }
}

fn main() {
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(stay_in_app())
        .manage(agent::AgentState::default())
        .manage(library::Metadata::default())
        .manage(settings::Writing::default())
        .manage(terminal::Terminals::default())
        .invoke_handler(tauri::generate_handler![
            agent::add_files,
            agent::answer_permission,
            agent::cancel_prompt,
            agent::chat_files,
            agent::delete_session,
            agent::drop_files,
            agent::knowledge,
            agent::last_change,
            agent::list_sessions,
            agent::project_files,
            agent::send_prompt,
            agent::set_mode,
            agent::set_model,
            agent::set_profile,
            agent::start_agent,
            agent::stop_agent,
            agent::stop_agents,
            agent::undo_change,
            boards::board_worktree,
            boards::change_board,
            boards::create_board,
            boards::delete_board,
            boards::move_board,
            boards::list_boards,
            config::load_config,
            config::save_config,
            extensions::allow_extension,
            extensions::install_extension,
            extensions::list_extensions,
            extensions::remove_extension,
            extensions::turn_off_extension,
            library::delete_model,
            library::delete_profile,
            library::library_models,
            library::load_library,
            library::save_model,
            library::save_profile,
            llm::list_models,
            llm::list_providers,
            review::review_message,
            settings::change_settings,
            settings::load_settings,
            terminal::acknowledge_terminal,
            terminal::close_terminal,
            terminal::open_terminal,
            terminal::resize_terminal,
            terminal::write_terminal,
            usage::usage_overview,
            worktrees::create_worktree,
            worktrees::list_worktrees,
            worktrees::merge_worktree,
            worktrees::remove_worktree,
            worktrees::worktree_state
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("could not start persuader desktop: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_pages_are_no_app_pages() {
        let is_app = |url: &str| is_app_url(&url.parse().unwrap());
        assert!(is_app("tauri://localhost/") && is_app("http://tauri.localhost/index.html"));
        for url in [
            "https://example.com/",
            "http://localhost:8080/",
            "file:///c:/x.html",
        ] {
            assert!(!is_app(url), "{url}");
        }
    }
}
