// "Start AIDrive when I sign in to Windows": a value in the per-user Run key.
// The name is the product name, which is also the value Tauri's uninstaller
// removes, and the installer's checkbox writes the same value.
use crate::win;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "AIDrive";
pub const ARG: &str = "--autostart";

pub fn enabled() -> bool {
    win::user_value(RUN, NAME).is_some()
}

pub fn set(enable: bool) -> Result<(), String> {
    if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        win::set_user_value(RUN, NAME, &format!("\"{}\" {ARG}", exe.display()))
    } else {
        win::delete_user_value(RUN, NAME)
    }
    .map_err(|e| format!("cannot change the Windows sign-in setting: {e}"))
}
