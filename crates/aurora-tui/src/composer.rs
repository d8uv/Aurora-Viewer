//! Terminal-only continuation formatting. Transport keeps its existing splitter.

use aurora_net::message_split::MAX_MESSAGE_BYTES;
use ratatui::text::Span;
use std::ops::Range;

const MARKER: &str = "...";

/// Byte ranges of visual rows, keeping whitespace in the input unchanged.
pub fn rows(text: &str, width: usize) -> Vec<Range<usize>> {
    let width = width.max(1);
    let mut result = Vec::new();
    let mut start = 0;
    loop {
        let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
        let mut row_start = start;
        while row_start < line_end {
            let mut used = 0;
            let mut end = row_start;
            let mut word_break = None;
            for (offset, ch) in text[row_start..line_end].char_indices() {
                let i = row_start + offset;
                let mut buf = [0; 4];
                let w = Span::raw(&*ch.encode_utf8(&mut buf)).width();
                if used + w > width && end > row_start {
                    break;
                }
                used += w;
                end = i + ch.len_utf8();
                if ch.is_whitespace() {
                    word_break = Some(end);
                }
                if used >= width {
                    break;
                }
            }
            if end < line_end
                && let Some(boundary) = word_break.filter(|&b| b > row_start)
            {
                end = boundary;
            }
            result.push(row_start..end);
            row_start = end;
        }
        if start == line_end {
            result.push(start..start);
        }
        if line_end == text.len() {
            if let Some(last) = result.last()
                && last.start < last.end
                && Span::raw(&text[last.clone()]).width() >= width
            {
                result.push(line_end..line_end);
            }
            break;
        }
        start = line_end + 1;
    }
    if result.is_empty() {
        result.push(0..0);
    }
    result
}

pub fn cursor_row(rows: &[Range<usize>], cursor: usize) -> usize {
    rows.iter()
        .enumerate()
        .find(|(i, row)| cursor < row.end || (cursor == row.end && rows.get(i + 1).is_none_or(|next| next.start != cursor)))
        .map_or(rows.len() - 1, |(i, _)| i)
}

pub fn column(text: &str, start: usize, cursor: usize) -> usize {
    Span::raw(&text[start..cursor]).width()
}

pub fn at_column(text: &str, row: &Range<usize>, column: usize) -> usize {
    let mut x = 0;
    for (offset, ch) in text[row.clone()].char_indices() {
        let width = Span::raw(ch.to_string()).width();
        if x + width > column {
            return row.start + offset;
        }
        x += width;
    }
    row.end
}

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

    #[test]
    fn tui_input_wraps_words_without_losing_whitespace_or_unicode() {
        let text = "one two three\n日本語";
        let wrapped = rows(text, 7);
        assert_eq!(
            wrapped.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["one ", "two ", "three", "日本語"]
        );
        let row = cursor_row(&wrapped, "one two ".len());
        assert_eq!(row, 2);
        assert_eq!(at_column(text, &wrapped[3], 3), "one two three\n日".len());
        assert_eq!(rows("", 1).first(), Some(&(0..0)));
    }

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
