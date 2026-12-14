// Windows gives a console program a new, visible console window when its
// parent has no console (the detached watcher, a hook started by a desktop
// app), so children of such a process start with CREATE_NO_WINDOW. A process
// that has a console window (a terminal) keeps sharing it: CREATE_NO_WINDOW
// would give the child a hidden console of its own, and what it prints to the
// inherited console would not reach the terminal.
use std::{ffi::OsStr, process::Command};

#[cfg(windows)]
#[cfg_attr(not(feature = "embedded-db"), allow(dead_code))]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    use std::os::windows::process::CommandExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new(program);
    // SAFETY: no arguments; returns this process's console window or null.
    if unsafe { GetConsoleWindow() }.is_null() {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(not(windows))]
#[cfg_attr(not(feature = "embedded-db"), allow(dead_code))]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

/// A child whose standard streams are all redirected: on Windows always in a
/// hidden console of its own, so a terminal's Ctrl+C does not reach it either.
pub fn hidden(program: impl AsRef<OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    #[test]
    fn every_child_process_is_started_through_command() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let pattern = ["Command", "::new("].concat();
        let offenders: Vec<String> = fs::read_dir(&src)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "rs"))
            .filter(|p| !p.ends_with("console.rs"))
            .filter(|p| fs::read_to_string(p).unwrap().contains(&pattern))
            .map(|p| p.display().to_string())
            .collect();
        assert!(
            offenders.is_empty(),
            "start child processes with crate::console::command: {offenders:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_child_without_a_window_still_returns_its_output() {
        let out = super::command("cmd")
            .args(["/C", "echo", "ok"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
    }
}
