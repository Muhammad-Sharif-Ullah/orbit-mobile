//! Reading what a program prints, line by line.

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// Lines of a program that may write anything: what is not UTF-8 is replaced, not an error.
#[derive(Debug)]
pub struct Lines<R> {
    from: BufReader<R>,
    line: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub fn new(from: R) -> Self {
        Self { from: BufReader::new(from), line: Vec::new() }
    }

    /// The next line without its end; `None` when there are no more. May be dropped and called
    /// again: what was read of a line is kept.
    pub async fn next(&mut self) -> Option<String> {
        let read = self.from.read_until(b'\n', &mut self.line).await;
        if read.is_err() || self.line.is_empty() {
            return None;
        }
        let line = String::from_utf8_lossy(&self.line).trim_end_matches(['\n', '\r']).to_string();
        self.line.clear();
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn half_a_line_is_kept_and_odd_bytes_are_no_error() {
        use tokio::io::AsyncWriteExt;
        let (mut w, r) = tokio::io::duplex(64);
        let mut lines = Lines::new(r);
        w.write_all(b"one\r\ntw").await.unwrap();
        assert_eq!(lines.next().await.as_deref(), Some("one"));
        let short = std::time::Duration::from_millis(20);
        assert!(tokio::time::timeout(short, lines.next()).await.is_err());
        w.write_all(b"o \xff\n\nlast").await.unwrap();
        drop(w);
        assert_eq!(lines.next().await.as_deref(), Some("two \u{fffd}"));
        assert_eq!(lines.next().await.as_deref(), Some(""));
        assert_eq!(lines.next().await.as_deref(), Some("last"));
        assert_eq!(lines.next().await, None);
    }
}
