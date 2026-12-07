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

#[cfg(test)]
mod tests {
    use super::*;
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
