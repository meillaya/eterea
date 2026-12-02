//! Hashtags in post text, for tagging and for the hashtag→tag bridge.
//!
//! X's hashtag is a `#` followed by letters, digits or underscores. The
//! ingestion parser has always extracted exactly that from a post body and
//! lowercased it; the same rule lives here so the bridge pass and the rule
//! suggestions cannot disagree with the importer. A `#` with nothing usable
//! after it (`C#`, `# 42`, a bare `#`) is not a hashtag, and a repeated tag is
//! reported once.

use std::collections::HashSet;

/// Every hashtag in `text`, lowercased, in first-seen order, deduplicated.
///
/// ```
/// use eterea_logic::hashtags::hashtags_in_text;
///
/// assert_eq!(hashtags_in_text("notes on #RustLang and #systems #rustlang"),
///            vec!["rustlang".to_string(), "systems".to_string()]);
/// assert!(hashtags_in_text("C# and F# are languages").is_empty());
/// assert_eq!(hashtags_in_text("#日本語"), vec!["日本語".to_string()]);
/// ```
pub fn hashtags_in_text(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cursor = 0;

    while cursor < text.len() {
        let Some(relative) = text[cursor..].find('#') else {
            break;
        };
        let marker = cursor + relative;
        let start = marker + 1;
        let mut end = start;
        while end < text.len() {
            let Some(character) = text[end..].chars().next() else {
                break;
            };
            if character.is_alphanumeric() || character == '_' {
                end += character.len_utf8();
            } else {
                break;
            }
        }

        if end > start {
            let tag = text[start..end].to_lowercase();
            if seen.insert(tag.clone()) {
                tags.push(tag);
            }
        }
        // Step past the term (or past the marker when it had none) so the same
        // `#` is never visited twice.
        cursor = end.max(start);
    }

    tags
}

#[cfg(test)]
mod tests {
    use super::hashtags_in_text;

    #[test]
    fn extracts_lowercases_dedupes_and_keeps_order() {
        assert_eq!(
            hashtags_in_text("Working on #RustLang today, then #systems and #rustlang again."),
            vec!["rustlang".to_string(), "systems".to_string()]
        );
    }

    #[test]
    fn follows_the_importer_rules() {
        // A marker with nothing usable after it is not a tag; `#tag` inside a
        // doubled marker still is.
        assert!(hashtags_in_text("C# and F# are languages").is_empty());
        assert!(hashtags_in_text("# 42").is_empty());
        assert_eq!(hashtags_in_text("##design"), vec!["design".to_string()]);
        // Numeric-only tags are what the importer extracts too.
        assert_eq!(hashtags_in_text("#2024"), vec!["2024".to_string()]);
        // Underscores and unicode word characters stay part of the tag.
        assert_eq!(
            hashtags_in_text("#a_b #日本語 #naïve"),
            vec!["a_b".to_string(), "日本語".to_string(), "naïve".to_string()]
        );
        // Punctuation ends a tag rather than joining it.
        assert_eq!(
            hashtags_in_text("#design, #type."),
            vec!["design".to_string(), "type".to_string()]
        );
    }

    #[test]
    fn no_hashtag_means_no_tags() {
        assert!(hashtags_in_text("").is_empty());
        assert!(hashtags_in_text("plain words only").is_empty());
        assert!(hashtags_in_text("https://x.com/a/b?c=d").is_empty());
    }
}
