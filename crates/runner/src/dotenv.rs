//! A `.env` file next to the flows: `NAME=value` lines for `${NAME}`, so passwords live in one
//! file that is not shared, instead of in every flow. Looked for in the flow's folder, then in
//! the folders above it; the nearest one wins.

use std::path::{Path, PathBuf};

/// How many folders above the flow's own are searched.
const UP: usize = 4;

/// The `.env` nearest to `flow` (a flow file), if there is one.
pub fn find(flow: &Path) -> Option<PathBuf> {
    flow.ancestors().skip(1).take(UP + 1).map(|d| d.join(".env")).find(|p| p.is_file())
}

/// `NAME=value` pairs. Blank lines and `#` comments are skipped; `export ` and an `ORBIT_`
/// prefix are dropped; quotes around a value are taken off.
pub fn parse(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') {
                return None;
            }
            let (k, v) = l.strip_prefix("export ").unwrap_or(l).split_once('=')?;
            let k = k.trim();
            let k = k.strip_prefix("ORBIT_").filter(|n| !n.is_empty()).unwrap_or(k);
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = v.trim();
            let v = ['"', '\''].iter().find_map(|q| v.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(v);
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_become_names_and_values() {
        let text =
            "# accounts\nDEV_PASS=s3cret\nexport PROD_PASS = \"with space\"\nORBIT_TOKEN='abc'\n\nbad line\n=x\n";
        assert_eq!(
            parse(text),
            vec![
                ("DEV_PASS".into(), "s3cret".into()),
                ("PROD_PASS".into(), "with space".into()),
                ("TOKEN".into(), "abc".into()),
            ]
        );
    }

    #[test]
    fn the_nearest_file_is_found() {
        let root = std::env::temp_dir().join(format!("orbit-dotenv-{}", std::process::id()));
        let sub = root.join("subflows");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join(".env"), "A=1").unwrap();
        assert_eq!(find(&sub.join("login.yaml")), Some(root.join(".env")));
        std::fs::write(sub.join(".env"), "A=2").unwrap();
        assert_eq!(find(&sub.join("login.yaml")), Some(sub.join(".env")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
