//! A minimal HTTP/1.1 GET client for the helper (no TLS, `Connection: close`): on 127.0.0.1 for
//! simulators, on the device's CoreDevice tunnel address for real devices.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Percent-encode a query value (everything but unreserved characters).
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Both addresses are on this Mac or its cable: one that does not connect at once is gone (the
/// old address of a replugged device may swallow packets instead of refusing them).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// GET `path` and return the status code and body.
pub async fn get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<(u16, String), String> {
    let exchange = async {
        let mut s = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| format!("no connection within {CONNECT_TIMEOUT:?}"))?
            .map_err(|e| e.to_string())?;
        let host_header = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
        let req = format!("GET {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
        parse_response(&buf)
    };
    tokio::time::timeout(timeout, exchange).await.unwrap_or_else(|_| Err(format!("no answer within {timeout:?}")))
}

pub fn parse_response(buf: &[u8]) -> Result<(u16, String), String> {
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("the answer has no HTTP header")?;
    let head = String::from_utf8_lossy(&buf[..split]);
    let code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| format!("bad status line in {head:?}"))?;
    Ok((code, String::from_utf8_lossy(&buf[split + 4..]).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_values() {
        assert_eq!(enc("com.apple.Preferences"), "com.apple.Preferences");
        assert_eq!(enc("a+b/c="), "a%2Bb%2Fc%3D");
        assert_eq!(enc("é"), "%C3%A9");
    }

    #[test]
    fn parses_responses() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nA: b\r\n\r\nhello").unwrap(), (200, "hello".into()));
        assert_eq!(parse_response(b"HTTP/1.1 500 Error\r\n\r\nno").unwrap(), (500, "no".into()));
        assert!(parse_response(b"garbage").is_err());
    }

    #[tokio::test]
    async fn talks_to_a_server() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut b = [0u8; 256];
            let n = c.read(&mut b).await.unwrap();
            assert!(String::from_utf8_lossy(&b[..n]).starts_with("GET /ping HTTP/1.1"));
            c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npong").await.unwrap();
        });
        assert_eq!(get("127.0.0.1", port, "/ping", Duration::from_secs(2)).await.unwrap(), (200, "pong".into()));
        // Nothing listening.
        assert!(get("127.0.0.1", 1, "/ping", Duration::from_secs(2)).await.is_err());
    }
}
