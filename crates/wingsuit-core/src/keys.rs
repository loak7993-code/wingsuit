//! Key combo parsing shared by the action model and the platform backends.

/// Modifier keys held while a key is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Mods {
    pub fn is_none(&self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.meta
    }

    pub fn labels(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.ctrl {
            v.push("ctrl");
        }
        if self.alt {
            v.push("alt");
        }
        if self.shift {
            v.push("shift");
        }
        if self.meta {
            v.push("super");
        }
        v
    }
}

/// A normalised key combo such as `ctrl + shift + n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    pub mods: Mods,
    /// Normalised key name, see [normalize_key].
    pub key: String,
}

impl KeyCombo {
    /// The risk this combo implies on its own, before any context.
    pub fn implied_risk(&self) -> Option<crate::action::Risk> {
        use crate::action::Risk;
        let k = self.key.as_str();
        if self.mods.shift && (k == "delete" || k == "backspace") {
            Some(Risk::Delete)
        } else if self.mods.ctrl && self.mods.alt && k == "delete" {
            Some(Risk::System)
        } else {
            None
        }
    }

    pub fn describe(&self) -> String {
        let mut parts = self.mods.labels();
        parts.push(self.key.as_str());
        parts.join("+")
    }
}

const NAMED_KEYS: &[&str] = &[
    "enter",
    "esc",
    "tab",
    "space",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "left",
    "right",
    "up",
    "down",
    "capslock",
    "printscreen",
    "pause",
    "menu",
    "numlock",
    "scrolllock",
];

/// Maps a user or model supplied key name to the canonical name.
pub fn normalize_key(name: &str) -> Option<String> {
    let k = name.trim().to_ascii_lowercase();
    if k.is_empty() {
        return None;
    }
    let named = match k.as_str() {
        "return" => "enter",
        "escape" => "esc",
        "del" => "delete",
        "pgup" | "page_up" | "prior" => "pageup",
        "pgdn" | "pgdown" | "page_down" | "next" => "pagedown",
        "arrowup" | "up_arrow" | "arrow_up" => "up",
        "arrowdown" | "down_arrow" | "arrow_down" => "down",
        "arrowleft" | "left_arrow" | "arrow_left" => "left",
        "arrowright" | "right_arrow" | "arrow_right" => "right",
        "caps_lock" | "caps" => "capslock",
        "print" | "prtsc" | "prtscr" | "print_screen" | "screenshot" => "printscreen",
        "break" => "pause",
        "windows" | "win" | "super" | "cmd" | "command" | "meta" => "super",
        "-" | "_" | "minus" => "minus",
        "=" | "+" | "plus" | "equal" => "equal",
        "[" | "{" | "bracketleft" | "lbracket" => "bracketleft",
        "]" | "}" | "bracketright" | "rbracket" => "bracketright",
        "\\" | "|" | "backslash" => "backslash",
        ";" | ":" | "semicolon" => "semicolon",
        "'" | "\"" | "quote" | "apostrophe" => "apostrophe",
        "," | "<" | "comma" => "comma",
        "." | ">" | "period" | "dot" => "period",
        "/" | "?" | "slash" => "slash",
        "`" | "~" | "grave" | "backtick" | "section" => "grave",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let function_key = k
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u32>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    let single = k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric());
    (single || function_key || NAMED_KEYS.contains(&k.as_str())).then_some(k)
}

/// Parses combos such as 'ctrl+s', 'Ctrl + Shift + N', 'alt+Return', '+' or 'ctrl++'.
pub fn parse_combo(input: &str) -> Result<KeyCombo, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("empty key combo".into());
    }
    let plus = raw == "+" || raw.ends_with("++");
    if raw == "+" {
        return Ok(KeyCombo {
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            key: "equal".into(),
        });
    }
    let dangling = raw.ends_with('+') && !plus;
    let mut parts: Vec<&str> = raw.split('+').map(str::trim).collect();
    while parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    let mut mods = Mods::default();
    let mut key: Option<String> = None;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return Err(format!("unexpected '+' in {raw:?}"));
        }
        let p = part.to_ascii_lowercase();
        match p.as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "alt" | "option" | "opt" => mods.alt = true,
            "shift" => mods.shift = true,
            "super" | "meta" | "win" | "windows" | "cmd" | "command" => mods.meta = true,
            _ => {
                if i != parts.len() - 1 {
                    return Err(format!("{part:?} is not a modifier (in {raw:?})"));
                }
                if key.is_some() {
                    return Err(format!("two keys in {raw:?}"));
                }
                key = Some(normalize_key(&p).ok_or_else(|| format!("unknown key {part:?}"))?);
            }
        }
    }
    if plus {
        mods.shift = true;
        return Ok(KeyCombo {
            mods,
            key: "equal".into(),
        });
    }
    if dangling {
        return Err(format!("no key after the final '+' in {raw:?}"));
    }
    // A lone modifier name presses that modifier key by itself.
    if parts.len() == 1 && key.is_none() {
        let lower = parts[0].to_ascii_lowercase();
        let name = match lower.as_str() {
            "super" | "meta" | "win" | "windows" | "cmd" | "command" => "super",
            other => other,
        };
        return Ok(KeyCombo {
            mods: Mods::default(),
            key: name.to_string(),
        });
    }
    Ok(KeyCombo {
        mods,
        key: key.ok_or_else(|| format!("no key in {raw:?}"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_combos() {
        let c = parse_combo("Ctrl + Shift + N").unwrap();
        assert!(c.mods.ctrl && c.mods.shift && !c.mods.alt);
        assert_eq!(c.key, "n");
        assert_eq!(parse_combo("alt+Return").unwrap().key, "enter");
        assert_eq!(parse_combo("super").unwrap().key, "super");
        assert!(parse_combo("+").unwrap().mods.shift);
        assert_eq!(
            parse_combo("ctrl++").unwrap().describe(),
            "ctrl+shift+equal"
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_combo("").is_err());
        assert!(parse_combo("ctrl+").is_err());
        assert!(parse_combo("ctrl+notakey").is_err());
        assert!(parse_combo("fn+f4").is_err());
        assert!(parse_combo("a+b").is_err());
    }

    #[test]
    fn flags_destructive_combos() {
        assert_eq!(
            parse_combo("shift+Delete").unwrap().implied_risk(),
            Some(crate::action::Risk::Delete)
        );
        assert_eq!(
            parse_combo("ctrl+alt+delete").unwrap().implied_risk(),
            Some(crate::action::Risk::System)
        );
        assert_eq!(parse_combo("ctrl+s").unwrap().implied_risk(), None);
    }
}
