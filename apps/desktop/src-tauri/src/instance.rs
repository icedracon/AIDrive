// One app per data folder. The first copy owns a named mutex derived from the
// folder and listens on a loopback port named, with a random token, in
// desktop.port; a second copy (a second double-click, the Start menu, the
// installer's `--quit`) sends its request there and exits.
// A mutex rather than a locked file: a program started from inside a
// packaged (MSIX) app sees its own redirected copy of %LOCALAPPDATA%, so a
// lock file there would not see the running app.
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
    time::Duration,
};

pub struct Primary {
    _mutex: crate::win::Mutex,
}

pub enum Instance {
    Primary(Primary),
    Secondary,
}

pub fn acquire(data: &Path) -> Result<Instance, String> {
    fs::create_dir_all(data).map_err(|e| format!("cannot create {}: {e}", data.display()))?;
    match crate::win::Mutex::create_new(&mutex_name(data))? {
        Some(mutex) => Ok(Instance::Primary(Primary { _mutex: mutex })),
        None => Ok(Instance::Secondary),
    }
}

// Kernel object names cannot hold backslashes; the folder is hashed (FNV-1a,
// case-insensitive like Windows paths).
fn mutex_name(data: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data.to_string_lossy().to_lowercase().bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(r"Local\AIDriveDesktop-{hash:016x}")
}

// Sends one request ("show" or "quit") and waits for the answer, which for
// "quit" comes once the services have stopped.
pub fn send(data: &Path, request: &str, timeout: Duration) -> Result<(), String> {
    let text = fs::read_to_string(data.join("desktop.port")).map_err(|e| e.to_string())?;
    let (port, token) = text
        .trim()
        .split_once(' ')
        .ok_or("desktop.port is malformed")?;
    let mut stream =
        TcpStream::connect(("127.0.0.1", port.parse::<u16>().map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{token} {request}").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    if reply.trim() == "ok" {
        Ok(())
    } else {
        Err(format!("unexpected reply {reply:?}"))
    }
}

// `handle` gets the request and a function that answers "ok"; it answers
// when the request is done, before the app exits for a "quit".
pub fn listen(
    data: &Path,
    handle: impl Fn(&str, &dyn Fn()) + Send + 'static,
) -> Result<(), String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = crate::win::random_hex(16)?;
    fs::write(data.join("desktop.port"), format!("{port} {token}")).map_err(|e| e.to_string())?;
    thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                let Ok(mut reader) = stream.try_clone().map(BufReader::new) else {
                    continue;
                };
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut parts = line.trim().splitn(2, ' ');
                if parts.next() != Some(token.as_str()) {
                    continue;
                }
                let request = parts.next().unwrap_or("").to_owned();
                let answer = || {
                    let mut stream = &stream;
                    let _ = writeln!(stream, "ok");
                    let _ = stream.flush();
                };
                handle(&request, &answer);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Instance, acquire, mutex_name};
    use std::path::Path;

    #[test]
    fn mutex_names_follow_the_folder_not_its_case() {
        assert_eq!(
            mutex_name(Path::new(r"C:\A\b")),
            mutex_name(Path::new(r"c:\a\B"))
        );
        assert_ne!(
            mutex_name(Path::new(r"C:\a")),
            mutex_name(Path::new(r"C:\b"))
        );
        let name = mutex_name(Path::new(r"C:\a"));
        assert!(name.starts_with(r"Local\AIDriveDesktop-"));
        assert!(!name.trim_start_matches(r"Local\").contains('\\'));
    }

    #[test]
    fn a_second_copy_is_secondary_until_the_first_ends() {
        let dir = std::env::temp_dir().join(format!("aidrive-instance-{}", std::process::id()));
        let first = acquire(&dir).unwrap();
        assert!(matches!(first, Instance::Primary(_)));
        assert!(matches!(acquire(&dir).unwrap(), Instance::Secondary));
        drop(first);
        assert!(matches!(acquire(&dir).unwrap(), Instance::Primary(_)));
        let _ = std::fs::remove_dir_all(dir);
    }
}
