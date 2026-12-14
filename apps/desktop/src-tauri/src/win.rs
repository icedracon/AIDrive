// The few Win32 calls the app needs, declared by hand instead of pulling in a
// bindings crate: a kill-on-close job for the services, the system RNG, and
// the per-user Run key.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::{
    ffi::{OsStr, c_void},
    io,
    os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt},
    process::{Child, Command},
    sync::OnceLock,
};

type HANDLE = *mut c_void;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
const REG_SZ: u32 = 1;
const RRF_RT_REG_SZ: u32 = 2;
const ERROR_FILE_NOT_FOUND: i32 = 2;

#[repr(C)]
struct BasicLimit {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
struct ExtendedLimit {
    basic: BasicLimit,
    io_counters: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attributes: *mut c_void, initial_owner: i32, name: *const u16) -> HANDLE;
    fn SetErrorMode(mode: u32) -> u32;
    fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn GetLastError() -> u32;
    fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(job: HANDLE, class: i32, info: *mut c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHQueryUserNotificationState(state: *mut i32) -> i32;
    fn IsUserAnAdmin() -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(window: HANDLE, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegSetKeyValueW(
        key: isize,
        subkey: *const u16,
        value: *const u16,
        kind: u32,
        data: *const c_void,
        len: u32,
    ) -> i32;
    fn RegGetValueW(
        key: isize,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        len: *mut u32,
    ) -> i32;
    fn RegDeleteKeyValueW(key: isize, subkey: *const u16, value: *const u16) -> i32;
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

// Every service runs inside one job that is closed when this process ends,
// however it ends, so a crashed or killed app never leaves PostgreSQL or the
// API running without a supervisor.
fn job() -> Option<HANDLE> {
    static JOB: OnceLock<usize> = OnceLock::new();
    let handle = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: ExtendedLimit = std::mem::zeroed();
        info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            (&mut info as *mut ExtendedLimit).cast(),
            std::mem::size_of::<ExtendedLimit>() as u32,
        );
        if ok == 0 { 0 } else { job as usize }
    });
    (handle != 0).then_some(handle as HANDLE)
}

// Started suspended and resumed only once it is in the job, so the processes
// PostgreSQL starts in its first milliseconds are in the job too.
/// Every child process the app starts begins here. The app has no console,
/// so a console program it starts (PostgreSQL, the API, psql, the migration
/// tool) would get a visible console window of its own; CREATE_NO_WINDOW
/// keeps it hidden. A test checks that nothing else creates a Command.
pub fn hidden(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub fn spawn_in_job(command: &mut Command) -> io::Result<Child> {
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let child = command.spawn()?;
    let process = child.as_raw_handle() as HANDLE;
    let assigned = job().is_some_and(|j| unsafe { AssignProcessToJobObject(j, process) } != 0);
    unsafe { NtResumeProcess(process) };
    if !assigned {
        eprintln!(
            "warning: service process {} is not in the app's job",
            child.id()
        );
    }
    Ok(child)
}

pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!("the system random generator failed ({status:#x})"));
    }
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn user_value(subkey: &str, name: &str) -> Option<String> {
    reg_value(HKEY_CURRENT_USER, subkey, name)
}

// HKLM, as a 64-bit program sees it.
pub fn machine_value(subkey: &str, name: &str) -> Option<String> {
    reg_value(HKEY_LOCAL_MACHINE, subkey, name)
}

fn reg_value(root: isize, subkey: &str, name: &str) -> Option<String> {
    let (subkey, name) = (wide(subkey), wide(name));
    let mut len = 0u32;
    let mut kind = 0u32;
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            &mut kind,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if status != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

pub fn set_user_value(subkey: &str, name: &str, value: &str) -> io::Result<()> {
    let (subkey, name, data) = (wide(subkey), wide(name), wide(value));
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status))
    }
}

pub fn delete_user_value(subkey: &str, name: &str) -> io::Result<()> {
    let (subkey, name) = (wide(subkey), wide(name));
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey.as_ptr(), name.as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        status => Err(io::Error::from_raw_os_error(status)),
    }
}

// No Windows error dialogs from this process or the services it starts
// (they inherit the mode): a program missing a DLL then fails at once with
// STATUS_DLL_NOT_FOUND, which the tray can name, instead of waiting on a
// dialog nobody sees because the service has no window.
pub fn no_error_dialogs() {
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
}

// Started "as administrator" (elevated). PostgreSQL refuses to run so.
pub fn elevated() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

// The 8.3 form of an existing path (every part plain ASCII where Windows
// keeps short names), or None when Windows has none to give.
pub fn short_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let long = wide(path.as_os_str());
    let len = unsafe { GetShortPathNameW(long.as_ptr(), std::ptr::null_mut(), 0) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let got = unsafe { GetShortPathNameW(long.as_ptr(), buf.as_mut_ptr(), len) };
    if got == 0 || got >= len {
        return None;
    }
    buf.truncate(got as usize);
    Some(std::ffi::OsString::from_wide(&buf).into())
}

// For errors before any window exists.
pub fn error_box(text: &str) {
    const MB_ICONERROR: u32 = 0x10;
    let (text, caption) = (wide(text), wide(crate::brand::name()));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        )
    };
}

// What Windows itself uses to hold back notifications: a full-screen app or
// game (busy, D3D full screen, a full-screen Store app) or presentation mode.
pub fn fullscreen_in_front() -> bool {
    let mut state = 0i32;
    let ok = unsafe { SHQueryUserNotificationState(&mut state) } == 0;
    ok && matches!(state, 2 | 3 | 4 | 7)
}

// A named mutex held for the life of the process; Windows releases it when
// the process ends, however it ends.
pub struct Mutex(usize);

impl Mutex {
    // None when another process already holds the name.
    pub fn create_new(name: &str) -> Result<Option<Mutex>, String> {
        const ERROR_ALREADY_EXISTS: u32 = 183;
        let name = wide(name);
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if handle.is_null() {
            return Err(format!(
                "cannot create the single-instance mutex ({})",
                io::Error::last_os_error()
            ));
        }
        if existed {
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Mutex(handle as usize)))
    }
}

impl Drop for Mutex {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    // A child created any other way than `hidden` would open a console
    // window on the owner's screen.
    #[test]
    fn every_child_process_starts_hidden() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let pattern = ["Command", "::new("].concat();
        let mut offenders = Vec::new();
        for entry in fs::read_dir(&src).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            let allowed = usize::from(name == "win.rs");
            if text.matches(&pattern).count() > allowed {
                offenders.push(name);
            }
        }
        assert!(offenders.is_empty(), "use win::hidden in {offenders:?}");
    }

    #[test]
    fn hidden_children_get_no_window() {
        // A console program started this way runs and exits without a window.
        let mut c = super::hidden("cmd.exe");
        let status = c.args(["/c", "exit", "0"]).status().unwrap();
        assert!(status.success());
    }
}
