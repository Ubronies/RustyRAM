//! Горячая клавиша очистки строкой: «Ctrl+F1», «Ctrl+Shift+M». Сначала модификаторы, клавиша — последней.
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

/// (модификаторы для RegisterHotKey, виртуальный код). Без модификатора — None: голая клавиша отняла бы её у всех программ.
pub fn parse(s: &str) -> Option<(u32, u32)> {
    let parts: Vec<String> = s.split('+').map(|p| p.trim().to_ascii_uppercase()).collect();
    let (key, mods) = parts.split_last()?;
    let mut m = 0;
    for p in mods {
        let bit = match p.as_str() { "CTRL" => MOD_CONTROL, "ALT" => MOD_ALT, "SHIFT" => MOD_SHIFT, "WIN" => MOD_WIN, _ => return None };
        if m & bit != 0 { return None; }
        m |= bit;
    }
    if m == 0 { return None; }
    let vk = match key.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => *c as u32,
        [b'F', n @ ..] => match std::str::from_utf8(n).ok()?.parse::<u32>().ok()? { n @ 1..=24 => 0x70 + n - 1, _ => return None },
        _ => return None,
    };
    Some((m, vk))
}

/// Нажатое в поле горячей клавиши → строка для `parse`. `text` — как его даёт Slint (F1…F24 — U+F704…U+F71B).
/// Русские буквы — по их месту на клавиатуре. Без модификатора или без клавиши — None.
pub fn from_key(text: &str, ctrl: bool, alt: bool, shift: bool, win: bool) -> Option<String> {
    const RU: &str = "йцукенгшщзфывапролдячсмить";
    const EN: &str = "QWERTYUIOPASDFGHJKLZXCVBNM";
    let mut it = text.chars();
    let (c, None) = (it.next()?, it.next()) else { return None };
    let key = match c {
        '\u{F704}'..='\u{F71B}' => format!("F{}", c as u32 - 0xF704 + 1),
        'a'..='z' | 'A'..='Z' | '0'..='9' => c.to_ascii_uppercase().to_string(),
        _ => RU.chars().position(|r| r == c.to_lowercase().next().unwrap_or(c)).map(|i| EN.chars().nth(i).unwrap().to_string())?,
    };
    if !(ctrl || alt || shift || win) { return None; }
    let mut s = String::new();
    for (on, name) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+"), (win, "Win+")] { if on { s.push_str(name); } }
    Some(s + &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_names() {
        assert_eq!(from_key("\u{F704}", true, false, false, false), Some("Ctrl+F1".into()));
        assert_eq!(from_key("m", true, false, true, false), Some("Ctrl+Shift+M".into()));
        assert_eq!(from_key("ь", true, true, false, false), Some("Ctrl+Alt+M".into()), "русская раскладка");
        assert_eq!(from_key("5", false, false, false, true), Some("Win+5".into()));
        assert_eq!(from_key("\u{F71B}", false, true, false, false), Some("Alt+F24".into()));
        assert_eq!(from_key("m", false, false, false, false), None, "без модификатора");
        assert_eq!(from_key("\u{0010}", true, false, false, false), None, "один Shift/Ctrl");
        for (t, c, a, sh, w) in [("\u{F704}", true, false, false, false), ("m", true, false, true, false)] {
            assert!(parse(&from_key(t, c, a, sh, w).unwrap()).is_some());
        }
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F1;

    #[test]
    fn hotkey_parse() {
        assert_eq!(parse("Ctrl+F1"), Some((MOD_CONTROL, VK_F1 as u32)));
        assert_eq!(parse("Ctrl+Shift+M"), Some((MOD_CONTROL | MOD_SHIFT, 'M' as u32)));
        assert_eq!(parse(" ctrl + alt + 5 "), Some((MOD_CONTROL | MOD_ALT, '5' as u32)));
        assert_eq!(parse("Win+F12"), Some((MOD_WIN, VK_F1 as u32 + 11)));
        assert_eq!(parse("F1+Ctrl"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("F1"), None);
        assert_eq!(parse("Ctrl+Ctrl"), None);
        assert_eq!(parse("Ctrl+F25"), None);
        assert_eq!(parse("Ctrl+Ё"), None);
    }
}
