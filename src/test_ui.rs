//! Окна Slint в тестах: софтверный рендер без окон Windows, события мыши шлём сами.
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor};
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    /// время в тестах стоит, пока его не подвинут: `pass`
    static NOW: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

struct TestPlatform;
impl slint::platform::Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        let w = MinimalSoftwareWindow::new(Default::default());
        LAST.with(|l| *l.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> std::time::Duration { NOW.with(|n| n.get()) }
}

/// Прошло `ms`: таймеры и движение в окнах.
pub fn pass(ms: u64) {
    NOW.with(|n| n.set(n.get() + std::time::Duration::from_millis(ms)));
    slint::platform::update_timers_and_animations();
}

/// Вызвать до создания первого окна в тесте (повторно — без вреда).
pub fn init() { let _ = slint::platform::set_platform(Box::new(TestPlatform)); }

/// Отрисовать последнее созданное окно целиком.
pub fn render(w: u32, h: u32) -> Vec<[u8; 4]> {
    let mut buf = vec![PremultipliedRgbaColor::default(); (w * h) as usize];
    LAST.with(|l| {
        let l = l.borrow();
        let win = l.as_ref().expect("окно не создано");
        win.request_redraw();
        win.draw_if_needed(|r| { r.render(&mut buf, w as usize); });
    });
    buf.iter().map(|p| [p.red, p.green, p.blue, p.alpha]).collect()
}

/// Кадр в BMP — посмотреть глазами (`target/*.bmp`).
pub fn save_bmp(path: &str, w: u32, h: u32, px: &[[u8; 4]]) {
    let data = w * h * 4;
    let mut f = Vec::new();
    f.extend(b"BM"); f.extend((54 + data).to_le_bytes()); f.extend([0u8; 4]); f.extend(54u32.to_le_bytes());
    f.extend(40u32.to_le_bytes()); f.extend((w as i32).to_le_bytes()); f.extend((-(h as i32)).to_le_bytes());
    f.extend(1u16.to_le_bytes()); f.extend(32u16.to_le_bytes()); f.extend([0u8; 24]);
    for p in px { f.extend([p[2], p[1], p[0], 255]); }
    std::fs::write(path, f).unwrap();
}

/// Снять окно с экрана вместе с тем, что вокруг, в BMP. `fill` — цвет окна внутри: заодно проверяем, что это оно и
/// что в углу виден фон под окном, а не само окно.
pub fn grab_window(hwnd: isize, path: &str, fill: [u8; 3]) {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, WindowFromPoint};
    const PAD: i32 = 2; // больше нельзя: вокруг чужие окна
    // SAFETY: окно живое, выходные буферы нужного размера, DC и битмап освобождаем сами
    let (w, h, px, covered) = unsafe {
        let mut r = std::mem::zeroed();
        GetWindowRect(hwnd as _, &mut r);
        let (w, h) = (r.right - r.left + 2 * PAD, r.bottom - r.top + 2 * PAD);
        let screen = GetDC(std::ptr::null_mut());
        let (dc, bmp) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, w, h));
        let old = SelectObject(dc, bmp);
        BitBlt(dc, 0, 0, w, h, screen, r.left - PAD, r.top - PAD, SRCCOPY);
        SelectObject(dc, old);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
        let mut px = vec![[0u8; 4]; (w * h) as usize];
        GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        px.iter_mut().for_each(|p| p.swap(0, 2));
        let covered = WindowFromPoint(POINT { x: r.left + 6, y: (r.top + r.bottom) / 2 }) != hwnd as _;
        (w, h, px, covered)
    };
    save_bmp(path, w as u32, h as u32, &px);
    let at = |x: i32, y: i32| px[(y * w + x) as usize];
    let diff = |a: [u8; 4], b: [u8; 4]| (0..3).map(|i| a[i].abs_diff(b[i]) as i32).sum::<i32>();
    assert_eq!(at(PAD + 6, h / 2)[..3], fill, "{path}: {}", if covered { "окно закрыто чужим, повторите" } else { "окно наверху, но не нарисовано" });
    for (x, y, ox, oy) in [(PAD, PAD, -1, -1), (w - PAD - 1, PAD, 1, -1), (PAD, h - PAD - 1, -1, 1), (w - PAD - 1, h - PAD - 1, 1, 1)] {
        // три соседа снаружи: под окном бывает текст, один пиксель может попасть на букву
        let same = [(ox, oy), (ox, 0), (0, oy)].iter().any(|&(i, j)| diff(at(x, y), at(x + i, y + j)) < 60);
        assert!(same, "{path}: угол окна не прозрачный");
    }
}

/// Поверх всех окон: в тесте Windows не отдаёт нам передний план, и окно осталось бы за браузером.
pub fn on_top(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
    // SAFETY: своё окно
    unsafe { SetWindowPos(hwnd as _, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}
