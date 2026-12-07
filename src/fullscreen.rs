//! Игра или видео на весь экран: пока так, автоочистка ждёт (сброс кэша посреди игры — это подтормаживания).
use windows_sys::Win32::Foundation::RECT;

/// Окно целиком закрывает монитор.
fn covers(win: RECT, mon: RECT) -> bool {
    win.left <= mon.left && win.top <= mon.top && win.right >= mon.right && win.bottom >= mon.bottom
}

/// Полный экран: окно закрывает монитор и без заголовка (развёрнутое окно с заголовком при автоскрытии панели задач — не в счёт).
fn fullscreen(win: RECT, mon: RECT, style: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_CAPTION;
    covers(win, mon) && style & WS_CAPTION != WS_CAPTION
}

/// Окно переднего плана — полноэкранное приложение на своём мониторе (а не рабочий стол или панель задач).
pub fn foreground_is_fullscreen() -> bool {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect};
    // SAFETY: окно переднего плана проверено на null; буферы и структуры — выходные, нужного размера
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null() { return false; }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32).max(0) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&cls.as_str()) { return false; }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(h, &mut r) == 0 { return false; }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 { return false; }
        fullscreen(r, mi.rcMonitor, GetWindowLongW(h, GWL_STYLE) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT { RECT { left, top, right, bottom } }

    #[test]
    fn covers_whole_monitor_only() {
        let mon = r(0, 0, 2560, 1440);
        assert!(covers(r(0, 0, 2560, 1440), mon));
        // развёрнутое окно над панелью задач — не полный экран
        assert!(!covers(r(0, 0, 2560, 1392), mon));
        assert!(covers(r(-8, -8, 2568, 1448), mon));
    }

    #[test]
    fn maximized_window_with_title_bar_is_not_fullscreen() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_POPUP};
        let mon = r(0, 0, 2560, 1440);
        // панель задач скрывается сама — развёрнутое окно закрывает весь монитор
        assert!(!fullscreen(r(-8, -8, 2568, 1448), mon, WS_CAPTION));
        assert!(fullscreen(mon, mon, WS_POPUP));
    }
}
