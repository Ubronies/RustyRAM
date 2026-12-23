//! Only presentation preferences; cleanup policies and service settings are separate.
pub(crate) fn apply(theme: crate::Theme<'_>, prefs: rustyram::settings::Appearance) {
    let p = prefs.clamped();
    theme.set_dark(match p.brightness {
        1 => true,
        2 => false,
        _ => rustyram::winsys::system_dark(),
    });
    theme.set_brightness(p.brightness as i32);
    theme.set_tray_mode(p.tray as i32);
    theme.set_tray_frame(p.tray_frame as i32);
    if let Some([back, text, fill, on, link]) = contrast_colors() {
        theme.set_contrast(true);
        theme.set_dark(lightness(back) < lightness(text));
        theme.set_hc_back(back);
        theme.set_hc_text(text);
        theme.set_hc_fill(fill);
        theme.set_hc_on(on);
        theme.set_hc_link(link);
    } else {
        theme.set_contrast(false);
    }
    theme.set_motion(p.motion);
    theme.set_system_motion(animations_enabled());
}
fn lightness(c: slint::Color) -> u32 {
    c.red() as u32 + c.green() as u32 + c.blue() as u32
}
/// Контрастная тема Windows: окно, текст, выделение, текст на нём, ссылка. None — обычная тема.
fn contrast_colors() -> Option<[slint::Color; 5]> {
    use windows_sys::Win32::Graphics::Gdi::GetSysColor;
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    // SAFETY: SPI_GETHIGHCONTRAST заполняет нашу структуру, её размер указан
    let on = unsafe {
        let mut h: HIGHCONTRASTW = std::mem::zeroed();
        h.cbSize = size_of::<HIGHCONTRASTW>() as u32;
        windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(0x42, h.cbSize, (&mut h as *mut HIGHCONTRASTW).cast(), 0) != 0
            && h.dwFlags & HCF_HIGHCONTRASTON != 0
    };
    // COLOR_WINDOW, WINDOWTEXT, HIGHLIGHT, HIGHLIGHTTEXT, HOTLIGHT; цвет приходит как 0x00BBGGRR
    on.then(|| [5, 8, 13, 14, 26].map(|i| {
        // SAFETY: без указателей
        let c = unsafe { GetSysColor(i) };
        slint::Color::from_rgb_u8(c as u8, (c >> 8) as u8, (c >> 16) as u8)
    }))
}
fn animations_enabled() -> bool {
    let mut on = 1i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to our initialized stack buffer.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            0x1042,
            0,
            (&mut on as *mut i32).cast(),
            0,
        ) == 0
            || on != 0
    }
}
