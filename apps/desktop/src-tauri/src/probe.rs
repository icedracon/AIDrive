// Health probes and the few local HTTP calls, written against raw sockets so
// the app needs neither an HTTP client nor a PostgreSQL driver.
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    time::Duration,
};

fn connect(port: u16, read_timeout: Duration) -> Option<TcpStream> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
    stream.set_read_timeout(Some(read_timeout)).ok()?;
    stream.set_write_timeout(Some(read_timeout)).ok()?;
    Some(stream)
}

pub fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

// HTTP/1.0 so the reply is never chunked: status and body, or None when
// nothing answered.
pub fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Option<(u16, String)> {
    let mut stream = connect(port, Duration::from_secs(6))?;
    let mut request = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(body.unwrap_or(""));
    stream.write_all(request.as_bytes()).ok()?;
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned())?;
    Some((status, body))
}

// A PostgreSQL startup message: a server that can take connections asks for
// a password ('R'); one that is starting, stopping or recovering answers with
// an error ('E') that says so. No password is sent: the whole reply is read
// and the connection half-closed, so the server sees an orderly end during
// authentication, which it does not log (a reset would be logged every poll).
pub fn postgres(port: u16) -> Result<(), String> {
    let mut stream = connect(port, Duration::from_secs(3))
        .ok_or_else(|| format!("PostgreSQL is not accepting connections on port {port}"))?;
    let mut body = 196_608u32.to_be_bytes().to_vec();
    for part in ["user", "postgres", "database", "postgres", ""] {
        body.extend(part.as_bytes());
        body.push(0);
    }
    let mut message = ((body.len() + 4) as u32).to_be_bytes().to_vec();
    message.extend(body);
    stream
        .write_all(&message)
        .map_err(|_| "PostgreSQL closed the connection".to_owned())?;
    let mut head = [0u8; 5];
    stream
        .read_exact(&mut head)
        .map_err(|_| "PostgreSQL did not answer".to_owned())?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut rest = vec![0u8; len.saturating_sub(4).min(4096)];
    let complete = stream.read_exact(&mut rest).is_ok();
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.read(&mut [0u8; 64]);
    match head[0] {
        b'R' if complete => Ok(()),
        b'E' => {
            Err(error_message(&rest).unwrap_or_else(|| "PostgreSQL refused the connection".into()))
        }
        _ => Err(format!("port {port} is not answered by PostgreSQL")),
    }
}

fn error_message(fields: &[u8]) -> Option<String> {
    fields
        .split(|b| *b == 0)
        .find(|f| f.first() == Some(&b'M'))
        .map(|f| format!("PostgreSQL: {}", String::from_utf8_lossy(&f[1..])))
}

pub fn api_ready(port: u16) -> Result<(), String> {
    let Some((status, body)) = http(port, "GET", "/readyz", &[], None) else {
        return Err(format!("the AIDrive API is not answering on port {port}"));
    };
    if status == 200 {
        return Ok(());
    }
    let failed: Vec<String> = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("checks").cloned())
        .and_then(|c| c.as_object().cloned())
        .map(|checks| {
            checks
                .into_iter()
                .filter(|(_, v)| v != "ok" && v != "skipped")
                .map(|(k, v)| format!("{k} {}", v.as_str().unwrap_or("?")))
                .collect()
        })
        .unwrap_or_default();
    if failed.is_empty() {
        Err(format!("the AIDrive API is not ready (HTTP {status})"))
    } else {
        Err(format!(
            "the AIDrive API is not ready: {}",
            failed.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::error_message;

    #[test]
    fn reads_the_message_field_of_an_error_response() {
        let fields = b"SFATAL\0VFATAL\0C57P03\0Mthe database system is starting up\0\0";
        assert_eq!(
            error_message(fields).as_deref(),
            Some("PostgreSQL: the database system is starting up")
        );
        assert_eq!(error_message(b"SFATAL\0\0"), None);
    }
}
