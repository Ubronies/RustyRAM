//! Загрузка памяти за последний час — для графика в поп-апе.
use std::collections::VecDeque;

pub struct Ring { cap: usize, v: VecDeque<u8> }

impl Ring {
    pub fn new(cap: usize) -> Ring { Ring { cap, v: VecDeque::with_capacity(cap) } }
    pub fn push(&mut self, pct: u8) {
        if self.v.len() == self.cap { self.v.pop_front(); }
        self.v.push_back(pct);
    }
    /// Старые → новые.
    pub fn values(&self) -> Vec<u8> { self.v.iter().copied().collect() }
    pub fn cap(&self) -> usize { self.cap }
}

/// Контуры графика в рамке `w` × `h` (её пропорции = пропорции элемента: Path в Slint их сохраняет):
/// линия и заливка под ней. Шкала — `cap` точек, новые справа.
pub fn graph_path(values: &[u8], cap: usize, w: f32, h: f32) -> (String, String) {
    if values.is_empty() { return (String::new(), String::new()); }
    let one = [values[0]; 2];
    let v = if values.len() == 1 { &one[..] } else { values };
    let kx = w / (cap.max(2) - 1) as f32;
    let x = |i: usize| (i as f32 * kx * 10.0).round() / 10.0;
    let x0 = cap.saturating_sub(v.len());
    let pts: Vec<String> = v.iter().enumerate()
        .map(|(i, p)| format!("{} {}", x(x0 + i), ((100 - (*p).min(100)) as f32 * h / 100.0 * 10.0).round() / 10.0)).collect();
    let line = format!("M {}", pts.join(" L "));
    let area = format!("{line} L {} {h} L {} {h} Z", x(x0 + v.len() - 1), x(x0));
    (line, area)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_last_n() {
        let mut r = Ring::new(3);
        for p in 1..=5 { r.push(p); }
        assert_eq!(r.values(), vec![3, 4, 5]);
    }

    #[test]
    fn ring_empty() {
        assert!(Ring::new(3).values().is_empty());
    }

    #[test]
    fn graph_right_aligned() {
        let (line, area) = graph_path(&[50, 100], 5, 4.0, 100.0);
        assert_eq!(line, "M 3 50 L 4 0");
        assert_eq!(area, "M 3 50 L 4 0 L 4 100 L 3 100 Z");
        assert_eq!(graph_path(&[], 5, 4.0, 100.0), (String::new(), String::new()));
        // одна точка — горизонтальная чёрточка, чтобы было что рисовать
        assert_eq!(graph_path(&[20], 5, 4.0, 100.0).0, "M 3 80 L 4 80");
        // в рамке 8 × 50: x вдвое шире, y вдвое ниже
        assert_eq!(graph_path(&[50, 100], 5, 8.0, 50.0).0, "M 6 25 L 8 0");
    }
}
