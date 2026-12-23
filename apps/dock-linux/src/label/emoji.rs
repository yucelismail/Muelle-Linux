//! Which parts of a text are emoji. They get their font first: many fonts for
//! text have some of them, too, but in black and white.

use std::{iter::Peekable, ops::Range, str::CharIndices};

const TEXT_STYLE: char = '\u{FE0E}';
const EMOJI_STYLE: char = '\u{FE0F}';
const JOINER: char = '\u{200D}';
const KEYCAP: char = '\u{20E3}';

/// The whole text in pieces, in order; `true` for emoji.
pub fn pieces(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut pieces: Vec<(Range<usize>, bool)> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let styled = |style| move |&(_, next): &(usize, char)| next == style;
        let emoji = if chars.next_if(styled(TEXT_STYLE)).is_some() {
            false
        } else {
            chars.next_if(styled(EMOJI_STYLE)).is_some() || is_emoji(c)
        };
        if emoji {
            finish(&mut chars);
        }
        let end = chars.peek().map_or(text.len(), |&(end, _)| end);
        match pieces.last_mut() {
            Some((range, last)) if *last == emoji => range.end = end,
            _ => pieces.push((start..end, emoji)),
        }
    }
    pieces
}

/// Takes what belongs to the emoji that has begun.
fn finish(chars: &mut Peekable<CharIndices<'_>>) {
    let more = |c| matches!(c, EMOJI_STYLE | KEYCAP | '\u{1F3FB}'..='\u{1F3FF}');
    while let Some((_, c)) = chars.next_if(|&(_, c)| c == JOINER || more(c)) {
        if c == JOINER {
            // What is joined need not be an emoji by itself.
            chars.next();
        }
    }
}

/// Whether it is shown as an emoji without being told so: `Emoji_Presentation`
/// of Unicode 17. From U+1F300 on, the few that are not are taken, too; the
/// fonts for emoji have them.
const fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x231A..=0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD..=0x25FE
        | 0x2614..=0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1
        | 0x26AA..=0x26AB | 0x26BD..=0x26BE | 0x26C4..=0x26C5 | 0x26CE | 0x26D4
        | 0x26EA | 0x26F2..=0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705
        | 0x270A..=0x270B | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757
        | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55
        | 0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1F1FF
        | 0x1F201 | 0x1F21A | 0x1F22F | 0x1F232..=0x1F236 | 0x1F238..=0x1F23A
        | 0x1F250..=0x1F251 | 0x1F300..=0x1F64F | 0x1F680..=0x1F6FF
        | 0x1F7E0..=0x1F7F0 | 0x1F900..=0x1F9FF | 0x1FA70..=0x1FAFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Emoji in brackets.
    fn marked(text: &str) -> String {
        let pieces = pieces(text);
        let ends = pieces.iter().map(|(range, _)| range.end);
        assert!(
            ends.eq(pieces
                .iter()
                .skip(1)
                .map(|(range, _)| range.start)
                .chain((!pieces.is_empty()).then_some(text.len())))
        );
        let marked = pieces.into_iter().map(|(range, emoji)| {
            let part = &text[range];
            if emoji {
                format!("[{part}]")
            } else {
                part.to_owned()
            }
        });
        marked.collect()
    }

    #[test]
    fn emoji_are_found_in_text() {
        for (text, expected) in [
            ("", ""),
            ("Files 2", "Files 2"),
            ("العربية हिन्दी 中", "العربية हिन्दी 中"),
            ("a😀b", "a[😀]b"),
            ("😀😀", "[😀😀]"),
            ("⚡", "[⚡]"),
            ("👍🏽!", "[👍🏽]!"),
            ("🇹🇷 x", "[🇹🇷] x"),
        ] {
            assert_eq!(marked(text), expected);
        }
    }

    #[test]
    fn the_style_that_is_asked_for_counts() {
        assert_eq!(marked("❤"), "❤");
        assert_eq!(marked("❤\u{FE0F}x"), "[❤\u{FE0F}]x");
        assert_eq!(marked("⚡\u{FE0E}"), "⚡\u{FE0E}");
        assert_eq!(marked("1\u{FE0F}\u{20E3}2"), "[1\u{FE0F}\u{20E3}]2");
    }

    #[test]
    fn what_is_joined_stays_together() {
        assert_eq!(
            marked("👩\u{200D}❤\u{FE0F}\u{200D}👨."),
            "[👩\u{200D}❤\u{FE0F}\u{200D}👨]."
        );
        assert_eq!(marked("👨\u{200D}"), "[👨\u{200D}]");
        // Not in Persian.
        assert_eq!(marked("می\u{200C}خ\u{200D}"), "می\u{200C}خ\u{200D}");
    }
}
