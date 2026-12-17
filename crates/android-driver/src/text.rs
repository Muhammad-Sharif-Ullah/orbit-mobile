//! Quoting for the device shell.

/// Quote a string for `sh` (the device runs mksh/toybox sh): wrap in single quotes and escape
/// embedded single quotes.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Prepare text for `input text`.
///
/// `input text` turns `%s` into a space and does not accept raw spaces as part of one argument
/// on older Android, so spaces become `%s`. The result is then shell-quoted. A literal `%s` in
/// the text cannot be typed this way; that is a documented limitation of phase A.
pub fn escape_input_text(s: &str) -> String {
    shell_quote(&s.replace(' ', "%s"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_shell_metacharacters_safely() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("$(reboot);`x`&|<>*"), "'$(reboot);`x`&|<>*'");
    }

    #[test]
    fn input_text_escaping() {
        assert_eq!(escape_input_text("hello world"), "'hello%sworld'");
        assert_eq!(escape_input_text("a'b"), "'a'\\''b'");
    }
}
