//! Rendition URLs for X's image host, shared by the shell and the offline pass.
//!
//! X serves one image at several renditions selected by a `name` query
//! parameter. The shell asks for the largest rendition a surface can use, and
//! the wall asks for the small one; the offline vault pre-downloads exactly the
//! URLs those surfaces request, so it must derive them with the same rules.
//! External hosts are never rewritten: eterea does not invent query parameters
//! a host did not document.

/// Ask X for the largest cached rendition of an author avatar.
///
/// X profile-image URLs end in `_normal`, `_mini`, `_bigger` or
/// `_reasonably_small`; the 400×400 rendition is the largest one that is
/// commonly still served. A URL without one of those suffixes is returned
/// unchanged, as is any non-X host.
pub fn best_avatar_url(url: &str) -> String {
    let base = url.trim_end_matches(['/', '\n']).to_string();
    if base.contains("pbs.twimg.com/profile_images/") {
        if let Some((path, query)) = base.split_once('?') {
            return format!("{}?{}", upgrade_avatar_path(path), query);
        }
        return upgrade_avatar_path(&base);
    }
    base
}

fn upgrade_avatar_path(path: &str) -> String {
    let mut out = path.to_string();
    for suffix in ["_normal", "_mini", "_bigger", "_reasonably_small"] {
        if out.ends_with(&format!("{suffix}.jpg")) || out.ends_with(&format!("{suffix}.png")) {
            let ext = if out.ends_with(".png") {
                ".png"
            } else {
                ".jpg"
            };
            let stem = out.trim_end_matches(&format!("{suffix}{ext}"));
            out = format!("{stem}_400x400{ext}");
            break;
        }
    }
    out
}

/// Ask X for the large rendition of a media image.
///
/// The `name` parameter is replaced (or added) with `large`; other parameters
/// keep their order, which keeps the derived URL stable. External hosts are
/// returned trimmed and otherwise untouched.
pub fn best_media_url(url: &str) -> String {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://pbs.twimg.com/") {
        return trimmed.to_string();
    }
    let (path, query) = match trimmed.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (trimmed, None),
    };
    let mut params: Vec<(String, String)> = query
        .map(|query| {
            query
                .split('&')
                .filter_map(|part| part.split_once('='))
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        })
        .unwrap_or_default();
    params.retain(|(key, _)| key != "name");
    params.push(("name".into(), "large".into()));
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    format!("{path}?{query}")
}

#[cfg(test)]
mod tests {
    use super::{best_avatar_url, best_media_url};

    #[test]
    fn avatars_use_the_largest_common_rendition() {
        assert_eq!(
            best_avatar_url("https://pbs.twimg.com/profile_images/1/ada_normal.jpg"),
            "https://pbs.twimg.com/profile_images/1/ada_400x400.jpg"
        );
        assert_eq!(
            best_avatar_url("https://pbs.twimg.com/profile_images/1/ada.png"),
            "https://pbs.twimg.com/profile_images/1/ada.png"
        );
        assert_eq!(
            best_avatar_url("https://example.com/ada_normal.jpg"),
            "https://example.com/ada_normal.jpg"
        );
    }

    #[test]
    fn media_images_ask_for_the_large_rendition() {
        assert_eq!(
            best_media_url("https://pbs.twimg.com/media/abc?format=jpg&name=small"),
            "https://pbs.twimg.com/media/abc?format=jpg&name=large"
        );
        assert_eq!(
            best_media_url("https://pbs.twimg.com/media/abc.jpg"),
            "https://pbs.twimg.com/media/abc.jpg?name=large"
        );
        assert_eq!(
            best_media_url("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
    }
}
