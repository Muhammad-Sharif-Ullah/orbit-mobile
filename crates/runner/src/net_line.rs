//! `ORBIT_NET {"method":"POST","url":"…","status":401,"ms":182}`: how an app tells of an API
//! call, in its normal log.
//!
//! What is not one of the known fields, and the part of the address after `?`, is dropped here,
//! before anything is written: both can hold what nobody meant to save.

use serde_json::Value;

const MARK: &str = "ORBIT_NET";

/// One API call as the app told it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Call {
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub ms: Option<u64>,
    pub sent: Option<u64>,
    pub received: Option<u64>,
    pub error: Option<String>,
}

/// What a line with the mark becomes.
#[derive(Debug, PartialEq)]
pub(crate) struct NetLine {
    /// To write instead of the line.
    pub text: String,
    /// `None`: not readable.
    pub call: Option<Call>,
    /// How the object stands at the end of the line, when it was cut there.
    pub open: Option<Open>,
}

/// Where a JSON object was cut.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Open {
    depth: u32,
    in_text: bool,
    escaped: bool,
}

impl Open {
    /// Read on; how the object stands at the end of `text`, unless it is over.
    pub fn read(mut self, text: &str) -> Option<Open> {
        let mut rest = text;
        if self.depth == 0 {
            rest = rest.trim_start();
            if rest.is_empty() {
                return Some(self);
            }
            if !rest.starts_with('{') {
                return None;
            }
        }
        for c in rest.bytes() {
            match c {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.in_text => self.escaped = true,
                b'"' => self.in_text = !self.in_text,
                b'{' if !self.in_text => self.depth = self.depth.saturating_add(1),
                b'}' if !self.in_text => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        return None;
                    }
                }
                _ => {}
            }
        }
        Some(self)
    }
}

/// `None`: an ordinary line.
pub(crate) fn read(line: &str) -> Option<NetLine> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (at, _) = line.match_indices(MARK).find(|(at, _)| {
        let (before, after) = (&line[..*at], &line[at + MARK.len()..]);
        !before.ends_with(word) && !after.starts_with(word)
    })?;
    let (before, object) = (&line[..at], &line[at + MARK.len()..]);
    let call = parse(object);
    let said = call.as_ref().map_or_else(|| "(not readable)".to_string(), Call::json);
    Some(NetLine { text: format!("{before}{MARK} {said}"), call, open: Open::default().read(object) })
}

fn parse(object: &str) -> Option<Call> {
    let first = serde_json::Deserializer::from_str(object).into_iter::<Value>().next()?.ok()?;
    let text = |key: &str| first.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
    // Some languages write whole numbers as 12.0.
    let number = |key: &str| {
        let n = first.get(key)?.as_f64()?.round();
        (n >= 0.0).then_some(n as u64)
    };
    Some(Call {
        method: text("method")?.to_uppercase(),
        url: address(text("url")?),
        status: number("status").and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0),
        ms: number("ms"),
        sent: number("sent"),
        received: number("received"),
        error: text("error").map(clean),
    })
}

impl Call {
    fn json(&self) -> String {
        let mut out = format!(r#"{{"method":{},"url":{}"#, quoted(&self.method), quoted(&self.url));
        let status = self.status.map(u64::from);
        for (key, n) in [("status", status), ("ms", self.ms), ("sent", self.sent), ("received", self.received)] {
            if let Some(n) = n {
                out.push_str(&format!(r#","{key}":{n}"#));
            }
        }
        if let Some(e) = &self.error {
            out.push_str(&format!(r#","error":{}"#, quoted(e)));
        }
        out.push('}');
        out
    }
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

/// An address without its user, its query and its fragment.
fn address(url: &str) -> String {
    let url = plain(url);
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let end = rest.find('/').unwrap_or(rest.len());
    let host = rest[..end].rfind('@').map_or(0, |at| at + 1);
    format!("{scheme}://{}", &rest[host..])
}

/// `\/`, as some loggers write a `/`.
fn plain(text: &str) -> String {
    let mut text = text.to_string();
    while text.contains("\\/") {
        text = text.replace("\\/", "/");
    }
    text
}

/// A text with every address in it cleaned.
fn clean(text: &str) -> String {
    let text = plain(text);
    let is_address = |w: &str| w.contains("://") || w.split_once('?').is_some_and(|(path, _)| path.contains('/'));
    let word = |w: &str| if is_address(w) { address(w) } else { w.to_string() };
    text.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(line: &str) -> Call {
        read(line).expect("has the mark").call.expect("readable")
    }

    #[test]
    fn a_call_is_read_and_written_again_with_what_is_known() {
        let line = r#"flutter: ORBIT_NET {"method":"post","url":"https://api.example.com/login","status":401,"ms":182,"body":"hunter2"}"#;
        let got = read(line).unwrap();
        let want = Call {
            method: "POST".into(),
            url: "https://api.example.com/login".into(),
            status: Some(401),
            ms: Some(182),
            ..Default::default()
        };
        assert_eq!(got.call, Some(want));
        assert_eq!(
            got.text,
            r#"flutter: ORBIT_NET {"method":"POST","url":"https://api.example.com/login","status":401,"ms":182}"#
        );
        assert_eq!(got.open, None);
    }

    #[test]
    fn the_optional_fields_are_kept() {
        let c =
            call(r#"ORBIT_NET {"method":"GET","url":"/a","ms":12.6,"sent":10,"received":2048,"error":"timed out"}"#);
        assert_eq!((c.status, c.ms, c.sent, c.received), (None, Some(13), Some(10), Some(2048)));
        assert_eq!(c.error.as_deref(), Some("timed out"));
        let null = call(r#"ORBIT_NET {"method":"GET","url":"/a","status":null,"ms":null,"error":null}"#);
        assert_eq!((null.status, null.ms, null.error), (None, None, None));
        // No answer came.
        assert_eq!(call(r#"ORBIT_NET {"method":"GET","url":"/a","status":0}"#).status, None);
    }

    #[test]
    fn what_is_secret_in_an_address_is_dropped() {
        for url in [
            "https://me:pw@h.example/a?t=1",
            "https://h.example/a#t=1",
            "https://h.example/a?x=1#y",
            "https://h.example/a?b=http://c/d",
        ] {
            let line = format!(r#"ORBIT_NET {{"method":"GET","url":"{url}"}}"#);
            assert_eq!(call(&line).url, "https://h.example/a", "{url}");
        }
        assert_eq!(
            call(r#"ORBIT_NET {"method":"GET","url":"https://h.example/a/@me"}"#).url,
            "https://h.example/a/@me"
        );
        assert_eq!(call(r#"ORBIT_NET {"method":"GET","url":"/login?user=me"}"#).url, "/login");
    }

    /// `org.json` on Android writes each `/` as `\/`; some loggers put a `\` before that again.
    #[test]
    fn escaped_slashes_hide_nothing_from_the_cleaning() {
        for url in [r"https:\/\/me:pw@h.example\/a?t=1", r"https:\\/\\/me:pw@h.example\\/a?t=1"] {
            let line = format!(r#"ORBIT_NET {{"method":"GET","url":"{url}","error":"at {url} x"}}"#);
            let c = call(&line);
            assert_eq!(c.url, "https://h.example/a", "{url}");
            assert_eq!(c.error.as_deref(), Some("at https://h.example/a x"), "{url}");
        }
    }

    #[test]
    fn an_address_inside_the_error_is_cleaned_too() {
        let c = call(
            r#"ORBIT_NET {"method":"GET","url":"/a","error":"no route to https://me:pw@h.example/a?t=1, uri=/a?t=2 (errno 7)"}"#,
        );
        let e = c.error.unwrap();
        assert!(!e.contains("t=1") && !e.contains("t=2") && !e.contains("pw"), "{e}");
        assert!(e.starts_with("no route to https://h.example/a") && e.ends_with("(errno 7)"), "{e}");
    }

    #[test]
    fn unreadable_ones_say_so_and_nothing_else() {
        for rest in [
            r#"{"method":"GET","url":"#,
            r#"{"method":"GET"}"#,
            r#"{"url":"https://h/a?t=1"}"#,
            r#"{"method":"GET","url":7}"#,
            r#"{method:GET,url:/a?token=1}"#,
            "token=1",
            "",
        ] {
            let got = read(&format!("flutter: ORBIT_NET {rest}")).unwrap();
            assert_eq!((got.text.as_str(), got.call), ("flutter: ORBIT_NET (not readable)", None), "{rest}");
        }
        assert_eq!(read("MY_ORBIT_NETWORK=1"), None);
        assert_eq!(read("hello"), None);
    }

    #[test]
    fn a_cut_object_is_open_until_its_end() {
        let open = |t: &str| read(t).unwrap().open;
        let cut = open(r#"ORBIT_NET {"method":"GET","url":"https://h/a?x={"#).unwrap();
        let cut = cut.read(r#"}&token=hunt"#).unwrap();
        assert_eq!(cut.read(r#"er2\"","status":200}"#), None);
        // Cut before the object began.
        let cut = open("ORBIT_NET").unwrap();
        assert!(cut.read(r#"{"method":"GET","#).is_some());
        assert_eq!(cut.read("something else"), None);
        assert_eq!(open(r#"ORBIT_NET {"method":"GET"}"#), None);
        assert_eq!(open("ORBIT_NET is set up"), None);
    }

    #[test]
    fn a_strange_line_is_never_a_problem() {
        for line in ["ORBIT_NET {\"méthode\":\"é", "ORBIT_NET ]}", "ORBIT_NET {}}}{", "éORBIT_NET{\"", "ORBIT_NETé"]
        {
            let _ = read(line);
        }
        let deep = format!("ORBIT_NET {}", "{\"a\":".repeat(100_000));
        assert!(read(&deep).unwrap().call.is_none());
    }
}
