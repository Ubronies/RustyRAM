//! Значок в трее: эмблема или процент занятой памяти цифрами; при нехватке памяти цифры — на жёлтой или красной плашке.
use crate::mem::Status;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Level { Normal, Warn, Danger }

pub fn level(pct: u8, warn: u8, danger: u8) -> Level {
    if pct >= danger { Level::Danger } else if pct >= warn { Level::Warn } else { Level::Normal }
}

/// «RustyRAM: занято 63 %, 10,1 из 15,3 ГБ» — теми же числами, что в окне.
pub fn tip(st: &Status) -> String {
    format!("RustyRAM: занято {} %, {} из {} ГБ", st.load_pct, gb(st.used()), gb(st.total))
}

const GIB: f64 = (1u64 << 30) as f64;

/// Число в ГБ по-русски: одна цифра после запятой, «,0» не пишем.
pub fn gb(bytes: u64) -> String {
    let tenths = (bytes as f64 / GIB * 10.0).round() as u64;
    if tenths.is_multiple_of(10) { format!("{}", tenths / 10) } else { format!("{},{}", tenths / 10, tenths % 10) }
}

/// Где поставить поп-ап `size` (физ. пиксели) у значка `icon` на мониторе с рабочей областью `work`:
/// у панели задач с той стороны, где она, на отступе 12 px, правым (нижним) краем к значку, не выходя за `work`.
pub fn place(icon: RECT, work: RECT, size: (i32, i32)) -> (i32, i32) {
    const GAP: i32 = 12;
    let (w, h) = size;
    let (x, y) = if icon.top >= work.bottom { (icon.right - w, work.bottom - h - GAP) }
        else if icon.bottom <= work.top { (icon.right - w, work.top + GAP) }
        else if icon.right <= work.left { (work.left + GAP, icon.bottom - h) }
        else if icon.left >= work.right { (work.right - w - GAP, icon.bottom - h) }
        else { (icon.right - w, icon.top - h - GAP) };
    // max после min: окно больше рабочей области прижимается к её левому верхнему углу, а не паникует, как clamp
    (x.min(work.right - w - GAP).max(work.left + GAP), y.min(work.bottom - h - GAP).max(work.top + GAP))
}

/// Часть эмблемы: x, y, ширина, высота, радиус угла, цвет. Сетка — сторона плашки (первая часть).
type Part = (f32, f32, f32, f32, f32, u32);

/// Вместо цвета — голубой переход плашки, тот же, что у значка RustyRDP: из левого верхнего угла в правый нижний.
const GRAD: u32 = 0xff00_0000;
const GRAD_ENDS: (u32, u32) = (0x7cc7ff, 0x2f6fd6);

/// Эмблема — белая плата памяти на голубой плашке: вырезы по бокам, три чипа, золотые контакты. Размеры целые, чтобы
/// в трее (16 px) не размывалась. Этот же рисунок читает scripts/make_ico.py для окна и значка программы.
pub const MARK: [Part; 9] = [
    (0.0, 0.0, 16.0, 16.0, 3.5, GRAD), // плашка
    (1.0, 4.0, 14.0, 7.0, 0.0, 0xffffff), // плата
    (1.0, 7.0, 1.0, 1.0, 0.0, GRAD), // вырезы
    (14.0, 7.0, 1.0, 1.0, 0.0, GRAD),
    (3.0, 6.0, 2.0, 3.0, 0.0, GRAD), // чипы
    (7.0, 6.0, 2.0, 3.0, 0.0, GRAD),
    (11.0, 6.0, 2.0, 3.0, 0.0, GRAD),
    (3.0, 11.0, 4.0, 1.0, 0.0, 0xffc83d), // контакты
    (9.0, 11.0, 4.0, 1.0, 0.0, 0xffc83d),
];
/// То же для 20 и 24 px (масштаб 125 и 150 %, шапка окна): растянутая сетка 16 × 16 там размывается.
pub const MARK20: [Part; 9] = [
    (0.0, 0.0, 20.0, 20.0, 4.4, GRAD),
    (2.0, 5.0, 16.0, 8.0, 0.6, 0xffffff),
    (2.0, 8.0, 1.0, 2.0, 0.0, GRAD),
    (17.0, 8.0, 1.0, 2.0, 0.0, GRAD),
    (5.0, 7.0, 2.0, 4.0, 0.0, GRAD),
    (9.0, 7.0, 2.0, 4.0, 0.0, GRAD),
    (13.0, 7.0, 2.0, 4.0, 0.0, GRAD),
    (4.0, 13.0, 5.0, 2.0, 0.0, 0xffc83d),
    (11.0, 13.0, 5.0, 2.0, 0.0, 0xffc83d),
];
pub const MARK24: [Part; 9] = [
    (0.0, 0.0, 24.0, 24.0, 5.2, GRAD),
    (2.0, 6.0, 20.0, 10.0, 1.0, 0xffffff),
    (2.0, 10.0, 1.0, 2.0, 0.0, GRAD),
    (21.0, 10.0, 1.0, 2.0, 0.0, GRAD),
    (5.0, 8.0, 4.0, 6.0, 0.3, GRAD),
    (10.0, 8.0, 4.0, 6.0, 0.3, GRAD),
    (15.0, 8.0, 4.0, 6.0, 0.3, GRAD),
    (4.0, 16.0, 7.0, 2.0, 0.0, 0xffc83d),
    (13.0, 16.0, 7.0, 2.0, 0.0, 0xffc83d),
];
/// Искорка над платой — эмблема сразу после очистки; плата при этом на клетку ниже.
pub const SPARK: [Part; 2] = [
    (12.0, 1.0, 1.0, 3.0, 0.3, 0xffffff),
    (11.0, 2.0, 3.0, 1.0, 0.3, 0xffffff),
];

/// Цвет перехода в точке плашки со стороной `grid`.
fn grad(fx: f32, fy: f32, grid: f32) -> u32 {
    let t = (fx + fy) / (2.0 * grid);
    let ch = |k: u32| { let v = |c: u32| ((c >> k) & 0xff) as f32; ((v(GRAD_ENDS.0) + (v(GRAD_ENDS.1) - v(GRAD_ENDS.0)) * t).round() as u32) << k };
    ch(16) | ch(8) | ch(0)
}

/// Части эмблемы снизу вверх: плашка первой.
fn mark_parts(spark: bool) -> Vec<Part> {
    if !spark { return MARK.to_vec(); }
    let lower = MARK[1..].iter().map(|&(x, y, w, h, r, c)| (x, y + 1.0, w, h, r, c));
    MARK[..1].iter().copied().chain(lower).chain(SPARK).collect()
}

/// Точка внутри скруглённого прямоугольника.
fn inside((x, y, w, h, r, _): Part, fx: f32, fy: f32) -> bool {
    if fx < x || fx > x + w || fy < y || fy > y + h { return false; }
    let (cx, cy) = (fx.clamp(x + r, x + w - r), fy.clamp(y + r, y + h - r));
    (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r
}

/// Как выглядит значок в трее.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    /// эмблема вместо цифр
    pub logo: bool,
    /// цифры: 0 — без фона, 1 — в рамке, 2 — на плашке
    pub frame: u8,
    /// эмблема с искоркой (сразу после очистки)
    pub spark: bool,
}

/// Значок `size_px`×`size_px`. `light_taskbar` — светлая панель задач.
pub fn render(pct: u8, level: Level, size_px: i32, light_taskbar: bool, look: Look) -> HICON {
    let s = size_px.max(8);
    make_icon(&pixels(pct, level, s, light_taskbar, look), s)
}

/// ARGB-пиксели значка (строки сверху вниз). Памяти мало — цифры на плашке и вместо эмблемы: иначе этого не видно.
pub fn pixels(pct: u8, level: Level, size_px: i32, light_taskbar: bool, look: Look) -> Vec<u32> {
    if look.logo && level == Level::Normal { mark_pixels(size_px, look.spark) } else { digit_pixels(pct, level, size_px, light_taskbar, look.frame) }
}

/// Эмблема в `s` пикселей: каждый — среднее по 4 × 4 подвыборкам.
pub fn mark_pixels(size_px: i32, spark: bool) -> Vec<u32> {
    let s = size_px.max(8) as usize;
    let (grid, parts) = match (s, spark) {
        (20 | 40, false) => (20.0, MARK20.to_vec()),
        (24 | 48, false) => (24.0, MARK24.to_vec()),
        _ => (16.0, mark_parts(spark)),
    };
    let at = |n: usize, i: usize| (n as f32 + (i as f32 + 0.5) / 4.0) * grid / s as f32;
    let mut px = vec![0u32; s * s];
    for y in 0..s {
        for x in 0..s {
            let (mut a, mut rgb) = (0.0f32, [0.0f32; 3]);
            for j in 0..4 {
                for i in 0..4 {
                    let (fx, fy) = (at(x, i), at(y, j));
                    let Some(p) = parts.iter().rev().find(|p| inside(**p, fx, fy)) else { continue };
                    let c = if p.5 == GRAD { grad(fx, fy, grid) } else { p.5 };
                    a += 1.0;
                    for (k, v) in rgb.iter_mut().enumerate() { *v += ((c >> (16 - 8 * k)) & 0xff) as f32; }
                }
            }
            if a > 0.0 {
                let ch = |k: usize| (rgb[k] / a).round() as u32;
                px[y * s + x] = (((a / 16.0 * 255.0).round() as u32) << 24) | (ch(0) << 16) | (ch(1) << 8) | ch(2);
            }
        }
    }
    px
}

/// Цифры: белые; на светлой панели без плашки — тёмно-синие, иначе их не видно.
/// Мало памяти — жёлтая плашка, совсем мало — красная: системные цвета Windows.
fn digit_pixels(pct: u8, level: Level, size_px: i32, light_taskbar: bool, frame: u8) -> Vec<u32> {
    const NAVY: u32 = 0x1b1b1b;
    let s = size_px.max(8) as usize;
    let t = (s / 16).max(1) as f32; // толщина рамки
    let (plate, ink, ring) = match level {
        Level::Warn => (Some(0xfce100), NAVY, false),
        Level::Danger => (Some(0xc42b1c), 0xffffff, false),
        Level::Normal if frame == 2 => (Some(0x2a73c8), 0xffffff, false), // синий программы, как в ui/theme.slint
        Level::Normal => (None, if light_taskbar { NAVY } else { 0xffffff }, frame == 1),
    };
    let room = if plate.is_some() || ring { s as i32 - 2 * t as i32 - 1 } else { s as i32 + 1 };
    let text = pct.min(99).to_string();
    let cov = text_coverage(&text, s as i32, room);
    let r = s as f32 / 5.0;
    let mut px = vec![0u32; s * s];
    for y in 0..s {
        for x in 0..s {
            let pa = if plate.is_some() { rounded_cov(x, y, s, r, 0.0) } else { 0.0 };
            let ra = if ring { (rounded_cov(x, y, s, r, 0.0) - rounded_cov(x, y, s, (r - t).max(1.0), t)).max(0.0) } else { 0.0 };
            let ta = cov[y * s + x].max(ra);
            let rgb = |c: u32, k: u32| (c >> k) & 0xff;
            let mix = |k: u32| {
                let base = plate.map_or(rgb(ink, k) as f32, |p| rgb(p, k) as f32);
                (base + (rgb(ink, k) as f32 - base) * ta).round() as u32
            };
            let a = (pa.max(ta) * 255.0).round() as u32;
            px[y * s + x] = (a << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0);
        }
    }
    px
}

/// Доля пикселя внутри скруглённого квадрата (4×4 подвыборки).
/// `inset` — отступ от краёв: так рисуем внутренний край рамки.
fn rounded_cov(x: usize, y: usize, s: usize, r: f32, inset: f32) -> f32 {
    let (lo, hi) = (inset, s as f32 - inset);
    let mut n = 0;
    for i in 0..4 {
        for j in 0..4 {
            let (fx, fy) = (x as f32 + (i as f32 + 0.5) / 4.0, y as f32 + (j as f32 + 0.5) / 4.0);
            if fx < lo || fx > hi || fy < lo || fy > hi { continue; }
            let cx = fx.clamp(lo + r, hi - r);
            let cy = fy.clamp(lo + r, hi - r);
            if (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r { n += 1; }
        }
    }
    n as f32 / 16.0
}

/// Цифры белым по чёрному через GDI со сглаживанием → покрытие 0..1 на пиксель; число — не шире `room`.
fn text_coverage(text: &str, s: i32, room: i32) -> Vec<f32> {
    use windows_sys::Win32::Foundation::{RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::*;
    let w = crate::winsys::wide(text);
    let face = crate::winsys::wide("Segoe UI");
    // SAFETY: DC, шрифт и DIB создаём и удаляем здесь; биты DIB читаем после GdiFlush
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: s, biHeight: -s, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let old_bmp = SelectObject(dc, bmp);
        // самый крупный шрифт, при котором число влезает по ширине
        let mut h = s + s / 6;
        let mut font;
        loop {
            font = CreateFontW(-h, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, ANTIALIASED_QUALITY as u32, 0, face.as_ptr());
            let old = SelectObject(dc, font);
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
            SelectObject(dc, old);
            if sz.cx <= room || h <= 6 { break; }
            DeleteObject(font);
            h -= 1;
        }
        let old_font = SelectObject(dc, font);
        SetTextColor(dc, 0xffffff);
        SetBkMode(dc, TRANSPARENT as i32);
        let mut rc = RECT { left: 0, top: 0, right: s, bottom: s };
        DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP);
        GdiFlush();
        let px = std::slice::from_raw_parts(bits as *const u32, (s * s) as usize);
        let cov = px.iter().map(|p| ((p >> 8) & 0xff) as f32 / 255.0).collect();
        SelectObject(dc, old_font);
        DeleteObject(font);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
        cov
    }
}

/// Значок из ARGB-пикселей (прозрачность — альфа-канал, маска пустая).
fn make_icon(px: &[u32], s: i32) -> HICON {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
    // SAFETY: битмапы создаём, копируем пиксели, после CreateIconIndirect удаляем (значок держит копии)
    unsafe {
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: s, biHeight: -s, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(std::ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if color.is_null() { return std::ptr::null_mut(); }
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
        let mask_bits = vec![0u8; ((s + 15) / 16 * 2 * s) as usize];
        let mask = CreateBitmap(s, s, 1, 1, mask_bits.as_ptr().cast());
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(color);
        DeleteObject(mask);
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn levels() {
        assert_eq!(level(79, 80, 90), Level::Normal);
        assert_eq!(level(80, 80, 90), Level::Warn);
        assert_eq!(level(90, 80, 90), Level::Danger);
        assert_eq!(level(85, 85, 85), Level::Danger);
    }

    #[test]
    fn tip_format() {
        let st = Status { total: 16 * GIB, avail: 59 * GIB / 10, load_pct: 63, ..Default::default() };
        assert_eq!(tip(&st), "RustyRAM: занято 63 %, 10,1 из 16 ГБ");
        assert_eq!(gb(8 * GIB), "8");
        assert_eq!(gb(GIB / 2), "0,5");
    }

    /// Глазами: `cargo test -- --ignored dump_icons` → target/icons.bmp (крупно, на сером фоне панели).
    #[test]
    #[ignore]
    fn dump_icons() {
        let (s, zoom) = (32usize, 8usize);
        let d = |frame| Look { frame, ..Look::default() };
        let logo = |spark| Look { logo: true, spark, ..Look::default() };
        let cases = [(63, Level::Normal, false, d(0)), (63, Level::Normal, true, d(0)), (63, Level::Normal, false, d(1)), (63, Level::Normal, false, d(2)),
            (85, Level::Warn, false, d(0)), (100, Level::Danger, false, d(0)), (7, Level::Normal, false, logo(false)), (7, Level::Normal, true, logo(true))];
        let (w, h) = (s * zoom * cases.len(), s * zoom);
        let mut img = vec![0u32; w * h];
        for (i, &(pct, lvl, light, look)) in cases.iter().enumerate() {
            let bg = if light { 0xeeeeee } else { 0x202020 };
            let px = pixels(pct, lvl, s as i32, light, look);
            for y in 0..h {
                for x in 0..s * zoom {
                    let p = px[(y / zoom) * s + x / zoom];
                    let a = (p >> 24) as f32 / 255.0;
                    let ch = |k: u32| (((bg >> k) & 0xff) as f32 * (1.0 - a) + ((p >> k) & 0xff) as f32 * a) as u32;
                    img[y * w + i * s * zoom + x] = (ch(16) << 16) | (ch(8) << 8) | ch(0);
                }
            }
        }
        let mut f = Vec::new();
        let data = (w * h * 4) as u32;
        f.extend(b"BM"); f.extend((54 + data).to_le_bytes()); f.extend([0u8; 4]); f.extend(54u32.to_le_bytes());
        f.extend(40u32.to_le_bytes()); f.extend((w as i32).to_le_bytes()); f.extend((-(h as i32)).to_le_bytes());
        f.extend(1u16.to_le_bytes()); f.extend(32u16.to_le_bytes()); f.extend([0u8; 24]);
        for p in img { f.extend(p.to_le_bytes()); }
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/target/icons.bmp"), f).unwrap();
    }

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT { RECT { left, top, right, bottom } }

    #[test]
    fn popup_position() {
        let size = (360, 480);
        // панель снизу: над значком, правым краем по значку, над рабочей областью
        assert_eq!(place(r(1800, 1040, 1824, 1064), r(0, 0, 1920, 1032), size), (1464, 540));
        // значок у левого края экрана — окно не вылезает влево
        assert_eq!(place(r(10, 1040, 34, 1064), r(0, 0, 1920, 1032), size), (12, 540));
        // панель слева — справа от неё, нижним краем по значку
        assert_eq!(place(r(8, 1000, 40, 1032), r(48, 0, 1920, 1080), size), (60, 552));
        // панель справа — слева от неё
        assert_eq!(place(r(1880, 1000, 1912, 1032), r(0, 0, 1872, 1080), size), (1500, 552));
        // панель сверху — под ней
        assert_eq!(place(r(1800, 8, 1824, 32), r(0, 40, 1920, 1080), size), (1464, 52));
        // значок внутри рабочей области (панель скрывается) — над значком
        assert_eq!(place(r(1800, 1050, 1824, 1074), r(0, 0, 1920, 1080), size), (1464, 558));
    }

    #[test]
    fn mark_is_crisp_at_16() {
        let px = mark_pixels(16, false);
        let at = |x: usize, y: usize| px[y * 16 + x];
        assert_eq!(at(0, 0) >> 24, 0, "угол прозрачный");
        const WHITE: u32 = 0xffffffff;
        const GOLD: u32 = 0xffffc83d;
        let blue = |c: u32| c >> 24 == 255 && (c >> 16) & 0xff < 0x80 && c & 0xff > 0xd0;
        assert!(blue(at(8, 1)) && blue(at(8, 14)), "плашка");
        assert_eq!((at(2, 4), at(8, 10), at(5, 7)), (WHITE, WHITE, WHITE), "плата без размытия");
        assert!([(1, 7), (14, 7), (3, 6), (8, 8), (12, 8)].iter().all(|&(x, y)| blue(at(x, y))), "вырезы и чипы");
        assert_eq!((at(3, 11), at(12, 11)), (GOLD, GOLD), "контакты");
        assert!(blue(at(8, 11)), "между контактами зазор");
        for n in [20, 24] {
            let blurred = mark_pixels(n, false).iter().filter(|p| ![WHITE, GOLD].contains(*p) && !blue(**p) && **p >> 24 == 255).count();
            assert!(blurred <= 16, "{n} px: размыты только углы, а не {blurred} точек");
        }
        let px = mark_pixels(32, true);
        assert!(px[3 * 32 + 25] == WHITE && blue(px[8 * 32 + 25]), "искорка отдельно от платы");
    }

    #[test]
    fn render_makes_icon() {
        for size in [16, 20, 24, 32] {
            for (pct, lvl, look) in [(5, Level::Normal, Look::default()), (85, Level::Warn, Look { frame: 1, ..Look::default() }),
                (100, Level::Danger, Look::default()), (40, Level::Normal, Look { logo: true, spark: true, frame: 0 })] {
                let h = render(pct, lvl, size, false, look);
                assert!(!h.is_null(), "{size} {pct}");
                // SAFETY: наш значок
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(h) };
            }
        }
    }
}
