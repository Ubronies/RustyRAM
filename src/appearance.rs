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
    theme.set_motion(p.motion);
    theme.set_system_motion(animations_enabled());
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
