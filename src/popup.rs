//! Поп-ап над треем. Живёт, только пока открыт: при закрытии окно уничтожается,
//! а программа отдаёт память окна системе (смешно было бы чистильщику памяти её держать).
use crate::app::{self, Shared};
use crate::{Popup, ProcRow, Theme};
use rustyram::{history, mem, procs, trayicon, winsys};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// Размер окна в логических пикселях — как в popup.slint.
const SIZE: (f32, f32) = (392.0, 600.0);
/// Размер графика — как в popup.slint (ширина окна минус поля).
const GRAPH: (f32, f32) = (308.0, 64.0);
const MB: u64 = 1024 * 1024;

thread_local! {
    static WIN: RefCell<Option<Popup>> = const { RefCell::new(None) };
    static FOCUS_TIMER: slint::Timer = slint::Timer::default();
    /// Когда закрылся из-за потери фокуса: клик по значку сначала снимает фокус, потом приходит в трей —
    /// без этого поп-ап закрывался бы и тут же открывался снова.
    static CLOSED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Куда поставить следующее создаваемое окно (физ. пиксели): берёт ловушка `window_attributes`.
    static PLACE: Cell<Option<(i32, i32, u32, u32)>> = const { Cell::new(None) };
    /// Что знаем о службе: (состояние для popup.slint, служба считает нас администратором).
    static SVC: Cell<(i32, bool)> = const { Cell::new((0, false)) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Ловушка Slint на создание окна: поп-ап сразу рождается на своём месте, без рамки и кнопки на панели задач.
pub fn window_attributes(a: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::{dpi, platform::windows::WindowAttributesExtWindows};
    match PLACE.with(Cell::take) {
        Some((x, y, w, h)) => a.with_position(dpi::PhysicalPosition::new(x, y)).with_inner_size(dpi::PhysicalSize::new(w, h))
            .with_decorations(false).with_skip_taskbar(true),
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

pub fn is_open() -> bool { WIN.with(|w| w.borrow().is_some()) }

/// Клик по значку: открыть или закрыть.
pub fn toggle(app: &Shared) {
    if is_open() { return close(); }
    if CLOSED_AT.with(Cell::get).is_some_and(|t| t.elapsed() < Duration::from_millis(400)) { return; }
    show(app);
}

/// Прямоугольник значка, рабочая область его монитора и масштаб (1.0 = 96 dpi).
pub(crate) fn anchor() -> (windows_sys::Win32::Foundation::RECT, windows_sys::Win32::Foundation::RECT, f32) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let icon = crate::tray::icon_rect().unwrap_or_else(|| {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: выходная структура
        unsafe { GetCursorPos(&mut p) };
        RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
    });
    // SAFETY: выходные структуры нужного размера
    unsafe {
        let mon = MonitorFromRect(&icon, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (icon, mi.rcWork, dx.max(96) as f32 / 96.0)
    }
}

/// Consumed by the next Slint window on the UI thread.
pub(crate) fn prepare_placement(place: Option<(i32, i32, u32, u32)>) {
    PLACE.with(|p| p.set(place));
}

/// Тёмная тема окна, Acrylic как у системных всплывающих окон и скруглённые углы (Windows 11; на 10 — false).
fn chrome(w: &slint::Window, dark: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let h = hwnd_of(w);
    if h == 0 { return false; }
    let (dark, acrylic, round) = (dark as i32, 3i32, 2i32);
    // SAFETY: hwnd живой; DWMWA_USE_IMMERSIVE_DARK_MODE = 20, DWMWA_WINDOW_CORNER_PREFERENCE = 33 (2 — скруглить),
    // DWMWA_SYSTEMBACKDROP_TYPE = 38 (3 — Acrylic для временных окон); значения по 4 байта
    unsafe {
        DwmSetWindowAttribute(h as _, 20, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(h as _, 33, (&round as *const i32).cast(), 4);
        DwmSetWindowAttribute(h as _, 38, (&acrylic as *const i32).cast(), 4) == 0
    }
}

fn show(app: &Shared) {
    let (icon, work, scale) = anchor();
    let height=SIZE.1.min(((work.bottom-work.top-24) as f32 / scale).max(120.0));
    let size = ((SIZE.0 * scale).round() as i32, (height * scale).round() as i32);
    let (x, y) = trayicon::place(icon, work, size);
    PLACE.with(|p| p.set(Some((x, y, size.0 as u32, size.1 as u32))));
    let w = match Popup::new() { Ok(w) => w, Err(e) => return rustyram::applog::log(&format!("поп-ап: {e}")) };
    w.set_fit_height(height);
    let dark = winsys::system_dark();
    w.global::<Theme>().set_dark(dark);
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.global::<Theme>().set_shield(shield());
    let a = app.clone();
    w.on_clean(move || app::start_clean(&a));
    let a = app.clone();
    w.on_settings(move || { close(); app::open_settings(&a); });
    let a = app.clone();
    w.on_trim(move |pid| app::trim(&a, pid as u32));
    let a = app.clone();
    w.on_install(move || install(&a));
    w.on_dismiss(close);
    WIN.with(|c| *c.borrow_mut() = Some(w.clone_strong()));
    NOTE.with(|n| n.borrow_mut().clear());
    SVC.with(|s| s.set((0, false)));
    refresh(app);
    check_service();
    let _ = w.show();
    w.window().set_position(slint::PhysicalPosition::new(x, y));
    w.set_acrylic(chrome(w.window(), dark));
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    // SAFETY: своё окно — на передний план, чтобы клик мимо снимал с него фокус
    unsafe { SetForegroundWindow(hwnd_of(w.window()) as _) };
    // у окна Slint нет события «потерял фокус» — смотрим сами
    let (ww, mut st) = (w.as_weak(), Focus::default());
    FOCUS_TIMER.with(|t| t.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(w) = ww.upgrade() else { return };
        let h = hwnd_of(w.window());
        // SAFETY: без аргументов
        let fg = unsafe { GetForegroundWindow() } as isize;
        match st.tick(h != 0 && fg == h) {
            Tick::Keep => {}
            // SAFETY: своё окно
            Tick::Refocus => unsafe { SetForegroundWindow(h as _); },
            Tick::Hide => { close(); CLOSED_AT.with(|c| c.set(Some(Instant::now()))); }
        }
    }));
}

/// Закрыть и уничтожить окно, а освободившуюся память программы отдать системе.
pub fn close() {
    FOCUS_TIMER.with(|t| t.stop());
    let Some(w) = WIN.with(|w| w.borrow_mut().take()) else { return };
    let _ = w.hide();
    drop(w);
    trim_self_later();
}

/// Окно умирает в цикле событий чуть позже — поджимаем себя, когда оно уже ушло.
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

/// Отметка у строки после «Поджать»: (текст, удалось).
pub fn trim_badge(freed: Option<u64>) -> (String, bool) {
    match freed {
        Some(b) if b >= MB => (format!("−{}", fmt_size(b)), true),
        Some(_) => ("уже поджато".into(), true),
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

/// Шкала-планка: (доля кэша, «Программы», «Кэш», «Свободно»). Кэш — та часть доступной памяти,
/// что держит Windows (список ожидания); свободно — остальное.
pub fn gauge(st: &mem::Status) -> (f32, String, String, String) {
    let cache = st.cache.min(st.avail);
    let share = if st.total == 0 { 0.0 } else { cache as f32 / st.total as f32 };
    (share, fmt_size(st.used()), fmt_size(cache), fmt_size(st.avail - cache))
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

/// Только «Очищаю…» на кнопке — сразу по нажатию, без пересчёта процессов (он и задерживал отклик).
pub fn set_busy(busy: bool) {
    WIN.with(|w| if let Some(w) = w.borrow().as_ref() { w.set_busy(busy) });
}

/// Свежие цифры в открытый поп-ап (раз в тик трея и после действий).
pub fn refresh(app: &Shared) {
    let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) else { return };
    let st = mem::status();
    let a = app.borrow();
    crate::appearance::apply(w.global::<Theme>(), a.settings.appearance);
    w.set_pct(st.load_pct as i32);
    w.set_used(format!("{} из {} ГБ", trayicon::gb(st.used()), trayicon::gb(st.total)).into());
    w.set_level(match trayicon::level(st.load_pct, a.settings.warn_pct, a.settings.danger_pct) {
        trayicon::Level::Normal => 0, trayicon::Level::Warn => 1, trayicon::Level::Danger => 2,
    });
    let (cache, used, cached, free) = gauge(&st);
    w.set_cache(cache);
    w.set_used_gb(used.into());
    w.set_cache_gb(cached.into());
    w.set_free_gb(free.into());
    let (line, area) = history::graph_path(&a.hist.values(), a.hist.cap(), GRAPH.0, GRAPH.1);
    w.set_line(line.into());
    w.set_area(area.into());
    // порядок — по выделенной памяти (поджатие её не меняет, строка не прыгает), число — сколько сейчас в ОЗУ
    let rows: Vec<ProcRow> = procs::top(&procs::own(), 4).into_iter().map(|p| {
        let (badge, badge_ok) = a.badge(p.pid);
        ProcRow { pid: p.pid as i32, name: p.name.strip_suffix(".exe").unwrap_or(&p.name).into(), mb: fmt_size(p.ws).into(), badge: badge.into(), badge_ok,
            leak: a.leaks.contains(&p.pid), icon: proc_icon(&p.path) }
    }).collect();
    w.set_procs(ModelRc::new(VecModel::from(rows)));
    w.set_busy(a.busy);
    let (freed, ago) = a.last_clean_text();
    w.set_freed(freed.into());
    w.set_freed_ago(ago.into());
    let (svc, admin) = SVC.with(Cell::get);
    w.set_svc(svc);
    let note = NOTE.with(|n| n.borrow().clone());
    w.set_note(if !note.is_empty() { note } else { hint(svc, admin, a.settings.areas.needs_service() && !winsys::is_elevated()).to_string() }.into());
}

/// Подсказка под кнопкой: что будет почищено при нынешней службе и правах.
fn hint(svc: i32, admin: bool, needs_service: bool) -> &'static str {
    match (svc, needs_service) {
        (2 | 4 | 7, true) => "Без службы чищу только ваши программы",
        (3, _) => "Служба устарела — обновите её",
        (6, _) => "Служба новее программы — обновите программу",
        (1, true) if !admin => "Системную память чистит служба сама, вручную — администратор",
        _ => "",
    }
}

/// Итог очистки — строкой под кнопкой, пока поп-ап открыт.
pub fn cleaned(app: &Shared, text: String) {
    NOTE.with(|n| *n.borrow_mut() = text);
    refresh(app);
}

/// Состояние службы спрашиваем в фоне: зависшая служба держала бы окно до 2 с.
fn check_service() {
    std::thread::spawn(|| {
        let s = app::service_state();
        let _ = slint::invoke_from_event_loop(move || {
            SVC.with(|c| c.set(s));
            app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { refresh(a) });
        });
    });
}

/// «Установить службу»: запуск себя же с `--install-service` через UAC, потом — спросить службу заново.
/// Щит UAC из Windows для кнопок «нужны права администратора»; не достали — пусто (кнопка нарисует знак шрифтом).
pub fn shield() -> slint::Image {
    thread_local! { static IMG: slint::Image = winsys::shield_rgba().map(|(side, px)| {
        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, side, side))
    }).unwrap_or_default(); }
    IMG.with(Clone::clone)
}

/// Установить, обновить или запустить остановленную службу — через UAC.
fn install(app: &Shared) {
    let arg = if SVC.with(|s| s.get().0) == 7 { "--restart-service".to_string() } else { crate::app::install_service_arg(app) };
    SVC.with(|s| s.set((5, false)));
    refresh(app);
    std::thread::spawn(move || {
        let ok = std::env::current_exe().ok().and_then(|exe| winsys::run_elevated(&exe, &arg));
        let _ = slint::invoke_from_event_loop(move || {
            if ok != Some(0) {
                NOTE.with(|n| *n.borrow_mut() = if ok.is_none() { "Отменено".into() } else { "Не получилось — подробности в service.log".into() });
            }
            check_service();
        });
    });
}

#[derive(Debug, PartialEq)]
enum Tick { Keep, Refocus, Hide }

/// Когда прятать поп-ап: только что созданное окно получает фокус не сразу —
/// прятать «потерю фокуса», которой ещё не было, нельзя (иначе первый клик по значку ничего не показывает).
#[derive(Default)]
struct Focus { seen: bool, tries: u32 }

impl Focus {
    fn tick(&mut self, focused: bool) -> Tick {
        if focused { self.seen = true; return Tick::Keep; }
        if self.seen { return Tick::Hide; }
        self.tries += 1;
        // ~1 с без фокуса — окно так и не стало активным, клик мимо не поймать; прячем
        if self.tries > 6 { Tick::Hide } else { Tick::Refocus }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_focus_before_hiding() {
        let mut st = Focus::default();
        assert_eq!(st.tick(false), Tick::Refocus);
        assert_eq!(st.tick(true), Tick::Keep);
        assert_eq!(st.tick(false), Tick::Hide);
        let mut st = Focus::default();
        let n = (0..20).take_while(|_| st.tick(false) == Tick::Refocus).count();
        assert!((3..20).contains(&n), "{n}");
    }

    /// Поп-ап рисуется в обеих темах; кадры — в target/popup-*.bmp.
    #[test]
    fn popup_renders() {
        crate::test_ui::init();
        for dark in [false, true] {
            let w = Popup::new().unwrap();
            w.global::<Theme>().set_dark(dark);
            w.global::<Theme>().set_motion(false);
            w.window().set_size(slint::PhysicalSize::new(392, 600));
            w.set_freed("2,4\u{a0}ГБ".into());
            w.set_freed_ago("только что".into());
            w.set_pct(83);
            w.set_used("13,3 из 16 ГБ".into());
            w.set_level(1);
            let mut ring = history::Ring::new(1800);
            for i in 0..1200 { ring.push((60.0 + 20.0 * (i as f32 / 90.0).sin()) as u8); }
            let (line, area) = history::graph_path(&ring.values(), 1800, GRAPH.0, GRAPH.1);
            w.set_line(line.into());
            w.set_area(area.into());
            let explorer = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into()) + r"\explorer.exe";
            let rows: Vec<ProcRow> = [("firefox", 2345), ("Telegram", 812), ("Code", 640), ("очень-длинное-имя-программы-с-хвостом", 88)]
                .iter().enumerate().map(|(i, (n, mb))| ProcRow { pid: i as i32, name: (*n).into(), mb: fmt_size(mb * MB).into(),
                    badge: if i == 1 { "−640\u{a0}МБ".into() } else { "".into() }, badge_ok: true, leak: i == 0,
                    icon: if i < 2 { proc_icon(&explorer) } else { Default::default() } }).collect();
            w.set_cache(0.06);
            w.set_used_gb("13,3\u{a0}ГБ".into());
            w.set_cache_gb("1\u{a0}ГБ".into());
            w.set_free_gb("1,7\u{a0}ГБ".into());
            w.set_procs(ModelRc::new(VecModel::from(rows)));
            w.global::<Theme>().set_shield(shield());
            w.set_svc(if dark { 7 } else { 2 });
            w.set_busy(dark); // тёмный снимок — с кнопкой «Очищаю…»
            w.set_note(hint(2, false, true).into());
            w.show().unwrap();
            let px = crate::test_ui::render(392, 600);
            let bg = px[392 * 2 + 196];
            assert!(px.iter().filter(|p| **p != bg).count() > 5000, "почти пусто");
            crate::test_ui::save_bmp(&format!("{}/target/popup-{}.bmp", env!("CARGO_MANIFEST_DIR"), if dark { "dark" } else { "light" }), 392, 600, &px);
        }
    }

    #[test]
    fn gauge_splits_memory() {
        const G: u64 = 1024 * MB;
        let st = mem::Status { total: 16 * G, avail: 6 * G, cache: 9 * G, ..Default::default() };
        let (share, used, cache, free) = gauge(&st);
        assert_eq!((used.as_str(), cache.as_str(), free.as_str()), ("10\u{a0}ГБ", "6\u{a0}ГБ", "0\u{a0}МБ"), "кэш не больше доступного");
        assert!((share - 6.0 / 16.0).abs() < 1e-6);
    }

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
        assert_eq!(trim_badge(Some(MB / 2)), ("уже поджато".to_string(), true));
        assert_eq!(trim_badge(None), ("нет доступа".to_string(), false));
        assert_eq!(ago(5), "только что");
        assert_eq!(ago(5 * 60 + 10), "5 мин назад");
        assert_eq!(ago(3 * 3600), "3 ч назад");
    }

    #[test]
    fn hint_by_service() {
        assert_eq!(hint(2, false, true), "Без службы чищу только ваши программы");
        assert_eq!(hint(2, false, false), "");
        assert_eq!(hint(1, true, true), "");
        assert!(hint(1, false, true).contains("администратор"));
        assert_eq!(hint(6, true, false), "Служба новее программы — обновите программу");
    }
}
