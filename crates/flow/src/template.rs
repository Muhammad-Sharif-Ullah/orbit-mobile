//! Strings with `${...}` placeholders.
//!
//! `${name}` looks a variable up; anything else inside `${ }` is an expression. `$${` writes a
//! literal `${`. Braces inside an expression may nest (`${ {"a": 1}.a }`).

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Lit(String),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Template {
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    #[error("unclosed `${{` starting at character {0}; close it with `}}` or write `$${{` for a literal")]
    Unclosed(usize),
    #[error("empty `${{}}` at character {0}")]
    Empty(usize),
}

impl Template {
    pub fn literal(s: impl Into<String>) -> Self {
        let s = s.into();
        if s.is_empty() { Self::default() } else { Self { parts: vec![Part::Lit(s)] } }
    }

    pub fn parse(src: &str) -> Result<Self, TemplateError> {
        let chars: Vec<char> = src.chars().collect();
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if c == '$' && next == Some('$') && chars.get(i + 2) == Some(&'{') {
                lit.push_str("${");
                i += 3;
                continue;
            }
            if c == '$' && next == Some('{') {
                let start = i;
                let mut depth = 1;
                let mut j = i + 2;
                while j < chars.len() && depth > 0 {
                    match chars[j] {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                if depth != 0 {
                    return Err(TemplateError::Unclosed(start));
                }
                let expr: String = chars[i + 2..j - 1].iter().collect();
                let expr = expr.trim().to_string();
                if expr.is_empty() {
                    return Err(TemplateError::Empty(start));
                }
                if !lit.is_empty() {
                    parts.push(Part::Lit(std::mem::take(&mut lit)));
                }
                parts.push(Part::Expr(expr));
                i = j;
                continue;
            }
            lit.push(c);
            i += 1;
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        Ok(Self { parts })
    }

    /// The text when there are no placeholders.
    pub fn as_static(&self) -> Option<String> {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Lit(s) => Some(s.as_str()),
                Part::Expr(_) => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(|v| v.concat())
    }

    pub fn exprs(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|p| match p {
            Part::Expr(e) => Some(e.as_str()),
            Part::Lit(_) => None,
        })
    }
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for p in &self.parts {
            match p {
                Part::Lit(s) => f.write_str(&s.replace("${", "$${"))?,
                Part::Expr(e) => write!(f, "${{{e}}}")?,
            }
        }
        Ok(())
    }
}

/// Whether `s` is a plain variable path like `user`, `row.email` or `env.HOME`.
pub fn is_var_path(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|seg| {
            let mut cs = seg.chars();
            cs.next().is_some_and(|c| c.is_alphabetic() || c == '_') && cs.all(|c| c.is_alphanumeric() || c == '_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed() {
        let t = Template::parse("Hello ${row.name}, you are ${age + 1}!").unwrap();
        assert_eq!(
            t.parts,
            vec![
                Part::Lit("Hello ".into()),
                Part::Expr("row.name".into()),
                Part::Lit(", you are ".into()),
                Part::Expr("age + 1".into()),
                Part::Lit("!".into()),
            ]
        );
        assert_eq!(t.as_static(), None);
        assert_eq!(t.to_string(), "Hello ${row.name}, you are ${age + 1}!");
    }

    #[test]
    fn escapes_and_nesting() {
        let t = Template::parse("cost $${x} ${ #{a: 1}.a }").unwrap();
        assert_eq!(t.parts[0], Part::Lit("cost ${x} ".into()));
        assert_eq!(t.parts[1], Part::Expr("#{a: 1}.a".into()));
        assert_eq!(Template::parse("plain").unwrap().as_static().as_deref(), Some("plain"));
        assert_eq!(Template::parse("").unwrap().as_static().as_deref(), Some(""));
    }

    #[test]
    fn errors() {
        assert_eq!(Template::parse("a ${b"), Err(TemplateError::Unclosed(2)));
        assert_eq!(Template::parse("${ }"), Err(TemplateError::Empty(0)));
    }

    #[test]
    fn var_paths() {
        assert!(is_var_path("row.email"));
        assert!(is_var_path("_x1"));
        assert!(!is_var_path("a + 1"));
        assert!(!is_var_path("1abc"));
        assert!(!is_var_path("a..b"));
    }

    #[test]
    fn round_trip_display_parse() {
        for s in ["${a}b$${c}", "x", "${a.b}${c}"] {
            let t = Template::parse(s).unwrap();
            assert_eq!(Template::parse(&t.to_string()).unwrap(), t);
        }
    }
}
