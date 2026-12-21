//! Linux keycodes and a US-layout table for typing. The portal's libei
//! channel takes evdev keycodes (shifted by 8 on KDE, see crate::eis); text
//! is typed as key presses because libei has no keysym interface.

use wingsuit_core::keys::{KeyCombo, Mods, parse_combo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub mods: Mods,
    pub code: u32,
}

pub const ESC: u32 = 1;
pub const NUMBERS: [u32; 10] = [11, 2, 3, 4, 5, 6, 7, 8, 9, 10];
pub const MINUS: u32 = 12;
pub const EQUAL: u32 = 13;
pub const BACKSPACE: u32 = 14;
pub const TAB: u32 = 15;
pub const ENTER: u32 = 28;
pub const LEFT_CTRL: u32 = 29;
pub const LEFT_SHIFT: u32 = 42;
pub const LEFT_ALT: u32 = 56;
pub const SPACE: u32 = 57;
pub const CAPSLOCK: u32 = 58;
pub const F1: u32 = 59;
pub const KP_ENTER: u32 = 96;
pub const SYSRQ: u32 = 99;
pub const NUMLOCK: u32 = 69;
pub const SCROLLLOCK: u32 = 70;
pub const HOME: u32 = 102;
pub const UP: u32 = 103;
pub const PAGE_UP: u32 = 104;
pub const LEFT: u32 = 105;
pub const RIGHT: u32 = 106;
pub const END: u32 = 107;
pub const DOWN: u32 = 108;
pub const PAGE_DOWN: u32 = 109;
pub const INSERT: u32 = 110;
pub const DELETE: u32 = 111;
pub const PAUSE: u32 = 119;
pub const LEFT_META: u32 = 125;
pub const COMPOSE: u32 = 127;

fn letter(c: char) -> u32 {
    match c {
        'q' => 16,
        'w' => 17,
        'e' => 18,
        'r' => 19,
        't' => 20,
        'y' => 21,
        'u' => 22,
        'i' => 23,
        'o' => 24,
        'p' => 25,
        'a' => 30,
        's' => 31,
        'd' => 32,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'z' => 44,
        'x' => 45,
        'c' => 46,
        'v' => 47,
        'b' => 48,
        'n' => 49,
        'm' => 50,
        _ => 0,
    }
}

/// Evdev keycode for a normalised key name (see wingsuit_core::keys).
pub fn evdev(name: &str) -> Option<u32> {
    let first = name.chars().next()?;
    if name.len() == 1 && first.is_ascii_alphabetic() {
        return Some(letter(first.to_ascii_lowercase()));
    }
    if name.len() == 1 && first.is_ascii_digit() {
        return NUMBERS.get(first as usize - '0' as usize).copied();
    }
    if let Some(n) = name.strip_prefix('f').and_then(|r| r.parse::<u32>().ok()) {
        return match n {
            1..=10 => Some(F1 + n - 1),
            11 => Some(87),
            12 => Some(88),
            13..=24 => Some(183 + n - 13),
            _ => None,
        };
    }
    Some(match name {
        "esc" => ESC,
        "enter" => ENTER,
        "tab" => TAB,
        "space" => SPACE,
        "backspace" => BACKSPACE,
        "delete" => DELETE,
        "insert" => INSERT,
        "home" => HOME,
        "end" => END,
        "pageup" => PAGE_UP,
        "pagedown" => PAGE_DOWN,
        "left" => LEFT,
        "right" => RIGHT,
        "up" => UP,
        "down" => DOWN,
        "capslock" => CAPSLOCK,
        "printscreen" => SYSRQ,
        "pause" => PAUSE,
        "menu" => COMPOSE,
        "numlock" => NUMLOCK,
        "scrolllock" => SCROLLLOCK,
        "minus" => MINUS,
        "equal" => EQUAL,
        "bracketleft" => 26,
        "bracketright" => 27,
        "backslash" => 43,
        "semicolon" => 39,
        "apostrophe" => 40,
        "grave" => 41,
        "comma" => 51,
        "period" => 52,
        "slash" => 53,
        "ctrl" => LEFT_CTRL,
        "shift" => LEFT_SHIFT,
        "alt" => LEFT_ALT,
        "super" => LEFT_META,
        _ => return None,
    })
}

/// Modifiers as keycodes, in press order.
pub fn mod_codes(mods: &Mods) -> Vec<u32> {
    let mut v = Vec::new();
    if mods.ctrl {
        v.push(LEFT_CTRL);
    }
    if mods.alt {
        v.push(LEFT_ALT);
    }
    if mods.shift {
        v.push(LEFT_SHIFT);
    }
    if mods.meta {
        v.push(LEFT_META);
    }
    v
}

/// A key combo resolved to keycodes.
pub fn chord(combo: &KeyCombo) -> Result<Chord, String> {
    let code = evdev(&combo.key).ok_or_else(|| format!("no keycode for key {}", combo.key))?;
    Ok(Chord {
        mods: combo.mods,
        code,
    })
}

pub fn parse(text: &str) -> Result<Chord, String> {
    chord(&parse_combo(text)?)
}

/// The keystroke that types one character on a US layout.
pub fn for_char(c: char) -> Option<Chord> {
    let shift = |code| {
        Some(Chord {
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            code,
        })
    };
    if c.is_ascii_lowercase() {
        return Some(Chord {
            mods: Mods::default(),
            code: letter(c),
        });
    }
    if c.is_ascii_uppercase() {
        return shift(letter(c.to_ascii_lowercase()));
    }
    if c.is_ascii_digit() {
        return NUMBERS
            .get(c as usize - '0' as usize)
            .copied()
            .map(|code| Chord {
                mods: Mods::default(),
                code,
            });
    }
    Some(match c {
        '\n' | '\r' => Chord {
            mods: Mods::default(),
            code: ENTER,
        },
        '\t' => Chord {
            mods: Mods::default(),
            code: TAB,
        },
        ' ' => Chord {
            mods: Mods::default(),
            code: SPACE,
        },
        '-' => Chord {
            mods: Mods::default(),
            code: MINUS,
        },
        '_' => shift(MINUS)?,
        '=' => Chord {
            mods: Mods::default(),
            code: EQUAL,
        },
        '+' => shift(EQUAL)?,
        '[' => Chord {
            mods: Mods::default(),
            code: 26,
        },
        '{' => shift(26)?,
        ']' => Chord {
            mods: Mods::default(),
            code: 27,
        },
        '}' => shift(27)?,
        '\\' => Chord {
            mods: Mods::default(),
            code: 43,
        },
        '|' => shift(43)?,
        ';' => Chord {
            mods: Mods::default(),
            code: 39,
        },
        ':' => shift(39)?,
        '\'' => Chord {
            mods: Mods::default(),
            code: 40,
        },
        '"' => shift(40)?,
        '\u{60}' => Chord {
            mods: Mods::default(),
            code: 41,
        },
        '~' => shift(41)?,
        ',' => Chord {
            mods: Mods::default(),
            code: 51,
        },
        '<' => shift(51)?,
        '.' => Chord {
            mods: Mods::default(),
            code: 52,
        },
        '>' => shift(52)?,
        '/' => Chord {
            mods: Mods::default(),
            code: 53,
        },
        '?' => shift(53)?,
        '!' => shift(NUMBERS[1])?,
        '@' => shift(NUMBERS[2])?,
        '#' => shift(NUMBERS[3])?,
        '$' => shift(NUMBERS[4])?,
        '%' => shift(NUMBERS[5])?,
        '^' => shift(NUMBERS[6])?,
        '&' => shift(NUMBERS[7])?,
        '*' => shift(NUMBERS[8])?,
        '(' => shift(NUMBERS[9])?,
        ')' => shift(NUMBERS[0])?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_named_keys_and_letters() {
        assert_eq!(evdev("a"), Some(30));
        assert_eq!(evdev("5"), Some(6));
        assert_eq!(evdev("f5"), Some(63));
        assert_eq!(evdev("f12"), Some(88));
        assert_eq!(evdev("enter"), Some(28));
        assert_eq!(evdev("esc"), Some(1));
        assert_eq!(evdev("whatever"), None);
        let c = parse("ctrl+shift+n").unwrap();
        assert_eq!((c.code, c.mods.ctrl, c.mods.shift), (49, true, true));
        assert_eq!(mod_codes(&c.mods), vec![LEFT_CTRL, LEFT_SHIFT]);
    }

    #[test]
    fn types_ascii() {
        assert_eq!(for_char('a').unwrap().code, 30);
        assert!(for_char('A').unwrap().mods.shift);
        assert_eq!(
            for_char('!').unwrap(),
            Chord {
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
                code: 2
            }
        );
        assert_eq!(for_char('\n').unwrap().code, ENTER);
        assert!(
            for_char('é').is_none(),
            "non-US characters are reported, not guessed"
        );
        assert!(for_char('~').is_some());
        assert_eq!(for_char('\u{60}').unwrap().code, 41);
    }
}
