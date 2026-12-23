//! Общее для окон программы: где и какими они создаются, скруглённые углы, значки программ и подписи чисел.
use rustyram::{trayicon, winsys};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use windows_sys::Win32::Foundation::RECT;

const MB: u64 = 1024 * 1024;

/// x, y, ширина, высота (физ. пиксели) и нужна ли кнопка на панели задач.
type Place = (i32, i32, i32, i32, bool);

thread_local! {
    /// Где и какого размера родится следующее окно.
    static PLACE: Cell<Option<Place>> = const { Cell::new(None) };
}

/// Следующее создаваемое окно сразу появится здесь, а не мелькнёт по центру экрана.
pub fn place_next((x, y): (i32, i32), (w, h): (i32, i32), taskbar: bool) { PLACE.with(|p| p.set(Some((x, y, w, h, taskbar)))); }

/// Ловушка Slint на создание окна. Рамки Windows нет ни у одного: шапку и углы рисуем сами.
pub fn window_attributes(a: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::{dpi, platform::windows::WindowAttributesExtWindows};
    match PLACE.with(Cell::take) {
        Some((x, y, w, h, taskbar)) => a.with_position(dpi::PhysicalPosition::new(x, y)).with_inner_size(dpi::PhysicalSize::new(w as u32, h as u32))
            .with_decorations(false).with_skip_taskbar(!taskbar),
        None => a,
    }
}

/// HWND окна Slint (0, пока winit-окно не создано).
pub fn hwnd_of(w: &slint::Window) -> isize {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    w.with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }).unwrap_or(0)
}

/// Рабочая область монитора у точки и его масштаб (1.0 = 96 dpi).
pub fn monitor_at(r: &RECT) -> (RECT, f32) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    // SAFETY: выходные структуры нужного размера
    unsafe {
        let mon = MonitorFromRect(r, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcWork, dx.max(96) as f32 / 96.0)
    }
}

/// Точка под мышью — прямоугольником 1 × 1.
pub fn cursor() -> RECT {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: выходная структура
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
    RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
}

/// Углы и край в Windows 11 — системные; в Windows 10 такого атрибута нет, углы там скруглены прозрачностью самого окна.
pub fn round(w: &slint::Window) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    // SAFETY: своё окно; DWMWA_WINDOW_CORNER_PREFERENCE = 33, 2 — скруглить; значение на 4 байта
    unsafe { DwmSetWindowAttribute(hwnd_of(w) as _, 33, (&2i32 as *const i32).cast(), 4) };
}

/// На передний план; право на это даёт щелчок по трею или второй экземпляр (AllowSetForegroundWindow).
pub fn to_front(w: &slint::Window) {
    // SAFETY: своё окно
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd_of(w) as _) };
}

/// Окно умирает в цикле событий чуть позже — поджимаем себя, когда оно уже ушло
/// (смешно было бы чистильщику памяти её держать).
pub fn trim_self_later() {
    slint::Timer::single_shot(Duration::from_millis(300), || {
        // SAFETY: свой процесс
        unsafe {
            use windows_sys::Win32::System::{ProcessStatus::K32EmptyWorkingSet, Threading::GetCurrentProcess};
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    });
}

/// «1 234 МБ» — тысячи через неразрывный пробел.
pub fn fmt_mb(bytes: u64) -> String {
    let s = (bytes / MB).to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) { out.push('\u{a0}'); }
        out.push(c);
    }
    out + "\u{a0}МБ"
}

/// «640 МБ», с гигабайта — «2,4 ГБ».
pub fn fmt_size(bytes: u64) -> String {
    if bytes >= 1024 * MB { format!("{}\u{a0}ГБ", trayicon::gb(bytes)) } else { fmt_mb(bytes) }
}

/// Отметка у строки после «Выгрузить лишнее»: (текст, удалось).
pub fn trim_badge(freed: Option<u64>) -> (String, bool) {
    match freed {
        Some(b) if b >= MB => (format!("−{}", fmt_size(b)), true),
        Some(_) => ("лишнего нет".into(), true),
        None => ("нет доступа".into(), false),
    }
}

/// «только что», «5 мин назад», «3 ч назад».
pub fn ago(secs: u64) -> String {
    match secs {
        0..60 => "только что".into(),
        60..3600 => format!("{} мин назад", secs / 60),
        _ => format!("{} ч назад", secs / 3600),
    }
}

/// Значок программы по пути к exe; каждый достаём из Windows один раз за запуск.
pub fn proc_icon(path: &str) -> slint::Image {
    thread_local! { static CACHE: RefCell<std::collections::HashMap<String, slint::Image>> = RefCell::default(); }
    CACHE.with(|c| c.borrow_mut().entry(path.to_string()).or_insert_with(|| {
        winsys::file_icon_rgba(path).map(|(side, px)| {
            slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, side, side))
        }).unwrap_or_default()
    }).clone())
}

/// Название программы, как в диспетчере задач («Microsoft Edge»); у exe его нет — имя файла без «.exe».
pub fn proc_name(file: &str, path: &str) -> String {
    thread_local! { static CACHE: RefCell<std::collections::HashMap<String, Option<String>>> = RefCell::default(); }
    CACHE.with(|c| c.borrow_mut().entry(path.to_string()).or_insert_with(|| winsys::file_description(path)).clone())
        .unwrap_or_else(|| file.strip_suffix(".exe").or(file.strip_suffix(".EXE")).unwrap_or(file).to_string())
}

/// Щит UAC из Windows для кнопок «нужны права администратора»; не достали — пусто (кнопка нарисует знак шрифтом).
pub fn shield() -> slint::Image {
    thread_local! { static IMG: slint::Image = winsys::shield_rgba().map(|(side, px)| {
        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, side, side))
    }).unwrap_or_default(); }
    IMG.with(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mb_grouped() {
        assert_eq!(fmt_mb(1234 * MB), "1\u{a0}234\u{a0}МБ");
        assert_eq!(fmt_mb(56 * MB), "56\u{a0}МБ");
    }

    #[test]
    fn sizes_and_ages() {
        assert_eq!(fmt_size(640 * MB), "640\u{a0}МБ");
        assert_eq!(fmt_size(2458 * MB), "2,4\u{a0}ГБ");
        assert_eq!(trim_badge(Some(640 * MB)), ("−640\u{a0}МБ".to_string(), true));
        assert_eq!(trim_badge(Some(MB / 2)), ("лишнего нет".to_string(), true));
        assert_eq!(trim_badge(None), ("нет доступа".to_string(), false));
        assert_eq!(ago(5), "только что");
        assert_eq!(ago(5 * 60 + 10), "5 мин назад");
        assert_eq!(ago(3 * 3600), "3 ч назад");
    }

    #[test]
    fn names_from_exe_or_file() {
        assert_eq!(proc_name("нет-такой.exe", r"C:\нет-такой.exe"), "нет-такой");
        let explorer = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into()) + r"\explorer.exe";
        let n = proc_name("explorer.exe", &explorer);
        assert!(!n.is_empty() && n != "explorer", "у Проводника есть своё название: {n}");
    }
}
