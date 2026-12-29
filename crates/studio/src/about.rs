//! The About page is written as a small Markdown file (`apps/desktop/assets/about.md`), so its
//! words and links change without touching code. This reads the part of Markdown it uses.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// `# Title` (1) or `## Section` (2).
    Heading(u8, String),
    Text(String),
    /// `- [label](https://…)`
    Link {
        label: String,
        url: String,
    },
    /// `![what it shows](https://…)`
    Picture(String),
    /// `- text`
    Item(String),
}

/// What kind of place a link goes to, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    GitHub,
    LinkedIn,
    Web,
}

pub fn site(url: &str) -> Site {
    let host = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("");
    if host.ends_with("github.com") {
        Site::GitHub
    } else if host.ends_with("linkedin.com") {
        Site::LinkedIn
    } else {
        Site::Web
    }
}

/// The blocks of `md`, with `{version}` filled in. Lines of one paragraph are joined.
pub fn parse(md: &str, version: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Text(para.join(" ").replace("{version}", version)));
            para.clear();
        }
    };
    for line in md.lines().map(str::trim) {
        let heading = line.strip_prefix("## ").map(|t| (2, t)).or_else(|| line.strip_prefix("# ").map(|t| (1, t)));
        if line.is_empty() {
            flush(&mut para, &mut out);
        } else if let Some((level, text)) = heading {
            flush(&mut para, &mut out);
            out.push(Block::Heading(level, text.to_string()));
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            flush(&mut para, &mut out);
            out.push(link(item).unwrap_or_else(|| Block::Item(item.to_string())));
        } else if let Some(url) = picture(line) {
            flush(&mut para, &mut out);
            out.push(Block::Picture(url));
        } else {
            para.push(line);
        }
    }
    flush(&mut para, &mut out);
    out
}

fn link(item: &str) -> Option<Block> {
    let rest = item.strip_prefix('[')?;
    let (label, rest) = rest.split_once("](")?;
    let url = rest.strip_suffix(')')?;
    (url.starts_with("https://") || url.starts_with("http://"))
        .then(|| Block::Link { label: label.to_string(), url: url.to_string() })
}

fn picture(line: &str) -> Option<String> {
    let (_, url) = line.strip_prefix("![")?.split_once("](")?;
    let url = url.strip_suffix(')')?;
    url.starts_with("https://").then(|| url.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
}

fn picture_kind(bytes: &[u8]) -> Option<PictureKind> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(PictureKind::Png)
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(PictureKind::Jpeg)
    } else {
        None
    }
}

/// The picture at `url`, or none when it cannot be had (offline, not found, not a picture): the
/// page is complete without it. Uses the system's `curl` (part of macOS and Windows), since a web
/// client of our own would add more to the app than this one picture is worth.
pub async fn fetch_picture(url: &str) -> Option<(PictureKind, Vec<u8>)> {
    if !url.starts_with("https://") {
        return None;
    }
    let mut cmd = tokio::process::Command::new("curl");
    cmd.args(["-fsSL", "--proto", "=https", "--max-time", "15", "--max-filesize", "2000000", "--url", url])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // CREATE_NO_WINDOW: no console window flashes up.
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    picture_kind(&out.stdout).map(|k| (k, out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_read_as_written() {
        let md = "# Orbit\n\nVersion {version}\n\nOne line\nand the next.\n\n## Made by\n\n- [GitHub](https://github.com/me)\n- [Site](https://me.example/)\n- plain\n- [bad](javascript:x)\n";
        assert_eq!(
            parse(md, "0.2.0"),
            [
                Block::Heading(1, "Orbit".into()),
                Block::Text("Version 0.2.0".into()),
                Block::Text("One line and the next.".into()),
                Block::Heading(2, "Made by".into()),
                Block::Link { label: "GitHub".into(), url: "https://github.com/me".into() },
                Block::Link { label: "Site".into(), url: "https://me.example/".into() },
                Block::Item("plain".into()),
                Block::Item("[bad](javascript:x)".into()),
            ]
        );
    }

    #[test]
    fn a_picture_is_a_link_not_a_file() {
        let md = "![Photo](https://example.com/me.png?size=192)\n\n![x](http://example.com/a.png)\n";
        assert_eq!(
            parse(md, ""),
            [
                Block::Picture("https://example.com/me.png?size=192".into()),
                Block::Text("![x](http://example.com/a.png)".into()),
            ]
        );
    }

    #[test]
    fn only_png_and_jpeg_are_shown() {
        assert_eq!(picture_kind(b"\x89PNG\r\n\x1a\nrest"), Some(PictureKind::Png));
        assert_eq!(picture_kind(b"\xff\xd8\xff\xe0rest"), Some(PictureKind::Jpeg));
        assert_eq!(picture_kind(b"<html>"), None);
        assert_eq!(picture_kind(b""), None);
    }

    /// Offline, or an address that is not https: no picture, and no error to handle.
    #[tokio::test]
    async fn without_a_connection_there_is_no_picture() {
        assert_eq!(fetch_picture("https://127.0.0.1:9/me.png").await, None);
        assert_eq!(fetch_picture("file:///etc/hosts").await, None);
    }

    #[test]
    fn links_get_the_icon_of_their_site() {
        assert_eq!(site("https://github.com/Muhammad-Sharif-Ullah"), Site::GitHub);
        assert_eq!(site("https://www.linkedin.com/in/md-sharif-ullah/"), Site::LinkedIn);
        assert_eq!(site("https://sharifullah.me/"), Site::Web);
        assert_eq!(site("https://example.com/github.com"), Site::Web);
    }
}
