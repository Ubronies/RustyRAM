//! Only presentation preferences; cleanup policies and service settings are separate.
pub(crate) fn apply(theme: crate::Theme<'_>, prefs: rustyram::settings::Appearance) {
    let p = prefs.clamped();
    theme.set_dark(match p.brightness {
        1 => true,
        2 => false,
        _ => rustyram::winsys::system_dark(),
    });
    theme.set_simple(p.simple);
    theme.set_signal(p.signal);
    theme.set_palette(p.palette as i32);
    theme.set_icon_family(p.icon_family as i32);
    theme.set_brightness(p.brightness as i32);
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
pub(crate) fn fit(w: &crate::SettingsWindow) {
    use slint::ComponentHandle;
    use windows_sys::Win32::Graphics::Gdi::*;
    // SAFETY: query this window's monitor work area. No system settings are changed.
    unsafe {
        let h = crate::popup::hwnd_of(w.window());
        let monitor = MonitorFromWindow(h as _, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let scale = w.window().scale_factor();
            let width =
                ((info.rcWork.right - info.rcWork.left - 40) as f32 / scale).clamp(600., 1040.);
            let height =
                ((info.rcWork.bottom - info.rcWork.top - 64) as f32 / scale).clamp(400., 740.);
            w.set_fit_width(width);
            w.set_fit_height(height);
            w.window().set_size(slint::LogicalSize::new(width, height));
        }
    }
}
