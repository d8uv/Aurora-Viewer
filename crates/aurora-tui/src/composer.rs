//! Terminal-only continuation formatting. Transport keeps its existing splitter.

use aurora_net::message_split::MAX_MESSAGE_BYTES;

const MARKER: &str = "...";

/// Split a roleplay post with room for both continuation markers. ASCII
/// sentence endings take priority over whitespace; an unbroken word uses a
/// UTF-8 boundary. Whitespace at a split is retained in the following part.
pub fn parts(text: &str) -> Vec<String> {
    parts_with("", text)
}

/// Like [`parts`], with `lead` (an emote's `/me `) repeated at the start of
/// every part so that each one still reads as an emote in-world.
pub fn parts_with(lead: &str, text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut rest = text;
    let mut continued = false;
    loop {
        let prefix = if continued { MARKER } else { "" };
        if lead.len() + prefix.len() + rest.len() <= MAX_MESSAGE_BYTES {
            result.push(format!("{lead}{prefix}{rest}"));
            break;
        }
        let limit = MAX_MESSAGE_BYTES - lead.len() - prefix.len() - MARKER.len();
        let mut end = limit;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let window = &rest[..end];
        // Avoid producing tiny parts when the only sentence boundary is near
        // the beginning of a long paragraph.
        let sentence = window
            .char_indices()
            .filter(|(index, ch)| {
                *index >= limit / 2 && matches!(ch, '.' | '!' | '?') && rest[index + ch.len_utf8()..].starts_with(char::is_whitespace)
            })
            .map(|(index, ch)| index + ch.len_utf8())
            .next_back();
        let whitespace = window
            .char_indices()
            .filter(|(index, ch)| *index > 0 && ch.is_whitespace())
            .map(|(index, _)| index)
            .next_back();
        let cut = sentence.or(whitespace).unwrap_or(end);
        result.push(format!("{lead}{prefix}{}{MARKER}", &rest[..cut]));
        rest = &rest[cut..];
        continued = true;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore(parts: &[String]) -> String {
        parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                let start = if index > 0 { MARKER.len() } else { 0 };
                let end = part.len() - if index + 1 < parts.len() { MARKER.len() } else { 0 };
                &part[start..end]
            })
            .collect()
    }

    #[test]
    fn tui_post_limits_include_continuation_markers() {
        assert!(parts("").is_empty());
        for text in [
            "x".repeat(1023),
            "x".repeat(1024),
            "word ".repeat(600),
            "界🦊".repeat(600),
            format!("{} Done. {}", "x".repeat(700), "another word ".repeat(200)),
        ] {
            let chunks = parts(&text);
            assert!(chunks.iter().all(|chunk| chunk.len() <= MAX_MESSAGE_BYTES));
            assert_eq!(restore(&chunks), text);
        }
        assert_eq!(parts(&"x".repeat(1023)).len(), 1);
        assert_eq!(parts(&"x".repeat(1024)).len(), 2);
    }

    #[test]
    fn tui_posts_prefer_sentences_then_words() {
        let text = format!("{}! {}", "x".repeat(800), "word ".repeat(250));
        assert!(parts(&text)[0].ends_with("!..."));
        let text = "word ".repeat(500);
        let chunks = parts(&text);
        assert!(chunks[0].ends_with("word..."));
        assert!(chunks[1].starts_with("... word"));
    }

    #[test]
    fn tui_emote_lead_on_every_part() {
        let chunks = parts_with("/me ", &"smiles ".repeat(300));
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.starts_with("/me ") && c.len() <= MAX_MESSAGE_BYTES));
    }
}
