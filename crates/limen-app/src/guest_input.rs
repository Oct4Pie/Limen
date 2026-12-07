//! Host input that needs translating before it reaches the guest's
//! US-layout virtual keyboard and pointer.

/// macOS counts clicks itself. A synthetic double-click can arrive as one
/// press with a click count of 2; guest apps count presses by time.
#[derive(Debug, Default)]
pub struct ClickSequence {
    sent: isize,
}

impl ClickSequence {
    /// Press/release pairs to send before this press so the guest sees as
    /// many presses as macOS counted.
    pub fn missing_before_press(&mut self, click_count: isize) -> isize {
        let sent = if click_count <= 1 { 0 } else { self.sent };
        let missing = (click_count - 1 - sent).max(0);
        self.sent = sent + missing + 1;
        missing
    }
}

pub const KEY_LEFTSHIFT: u16 = 42;

/// Linux key code and Shift for one character on a US keyboard.
#[must_use]
pub fn us_key_for_char(character: char) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17,
        45, 21, 44,
    ];
    const DIGITS: [u16; 10] = [11, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    Some(match character {
        'a'..='z' => (LETTERS[character as usize - 'a' as usize], false),
        'A'..='Z' => (LETTERS[character as usize - 'A' as usize], true),
        '0'..='9' => (DIGITS[character as usize - '0' as usize], false),
        ' ' => (57, false),
        '\n' | '\r' => (28, false),
        '\t' => (15, false),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        '\\' => (43, false),
        '|' => (43, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        _ => return None,
    })
}

/// How a key event should reach the guest.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyRoute {
    /// The physical key, as pressed.
    Physical,
    /// Text whose characters the key code doesn't produce (synthetic
    /// input, dictation, character pickers): type these keys instead.
    Text(Vec<(u16, bool)>),
    /// Text the guest keyboard can't type; send nothing.
    Unsupported,
}

/// `characters` are the event's characters without modifiers; `layout` is
/// what the current Mac layout gives for its key code. They differ only
/// when the event carries text rather than a key press.
#[must_use]
pub fn route_key(key_code: u16, characters: &str, layout: &str, shortcut: bool) -> KeyRoute {
    if shortcut || characters.is_empty() || characters == layout {
        return KeyRoute::Physical;
    }
    match characters
        .chars()
        .map(us_key_for_char)
        .collect::<Option<Vec<_>>>()
    {
        Some(keys) => KeyRoute::Text(keys),
        // A dead-key composition on a real key keeps the old behavior;
        // key code 0 with text is never the A key.
        None if key_code != 0 => KeyRoute::Physical,
        None => KeyRoute::Unsupported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_double_click_gets_its_first_press() {
        let mut clicks = ClickSequence::default();
        assert_eq!(clicks.missing_before_press(2), 1);
        assert_eq!(clicks.missing_before_press(3), 0);
        let mut clicks = ClickSequence::default();
        assert_eq!(clicks.missing_before_press(1), 0);
        assert_eq!(clicks.missing_before_press(2), 0);
        assert_eq!(clicks.missing_before_press(1), 0);
    }

    #[test]
    fn text_events_type_their_characters() {
        assert_eq!(route_key(0, "a", "a", false), KeyRoute::Physical);
        assert_eq!(route_key(12, "a", "q", true), KeyRoute::Physical);
        assert_eq!(
            route_key(0, "sQ 3", "a", false),
            KeyRoute::Text(vec![(31, false), (16, true), (57, false), (4, false)])
        );
        assert_eq!(route_key(0, "😀", "a", false), KeyRoute::Unsupported);
        assert_eq!(route_key(14, "é", "e", false), KeyRoute::Physical);
        assert_eq!(route_key(36, "\r", "\r", false), KeyRoute::Physical);
    }
}
