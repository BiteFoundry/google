//! Korean 2-beolsik IME shortcut normalizer for command-mode keybindings.
//!
//! Maps physical Hangul jamo emitted when the user's OS IME is left in Korean mode back to
//! their QWERTY ASCII keycaps so navigation and toggles (`q`, `c`, `j`, `k`, `Ctrl+t`, etc.)
//! work seamlessly without switching input sources. Never applied during text-input entry.

use crossterm::event::{KeyCode, KeyEvent};

/// Maps a Korean 2-beolsik Hangul jamo character to its physical QWERTY ASCII equivalent.
///
/// Non-jamo characters (ASCII, composed syllables, punctuation, etc.) are returned unchanged.
#[must_use]
pub const fn normalize_ime_char(c: char) -> char {
    match c {
        // Top row (qwertyuiop / QWERT O P)
        'ㅂ' => 'q',
        'ㅃ' => 'Q',
        'ㅈ' => 'w',
        'ㅉ' => 'W',
        'ㄷ' => 'e',
        'ㄸ' => 'E',
        'ㄱ' => 'r',
        'ㄲ' => 'R',
        'ㅅ' => 't',
        'ㅆ' => 'T',
        'ㅛ' => 'y',
        'ㅕ' => 'u',
        'ㅑ' => 'i',
        'ㅐ' => 'o',
        'ㅒ' => 'O',
        'ㅔ' => 'p',
        'ㅖ' => 'P',
        // Home row (asdfghjkl)
        'ㅁ' => 'a',
        'ㄴ' => 's',
        'ㅇ' => 'd',
        'ㄹ' => 'f',
        'ㅎ' => 'g',
        'ㅗ' => 'h',
        'ㅓ' => 'j',
        'ㅏ' => 'k',
        'ㅣ' => 'l',
        // Bottom row (zxcvbnm)
        'ㅋ' => 'z',
        'ㅌ' => 'x',
        'ㅊ' => 'c',
        'ㅍ' => 'v',
        'ㅠ' => 'b',
        'ㅜ' => 'n',
        'ㅡ' => 'm',
        other => other,
    }
}

/// Normalizes a [`KeyEvent`] for command/navigation mode by translating 2-beolsik Hangul jamo
/// `KeyCode::Char` values to their physical ASCII equivalents while preserving modifiers.
#[must_use]
pub fn normalize_ime_key(mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code {
        key.code = KeyCode::Char(normalize_ime_char(c));
    }
    key
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;

    use super::*;

    #[test]
    fn maps_all_26_basic_2beolsik_jamo_to_qwerty() {
        let pairs = [
            ('ㅂ', 'q'),
            ('ㅈ', 'w'),
            ('ㄷ', 'e'),
            ('ㄱ', 'r'),
            ('ㅅ', 't'),
            ('ㅛ', 'y'),
            ('ㅕ', 'u'),
            ('ㅑ', 'i'),
            ('ㅐ', 'o'),
            ('ㅔ', 'p'),
            ('ㅁ', 'a'),
            ('ㄴ', 's'),
            ('ㅇ', 'd'),
            ('ㄹ', 'f'),
            ('ㅎ', 'g'),
            ('ㅗ', 'h'),
            ('ㅓ', 'j'),
            ('ㅏ', 'k'),
            ('ㅣ', 'l'),
            ('ㅋ', 'z'),
            ('ㅌ', 'x'),
            ('ㅊ', 'c'),
            ('ㅍ', 'v'),
            ('ㅠ', 'b'),
            ('ㅜ', 'n'),
            ('ㅡ', 'm'),
        ];
        for (jamo, ascii) in pairs {
            assert_eq!(normalize_ime_char(jamo), ascii);
        }
        assert_eq!(normalize_ime_char('ㅃ'), 'Q');
        assert_eq!(normalize_ime_char('한'), '한');
        assert_eq!(normalize_ime_char('?'), '?');
    }

    #[test]
    fn preserves_modifiers_when_normalizing_key_event() {
        let ev = KeyEvent::new(KeyCode::Char('ㅅ'), KeyModifiers::CONTROL);
        let norm = normalize_ime_key(ev);
        assert_eq!(norm.code, KeyCode::Char('t'));
        assert_eq!(norm.modifiers, KeyModifiers::CONTROL);

        let alt_m = KeyEvent::new(KeyCode::Char('ㅡ'), KeyModifiers::ALT);
        let norm_alt = normalize_ime_key(alt_m);
        assert_eq!(norm_alt.code, KeyCode::Char('m'));
        assert_eq!(norm_alt.modifiers, KeyModifiers::ALT);
    }
}
