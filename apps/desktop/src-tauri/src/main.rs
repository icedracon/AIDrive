#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    aidrive_desktop::run(
        tauri::generate_context!(),
        std::sync::Arc::new(aidrive_desktop::extension::NoExtension),
    );
}
