mod commands;
mod opx_connect;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let config_dir = app.path().app_config_dir()?;
            std::fs::create_dir_all(&config_dir)?;
            app.manage(commands::AppState::new(config_dir));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_opx_connect_info,
            commands::select_opx_connect,
            commands::list_servers,
            commands::get_manager_status,
            commands::connect_server,
            commands::disconnect_server,
            commands::list_directory,
            commands::stat_remote_file,
            commands::read_text_file,
            commands::upload_file,
            commands::download_file,
            commands::managed_storage_operation,
            commands::create_directory,
            commands::delete_remote_entry,
            commands::rename_remote_entry
        ])
        .run(tauri::generate_context!())
        .expect("error while running OPX Files");
}
