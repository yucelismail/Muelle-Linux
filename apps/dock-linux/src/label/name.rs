//! Makes a name safe to show. It comes from the file of any program the user
//! installed: it may be long, have several lines, or turn the direction of
//! the text around.

/// Far more than fits on a label.
const LONGEST: usize = 256;

/// The name on one line, or the ID of the app if nothing of it can be seen;
/// empty if that shows nothing either.
pub fn shown(name: &str, id: &str) -> String {
    let name = clean(name);
    if is_visible(&name) {
        return name;
    }
    let id = clean(id.strip_suffix(".desktop").unwrap_or(id));
    if is_visible(&id) { id } else { String::new() }
}

/// The title of a window on one line of at most this many letters; `None` if
/// nothing of it can be seen.
pub fn title(title: &str, most: usize) -> Option<String> {
    let title = clean(title);
    if !is_visible(&title) {
        return None;
    }
    let Some((cut, _)) = title.char_indices().nth(most - 1) else {
        return Some(title);
    };
    if title[cut..].chars().nth(1).is_none() {
        return Some(title);
    }
    Some(format!("{}…", title[..cut].trim_end()))
}

fn clean(text: &str) -> String {
    let mut clean = String::new();
    for c in text.chars().take(LONGEST) {
        if c.is_control() || c.is_whitespace() {
            if !clean.is_empty() && !clean.ends_with(' ') {
                clean.push(' ');
            }
        } else if !is_left_out(c) {
            clean.push(c);
        }
    }
    clean.truncate(clean.trim_end().len());
    clean
}

/// What has no picture of its own and is not needed to write a language.
/// Marks that hold for a whole stretch of text could turn a name around, so
/// that it looks like another one.
const fn is_left_out(c: char) -> bool {
    matches!(c,
        '\u{AD}' // soft hyphen
        | '\u{200B}' // a space without width
        | '\u{202A}'..='\u{202E}' // embeddings and overrides
        | '\u{2060}'..='\u{206F}' // isolates, and controls of old
        | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0000}'..='\u{E007F}' // tags
    )
}

/// Persian, Indian languages and emoji need the joiners, and the marks for
/// one place in right-to-left text do no harm. Alone they show nothing.
fn is_visible(text: &str) -> bool {
    let joins = |c| matches!(c, '\u{200C}'..='\u{200F}' | '\u{61C}' | '\u{FE00}'..='\u{FE0F}');
    text.chars().any(|c| c != ' ' && !joins(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_shortened() {
        assert_eq!(title("abcd", 4).as_deref(), Some("abcd"));
        assert_eq!(title("abcde", 4).as_deref(), Some("abc…"));
        assert_eq!(title("ab\ncde", 4).as_deref(), Some("ab…"));
        assert_eq!(title("مرحبا", 4).as_deref(), Some("مرح…"));
        assert_eq!(title(" \u{200D}\n", 4), None);
    }

    #[test]
    fn a_usual_name_stays_as_it_is() {
        for name in [
            "Files",
            "GNU Image Manipulation Program",
            "الملفات",
            "फ़ाइलें",
            "می\u{200C}خواهم",
            "Family 👨\u{200D}👩\u{200D}👧",
            "Love ❤\u{FE0F}",
        ] {
            assert_eq!(shown(name, "x"), name);
        }
    }

    #[test]
    fn it_is_one_line() {
        assert_eq!(shown("  A\r\n\tB\u{2028}C\u{1b}[31m  ", "x"), "A B C [31m");
        assert_eq!(shown("A\0B\u{85}C\u{3000}D", "x"), "A B C D");
    }

    #[test]
    fn it_cannot_turn_other_text_around() {
        assert_eq!(shown("a\u{202E}gpj.exe\u{202C}", "x"), "agpj.exe");
        assert_eq!(shown("\u{2066}a\u{2069}\u{2067}b", "x"), "ab");
        assert_eq!(shown("a\u{200E}b\u{200F}c", "x"), "a\u{200E}b\u{200F}c");
    }

    #[test]
    fn a_name_that_shows_nothing_is_replaced() {
        for name in ["", " \n", "\u{200B}\u{AD}", "\u{200F}", "\u{200D} \u{FE0F}"] {
            assert_eq!(shown(name, "org.kde.dolphin.desktop"), "org.kde.dolphin");
        }
        assert_eq!(shown("", "a\nb"), "a b");
        assert_eq!(shown("", ""), "");
        assert_eq!(shown("", "\u{200D}\u{FE0F}.desktop"), "");
    }

    #[test]
    fn it_has_a_limit() {
        let long = shown(&"ä".repeat(1024 * 1024), "x");
        assert_eq!(long.chars().count(), LONGEST);
        // Also what is left out counts.
        let hidden = format!("{}a", "\u{200B}".repeat(LONGEST));
        assert_eq!(shown(&hidden, "id"), "id");
    }
}
