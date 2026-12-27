//! Literal escaping for SQLite `LIKE` filters.
//!
//! Filter text comes from the reader, so `%`, `_` and the escape character
//! itself must be escaped before being wrapped in a pattern. Queries pair these
//! helpers with an explicit `ESCAPE '\'` clause.

/// Escape `\`, `%` and `_` so the text matches literally inside a `LIKE`
/// pattern using `ESCAPE '\'`.
pub(crate) fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Case-insensitive substring pattern (`%value%`) with wildcards escaped.
pub(crate) fn contains_like(value: &str) -> String {
    format!("%{}%", escape_like(value))
}

/// Case-insensitive prefix pattern (`value%`) with wildcards escaped.
pub(crate) fn prefix_like(value: &str) -> String {
    format!("{}%", escape_like(value))
}

#[cfg(test)]
mod tests {
    use super::{contains_like, escape_like, prefix_like};

    #[test]
    fn wildcard_characters_are_escaped() {
        assert_eq!(escape_like("a%b"), "a\\%b");
        assert_eq!(escape_like("a_b"), "a\\_b");
        assert_eq!(escape_like("a\\b"), "a\\\\b");
        assert_eq!(contains_like("50%_off"), "%50\\%\\_off%");
        assert_eq!(prefix_like("a_b%"), "a\\_b\\%%");
    }
}
