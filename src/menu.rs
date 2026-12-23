//! Меню у значка в трее — своё окно: системное меню Windows 10 не скругляет.
//! Живёт, только пока открыто. Закрывают его щелчок мимо, Esc, выбор пункта и уход в другое окно;
//! то, что Windows не отдала окну фокус, его не закрывает (на этом ломалось прежнее своё меню).
use crate::app::Shared;
use crate::{frame, tray, MenuRow, Theme, TrayMenu};
use rustyram::winsys;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use windows_sys::Win32::Foundation::RECT;

/// Размеры в логических px — как в ui/menu.slint: ширина, пункт, черта, поля сверху и снизу вместе.
const WIDTH: f32 = 260.0;
const ROW: f32 = 34.0;
const LINE: f32 = 9.0;
const PAD: f32 = 12.0;
/// Отступ от краёв рабочей области.
const GAP: i32 = 8;

thread_local! {
    static WIN: RefCell<Option<TrayMenu>> = const { RefCell::new(None) };
    static WATCH: slint::Timer = slint::Timer::default();
    /// Где щёлкнули по значку: меню растёт отсюда, даже если сменило высоту.
    static AT: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}

/// Над курсором, правым краем к нему (трей обычно справа внизу), целиком в рабочей области.
fn place(cur: (i32, i32), size: (i32, i32), work: RECT) -> (i32, i32) {
    let x = (cur.0 - size.0).min(work.right - size.0 - GAP).max(work.left + GAP);
    let y = (cur.1 - size.1 - GAP).min(work.bottom - size.1 - GAP).max(work.top + GAP);
    (x, y)
}

/// Закрывать ли меню: `seen` — фокус у него уже был, `outside` — нажали кнопку мыши мимо.
fn should_close(seen: &mut bool, focused: bool, outside: bool) -> bool {
    *seen |= focused;
    outside || (*seen && !focused)
}

fn height(rows: &[MenuRow]) -> f32 { PAD + rows.iter().map(|r| if r.id == 0 { LINE } else { ROW }).sum::<f32>() }

/// Место и размер в пикселях экрана для меню такой высоты.
fn geometry(h: f32) -> ((i32, i32), (i32, i32)) {
    let (x, y) = AT.with(Cell::get);
    let (work, k) = frame::monitor_at(&RECT { left: x, top: y, right: x + 1, bottom: y + 1 });
    let size = ((WIDTH * k).round() as i32, (h * k).round() as i32);
    (place((x, y), size, work), size)
}

/// Показать пункты: главные или (`limits`) список порогов автоочистки.
fn fill(w: &TrayMenu, limits: bool) {
    let rows = tray::rows(limits);
    let h = height(&rows);
    let ((x, y), (pw, ph)) = geometry(h);
    w.set_current(-1);
    w.set_rows(ModelRc::new(VecModel::from(rows)));
    w.set_rows_height(h);
    w.window().set_size(slint::PhysicalSize::new(pw as u32, ph as u32));
    w.window().set_position(slint::PhysicalPosition::new(x, y));
    w.invoke_grab();
}

fn pick(id: i32) {
    match id as usize {
        // список порогов — на том же месте; следующим кругом: сейчас ещё работает строка, которую заменим
        id @ (tray::LIMITS_ID | tray::BACK_ID) => slint::Timer::single_shot(Duration::ZERO, move || {
            WIN.with(|w| if let Some(w) = w.borrow().as_ref() { fill(w, id == tray::LIMITS_ID) });
        }),
        id => { close(); tray::dispatch_menu(id); }
    }
}

pub fn show(app: &Shared) {
    close();
    let c = frame::cursor();
    AT.with(|a| a.set((c.left, c.top)));
    let (pos, size) = geometry(height(&tray::rows(false)));
    frame::place_next(pos, size, false);
    let w = match TrayMenu::new() { Ok(w) => w, Err(e) => return rustyram::applog::log(&format!("меню трея: {e}")) };
    crate::appearance::apply(w.global::<Theme>(), app.borrow().settings.appearance);
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.on_pick(pick);
    w.on_dismiss(close);
    fill(&w, false);
    let _ = w.show();
    frame::round(w.window());
    frame::to_front(w.window());
    pressed(); // щелчок, которым меню открыли, — не «мимо»
    let (ww, mut seen) = (w.as_weak(), false);
    WATCH.with(|t| t.start(slint::TimerMode::Repeated, Duration::from_millis(40), move || {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};
        let Some(w) = ww.upgrade() else { return };
        let h = frame::hwnd_of(w.window());
        if h == 0 { return; }
        // SAFETY: своё окно, выходная структура
        let (r, fg) = unsafe { let mut r = std::mem::zeroed(); GetWindowRect(h as _, &mut r); (r, GetForegroundWindow() as isize) };
        let c = frame::cursor();
        let inside = c.left >= r.left && c.left < r.right && c.top >= r.top && c.top < r.bottom;
        if should_close(&mut seen, fg == h, pressed() && !inside) { close(); }
    }));
    WIN.with(|c| *c.borrow_mut() = Some(w));
}

/// Кнопку мыши нажали с прошлого вопроса (или держат сейчас).
fn pressed() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    // SAFETY: без указателей; опрашиваем все три, чтобы у каждой сбросилась отметка «нажимали»
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].map(|k| unsafe { GetAsyncKeyState(k as i32) } != 0).contains(&true)
}

pub fn close() {
    WATCH.with(|t| t.stop());
    let Some(w) = WIN.with(|w| w.borrow_mut().take()) else { return };
    let _ = w.hide();
    // уничтожать окно изнутри его же обработчика нельзя — следующим кругом цикла событий
    slint::Timer::single_shot(Duration::ZERO, move || drop(w));
    frame::trim_self_later();
}

#[cfg(test)]
pub fn hwnd() -> isize { WIN.with(|w| w.borrow().as_ref().map_or(0, |w| frame::hwnd_of(w.window()))) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_in_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert_eq!(place((1800, 1060), (260, 200), work), (1540, 832), "трей справа внизу — над панелью задач");
        assert_eq!(place((20, 1060), (260, 200), work), (8, 832), "панель задач слева — не вылезает влево");
        assert_eq!(place((1800, 10), (260, 200), work), (1540, 8), "панель задач сверху — не уходит за верх");
    }

    #[test]
    fn closes_only_when_asked() {
        let mut seen = false;
        assert!((0..100).all(|_| !should_close(&mut seen, false, false)), "фокуса так и не дали — меню остаётся");
        assert!(should_close(&mut seen, false, true), "щелчок мимо закрывает и без фокуса");
        assert!(!should_close(&mut seen, true, false));
        assert!(should_close(&mut seen, false, false), "фокус был и ушёл — открыли другое окно");
    }

    /// Меню рисуется в обеих темах; кадры — в target/menu-*.bmp.
    #[test]
    fn menu_renders() {
        crate::test_ui::init();
        for dark in [false, true] {
            for limits in [false, true] {
                let w = TrayMenu::new().unwrap();
                w.global::<Theme>().set_dark(dark);
                w.global::<Theme>().set_motion(false);
                w.global::<Theme>().set_win10(winsys::is_win10());
                tray::set_auto(90, "при 90 %".into());
                let rows = tray::rows(limits);
                let h = height(&rows);
                w.set_rows(ModelRc::new(VecModel::from(rows)));
                w.set_rows_height(h);
                w.window().set_size(slint::PhysicalSize::new(WIDTH as u32, h as u32));
                w.set_current(1);
                w.show().unwrap();
                let px = crate::test_ui::render(WIDTH as u32, h as u32);
                assert_eq!(px[0][3], 0, "угол меню прозрачный");
                let bg = px[(20 * WIDTH as usize) + 4];
                assert!(px.iter().filter(|p| **p != bg).count() > 1000, "меню почти пустое");
                crate::test_ui::save_bmp(&format!("{}/target/menu-{}-{}.bmp", env!("CARGO_MANIFEST_DIR"), if limits { "limits" } else { "main" }, if dark { "dark" } else { "light" }), WIDTH as u32, h as u32, &px);
            }
        }
    }
}
