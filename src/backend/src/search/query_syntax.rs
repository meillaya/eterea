//! User-facing search syntax translated into an FTS5 `MATCH` expression.
//!
//! The reader types into one search field, so the syntax stays small and
//! additive. A bare term is still a prefix match and terms still combine with
//! AND, which is what every previous release did; on top of that:
//!
//! - `"a phrase"` matches the phrase (the last word stays a prefix match);
//! - `-term` and `-"a phrase"` exclude matches;
//! - `OR` or `|` between terms matches either side;
//! - `field:value` restricts one term or phrase to a column:
//!   `text:`/`body:` content, `note:` private notes, `author:` handle or name,
//!   `tag:` tags, `quote:` quoted posts, `alt:` media alt text,
//!   `link:`/`url:` link targets.
//!
//! Unknown prefixes such as `12:30` stay literal terms. The output is always a
//! syntactically valid FTS5 expression, because column names, grouping and
//! quoting are produced here rather than by the user.

/// Field prefixes a reader can use, and the FTS5 column expression each one
/// becomes. An author search spans both the handle and the display name, which
/// FTS5 writes as a braced column group.
const FIELD_COLUMNS: &[(&str, &str)] = &[
    ("text", "content"),
    ("body", "content"),
    ("note", "note_text"),
    ("author", "{author_handle author_name}"),
    ("tag", "tags_text"),
    ("quote", "quote_text"),
    ("alt", "alt_text"),
    ("link", "links_text"),
    ("url", "links_text"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    value: String,
    phrase: bool,
    negated: bool,
    or: bool,
}

fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut current = String::new();
    let mut phrase = false;
    let mut in_quotes = false;
    let mut token_started = false;
    let mut escaped = false;

    let push = |current: &mut String,
                phrase: bool,
                in_quotes: bool,
                token_started: &mut bool,
                tokens: &mut Vec<Token>| {
        if !*token_started || current.is_empty() {
            return;
        }
        let text = current.trim();
        let mut negated = false;
        let mut value = text.to_string();
        if let Some(rest) = value.strip_prefix('-') {
            if !rest.is_empty() && !in_quotes {
                negated = true;
                value = rest.to_string();
            }
        }
        let operator = !in_quotes && !phrase;
        let is_or = operator && value == "OR";
        let is_and = operator && value == "AND";
        if is_and {
            // An explicit AND is the implicit default; drop the token.
            current.clear();
            *token_started = false;
            return;
        }
        tokens.push(Token {
            value,
            phrase,
            negated,
            or: is_or,
        });
        current.clear();
        *token_started = false;
    };

    while i < chars.len() {
        let c = chars[i];
        if escaped {
            current.push(c);
            escaped = false;
            token_started = true;
            i += 1;
            continue;
        }
        match c {
            '\\' if in_quotes => {
                escaped = true;
                i += 1;
            }
            '"' => {
                in_quotes = !in_quotes;
                phrase = true;
                token_started = true;
                i += 1;
            }
            c if c.is_whitespace() && !in_quotes => {
                push(
                    &mut current,
                    phrase,
                    in_quotes,
                    &mut token_started,
                    &mut tokens,
                );
                phrase = false;
                i += 1;
            }
            '|' if !in_quotes => {
                push(
                    &mut current,
                    phrase,
                    in_quotes,
                    &mut token_started,
                    &mut tokens,
                );
                tokens.push(Token {
                    value: String::new(),
                    phrase: false,
                    negated: false,
                    or: true,
                });
                phrase = false;
                i += 1;
            }
            _ => {
                current.push(c);
                token_started = true;
                i += 1;
            }
        }
    }
    push(
        &mut current,
        phrase,
        in_quotes,
        &mut token_started,
        &mut tokens,
    );
    tokens
}

fn escape_phrase(value: &str) -> String {
    value.replace('"', "\"\"")
}

fn field_prefix(name: &str) -> Option<&'static str> {
    FIELD_COLUMNS
        .iter()
        .find(|(field, _)| field.eq_ignore_ascii_case(name))
        .map(|(_, columns)| *columns)
}

fn render(token: &Token) -> String {
    let (prefix, value) = match token.value.split_once(':') {
        Some((name, rest)) if !rest.trim().is_empty() && !token.phrase => {
            match field_prefix(name) {
                Some(columns) => (Some(columns), rest.trim()),
                None => (None, token.value.as_str()),
            }
        }
        _ => match token.value.split_once(':') {
            // A quoted value can carry a field prefix too, e.g. tag:"two words".
            Some((name, rest)) if !rest.trim().is_empty() => match field_prefix(name) {
                Some(columns) => (Some(columns), rest.trim()),
                None => (None, token.value.as_str()),
            },
            _ => (None, token.value.as_str()),
        },
    };
    let phrase = escape_phrase(value.trim());
    match prefix {
        Some(columns) => format!("{columns}:\"{phrase}\"*"),
        None => format!("\"{phrase}\"*"),
    }
}

/// English words a reader almost never means as a required search term.
/// They are dropped only when another bare term is present, so a search for
/// "the" on its own still searches for "the".
const STOPWORDS: &[&str] = &[
    "a", "about", "an", "and", "are", "as", "at", "be", "been", "but", "by", "can", "could", "did",
    "do", "does", "for", "from", "had", "has", "have", "he", "her", "his", "how", "i", "if", "in",
    "into", "is", "it", "its", "just", "me", "my", "no", "not", "of", "on", "or", "our", "out",
    "she", "so", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "to", "too", "us", "was", "we", "were", "what", "when", "where", "which", "who", "why", "will",
    "with", "would", "you", "your",
];

fn is_stopword(value: &str) -> bool {
    STOPWORDS
        .iter()
        .any(|word| word.eq_ignore_ascii_case(value))
}

fn is_field_token(token: &Token) -> bool {
    match token.value.split_once(':') {
        Some((name, rest)) => !rest.trim().is_empty() && field_prefix(name).is_some(),
        None => false,
    }
}

/// A phrase or a `field:value` term is what the reader asked for exactly, so it
/// stays required; bare terms may miss one of their number.
fn is_required(token: &Token) -> bool {
    token.phrase || is_field_token(token)
}

fn bare_terms(tokens: &[Token]) -> Vec<&Token> {
    let bare: Vec<&Token> = tokens
        .iter()
        .filter(|token| {
            !token.or && !token.negated && !token.value.trim().is_empty() && !is_required(token)
        })
        .collect();
    if bare.iter().any(|token| !is_stopword(token.value.trim())) {
        bare.into_iter()
            .filter(|token| !is_stopword(token.value.trim()))
            .collect()
    } else {
        bare
    }
}

/// Join bare terms so that a post may miss at most one of them, which is what
/// stops a natural-language query from matching only a post that contains every
/// word. A document that matches all terms appears in every all-but-one group,
/// so bm25 still ranks full matches above partial ones.
fn relaxed_block(terms: &[String]) -> String {
    match terms.len() {
        0 => String::new(),
        // One or two terms are precise enough to require; a two-word search
        // such as "fixture 1" must not turn into an OR of both words.
        1 | 2 => terms.join(" "),
        len if len <= 16 => {
            let groups: Vec<String> = (0..len)
                .map(|skip| {
                    terms
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| *index != skip)
                        .map(|(_, term)| term.clone())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            format!("({})", groups.join(" OR "))
        }
        // Very long queries keep requiring every term rather than turning into
        // an unbounded alternative list.
        _ => terms.join(" "),
    }
}

fn with_negatives(mut expression: String, negatives: Vec<String>) -> String {
    if expression.is_empty() {
        // Negation needs a positive term before NOT: a reader who only types
        // exclusions still gets those words searched.
        return negatives.join(" ");
    }
    for negative in negatives {
        expression.push_str(" NOT ");
        expression.push_str(&negative);
    }
    expression
}

/// Explicit `OR`/`|` is taken literally: the reader is saying which terms are
/// alternatives, so no term is dropped and no relaxation is applied.
fn explicit_or_match(tokens: &[Token]) -> String {
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut negatives: Vec<String> = Vec::new();
    let mut pending_or = false;

    for token in tokens {
        if token.or {
            pending_or = true;
            continue;
        }
        if token.value.trim().is_empty() {
            continue;
        }
        if token.negated {
            negatives.push(render(token));
            continue;
        }
        let rendered = render(token);
        if pending_or && !current.is_empty() {
            current.push(rendered);
            pending_or = false;
        } else {
            if !current.is_empty() {
                groups.push(std::mem::take(&mut current));
            }
            current.push(rendered);
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }

    if groups.is_empty() {
        return negatives.join(" ");
    }

    let expression = groups
        .iter()
        .map(|group| {
            if group.len() == 1 {
                group[0].clone()
            } else {
                format!("({})", group.join(" OR "))
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    with_negatives(expression, negatives)
}

/// Translate a reader's search string into an FTS5 `MATCH` expression.
pub(crate) fn to_fts_match(input: &str) -> String {
    let tokens = tokenize(input);
    if tokens.iter().any(|token| token.or) {
        return explicit_or_match(&tokens);
    }

    let mut required = Vec::new();
    let mut negatives = Vec::new();
    for token in &tokens {
        if token.value.trim().is_empty() {
            continue;
        }
        if token.negated {
            negatives.push(render(token));
        } else if is_required(token) {
            required.push(render(token));
        }
    }

    let optional: Vec<String> = bare_terms(&tokens).into_iter().map(render).collect();
    let optional = relaxed_block(&optional);

    let mut expression = required.join(" ");
    if !optional.is_empty() {
        if !expression.is_empty() {
            expression.push(' ');
        }
        expression.push_str(&optional);
    }
    with_negatives(expression, negatives)
}

/// The words a reader is looking for, for highlighting a result body.
///
/// Operators, exclusions, field prefixes and stopwords are not content, so they
/// are removed here; a phrase contributes each of its words. Exact duplicates
/// are dropped.
pub(crate) fn highlight_terms(input: &str) -> Vec<String> {
    let tokens = tokenize(input);
    let explicit = tokens.iter().any(|token| token.or);
    let mut selected: Vec<&Token> = Vec::new();
    if explicit {
        selected.extend(
            tokens
                .iter()
                .filter(|token| !token.or && !token.negated && !token.value.trim().is_empty()),
        );
    } else {
        selected.extend(
            tokens
                .iter()
                .filter(|token| !token.or && !token.negated && is_required(token)),
        );
        selected.extend(bare_terms(&tokens));
    }

    let mut terms: Vec<String> = Vec::new();
    for token in selected {
        let value = match token.value.split_once(':') {
            Some((name, rest)) if !rest.trim().is_empty() && field_prefix(name).is_some() => {
                rest.trim()
            }
            _ => token.value.as_str(),
        };
        for word in value.split_whitespace() {
            let word = word.trim_matches('"');
            if !word.is_empty() && !terms.iter().any(|seen| seen == word) {
                terms.push(word.to_string());
            }
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::{highlight_terms, to_fts_match};

    #[test]
    fn bare_terms_relax_by_one_and_stay_prefix() {
        assert_eq!(
            to_fts_match("film photography"),
            "\"film\"* \"photography\"*"
        );
        assert_eq!(to_fts_match("  deep-dive  "), "\"deep-dive\"*");
        assert_eq!(
            to_fts_match("alpha beta gamma"),
            "(\"beta\"* \"gamma\"* OR \"alpha\"* \"gamma\"* OR \"alpha\"* \"beta\"*)"
        );
    }

    #[test]
    fn quoted_text_is_a_phrase_and_stays_required() {
        assert_eq!(to_fts_match("\"graphic design\""), "\"graphic design\"*");
        assert_eq!(
            to_fts_match("say \"two words\" now"),
            "\"two words\"* \"say\"* \"now\"*"
        );
    }

    #[test]
    fn field_prefixes_map_to_columns_and_stay_required() {
        assert_eq!(
            to_fts_match("author:ada design"),
            "{author_handle author_name}:\"ada\"* \"design\"*"
        );
        assert_eq!(
            to_fts_match("tag:\"machine learning\""),
            "tags_text:\"machine learning\"*"
        );
        assert_eq!(to_fts_match("note:book"), "note_text:\"book\"*");
    }

    #[test]
    fn unknown_prefixes_stay_literal() {
        assert_eq!(to_fts_match("12:30"), "\"12:30\"*");
        assert_eq!(to_fts_match("C:\\tmp"), "\"C:\\tmp\"*");
    }

    #[test]
    fn or_groups_alternatives_without_relaxation() {
        assert_eq!(to_fts_match("rust OR go"), "(\"rust\"* OR \"go\"*)");
        assert_eq!(to_fts_match("rust | go"), "(\"rust\"* OR \"go\"*)");
        assert_eq!(
            to_fts_match("rust OR go design"),
            "(\"rust\"* OR \"go\"*) \"design\"*"
        );
    }

    #[test]
    fn negation_excludes_terms() {
        assert_eq!(to_fts_match("design -spam"), "\"design\"* NOT \"spam\"*");
        assert_eq!(
            to_fts_match("-spam"),
            "\"spam\"*",
            "a query with only exclusions still searches the words"
        );
    }

    #[test]
    fn stopwords_are_dropped_only_when_content_remains() {
        assert_eq!(to_fts_match("the design of rust"), "\"design\"* \"rust\"*");
        assert_eq!(
            to_fts_match("how to"),
            "\"how\"* \"to\"*",
            "an all-stopword query still searches its words"
        );
        assert_eq!(
            to_fts_match("author:ada the design"),
            "{author_handle author_name}:\"ada\"* \"design\"*"
        );
    }

    #[test]
    fn escaped_and_doubled_quotes_stay_inside_the_phrase() {
        assert_eq!(to_fts_match("\"a \\\"b\\\" c\""), "\"a \"\"b\"\" c\"*");
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(to_fts_match(""), "");
        assert_eq!(to_fts_match("   "), "");
    }

    #[test]
    fn symbol_only_input_translates_to_empty() {
        assert_eq!(to_fts_match("\""), "");
        assert_eq!(to_fts_match("AND"), "");
        assert_eq!(to_fts_match("OR"), "");
    }

    #[test]
    fn highlight_terms_drop_syntax_and_stopwords() {
        assert_eq!(
            highlight_terms("author:ada -spam \"graphic design\" OR art"),
            vec!["ada", "graphic", "design", "art"]
        );
        assert_eq!(
            highlight_terms("how to design a better page"),
            vec!["design", "better", "page"]
        );
        assert_eq!(highlight_terms("-spam"), Vec::<String>::new());
        assert_eq!(highlight_terms("12:30"), vec!["12:30"]);
    }
}
