#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "legacy-ui")]
mod commands;
mod config;
mod database;
#[cfg(test)]
mod engine_tests;
mod file_cache;
mod inspect;
mod inspect_similarity;
mod merge;
mod model;
#[cfg(feature = "cpui-ui")]
mod native_ui;
#[cfg(test)]
mod performance_tests;
mod pg_import;
mod scan;
#[cfg(feature = "legacy-ui")]
mod updater;

#[cfg(not(any(feature = "legacy-ui", feature = "cpui-ui")))]
compile_error!("Enable legacy-ui or cpui-ui");

fn main() {
    #[cfg(feature = "cpui-ui")]
    native_ui::run().expect("无法启动 SheetForge");
    #[cfg(all(feature = "legacy-ui", not(feature = "cpui-ui")))]
    run_legacy();
}

#[cfg(feature = "legacy-ui")]
#[cfg_attr(feature = "cpui-ui", allow(dead_code))]
fn run_legacy() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(std::sync::Mutex::new(commands::AppState {
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }))
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::get_plan,
            commands::path_exists,
            commands::get_log_path,
            commands::get_database_profiles,
            commands::save_database_profile,
            commands::delete_database_profile,
            commands::test_database_connection,
            commands::save_text_file,
            commands::scan_folder,
            commands::scan_files,
            commands::reload_table,
            commands::reload_group,
            commands::preview_source,
            commands::preview_merged,
            commands::run_preflight,
            commands::start_merge,
            commands::start_database_import,
            commands::cancel_merge,
            commands::save_scheme,
            commands::open_scheme,
            updater::check_update,
            updater::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
