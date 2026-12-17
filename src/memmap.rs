//! Карта памяти: вся ОЗУ прямоугольником, каждому — площадь по его доле. Слева программы, дальше Windows, кэш, пустота.
use crate::{mem::Status, procs::Group};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind { Program, Rest, Windows, Cache, Free }

/// Кусок карты; координаты и размеры — доли от всей карты (0..1). `count` — сколько программ в куске.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile { pub key: String, pub kind: Kind, pub bytes: u64, pub count: usize, pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

/// `aspect` — ширина карты к высоте; `max` — сколько программ показать отдельно, остальные — одним куском.
pub fn layout(groups: &[Group], st: &Status, aspect: f32, max: usize) -> Vec<Tile> {
    let mut g: Vec<&Group> = groups.iter().filter(|g| g.ws > 0).collect();
    g.sort_by(|a, b| b.ws.cmp(&a.ws).then_with(|| a.key.cmp(&b.key)));
    // мельче 0,5 % памяти куска не разглядеть
    let n = g.iter().take(max).take_while(|g| g.ws >= st.total / 200).count();
    let ours: u64 = g.iter().map(|g| g.ws).sum();
    let mut items: Vec<(String, Kind, u64, usize)> = g[..n].iter().map(|g| (g.key.clone(), Kind::Program, g.ws, 1)).collect();
    let rest: u64 = g[n..].iter().map(|g| g.ws).sum();
    if rest > 0 { items.push(("*rest".into(), Kind::Rest, rest, g.len() - n)); }
    let cache = st.cache.min(st.avail);
    let tail = [("*windows", Kind::Windows, st.used().saturating_sub(ours)), ("*cache", Kind::Cache, cache), ("*free", Kind::Free, st.avail - cache)];
    let sum = (ours + tail.iter().map(|t| t.2).sum::<u64>()) as f32;
    if sum == 0.0 { return vec![]; }

    items.sort_by_key(|i| std::cmp::Reverse(i.2));
    let part = ours as f32 / sum;
    let sizes: Vec<f32> = items.iter().map(|i| i.2 as f32 / sum * aspect).collect();
    let mut out: Vec<Tile> = items.into_iter().zip(squarify(&sizes, part * aspect, 1.0))
        .map(|((key, kind, bytes, count), (x, y, w, h))| Tile { key, kind, bytes, count, x: x / aspect, y, w: w / aspect, h }).collect();
    let mut x = part;
    for (key, kind, bytes) in tail {
        let w = bytes as f32 / sum;
        if bytes > 0 { out.push(Tile { key: key.into(), kind, bytes, count: 0, x, y: 0.0, w, h: 1.0 }); }
        x += w;
    }
    out
}

/// Разбить прямоугольник `w`×`h` на куски заданных площадей (по убыванию) поближе к квадратам.
fn squarify(sizes: &[f32], mut w: f32, mut h: f32) -> Vec<(f32, f32, f32, f32)> {
    let (mut x, mut y, mut i) = (0.0, 0.0, 0);
    let mut out = vec![];
    while i < sizes.len() {
        let side = w.min(h).max(f32::EPSILON);
        // худшая вытянутость ряда из кусков i..j вдоль короткой стороны
        let worst = |j: usize| {
            let t = sizes[i..j].iter().sum::<f32>() / side;
            sizes[i..j].iter().map(|s| { let l = s / t; (l / t).max(t / l) }).fold(0.0, f32::max)
        };
        let mut j = i + 1;
        while j < sizes.len() && worst(j + 1) <= worst(j) { j += 1; }
        let t = sizes[i..j].iter().sum::<f32>() / side;
        let mut at = 0.0;
        for s in &sizes[i..j] {
            let l = s / t;
            out.push(if w >= h { (x, y + at, t, l) } else { (x + at, y, l, t) });
            at += l;
        }
        if w >= h { x += t; w -= t; } else { y += t; h -= t; }
        i = j;
    }
    out
}

/// Какой кусок в каком месте модели: прежний ключ остаётся на своём месте, чтобы кусок плавно менял размер, а не прыгал.
pub fn slots(prev: &[String], tiles: &[Tile], n: usize) -> Vec<Option<usize>> {
    let mut out: Vec<Option<usize>> = (0..n).map(|s| prev.get(s).and_then(|k| tiles.iter().position(|t| t.key == *k))).collect();
    for i in 0..tiles.len() {
        if !out.contains(&Some(i)) && let Some(free) = out.iter_mut().find(|s| s.is_none()) { *free = Some(i); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = 1 << 30;
    fn g(key: &str, ws: u64) -> Group { Group { key: key.into(), name: key.into(), path: String::new(), procs: vec![], private: ws, ws } }

    #[test]
    fn areas_are_honest() {
        let st = Status { total: 16 * G, avail: 6 * G, cache: 2 * G, ..Default::default() };
        let t = layout(&[g("a", 3 * G), g("b", 2 * G), g("c", G), g("d", G / 2), g("tiny", G / 100)], &st, 3.0, 3);
        for t in &t {
            assert!((t.w * t.h - t.bytes as f32 / (16 * G) as f32).abs() < 1e-3, "{t:?}");
            assert!(t.x >= -1e-4 && t.y >= -1e-4 && t.x + t.w <= 1.001 && t.y + t.h <= 1.001, "{t:?}");
        }
        assert!((t.iter().map(|t| t.w * t.h).sum::<f32>() - 1.0).abs() < 1e-3, "карта заполнена целиком");
        let rest = t.iter().find(|t| t.kind == Kind::Rest).unwrap();
        assert_eq!(rest.count, 2, "всё, что не влезло, — одним куском");
        for (i, a) in t.iter().enumerate() { for b in &t[i + 1..] {
            let (ox, oy) = ((a.x + a.w).min(b.x + b.w) - a.x.max(b.x), (a.y + a.h).min(b.y + b.h) - a.y.max(b.y));
            assert!(ox < 1e-3 || oy < 1e-3, "куски не перекрываются: {a:?} {b:?}");
        } }
    }

    #[test]
    fn nothing_breaks_on_odd_numbers() {
        assert!(layout(&[], &Status::default(), 3.0, 10).is_empty());
        // программы вместе больше «занято» — карта всё равно целая
        let st = Status { total: 4 * G, avail: 3 * G, cache: 9 * G, ..Default::default() };
        let t = layout(&[g("a", 2 * G)], &st, 3.0, 10);
        assert!((t.iter().map(|t| t.w * t.h).sum::<f32>() - 1.0).abs() < 1e-3);
        assert!(t.iter().all(|t| t.kind != Kind::Windows && t.kind != Kind::Free));
    }

    #[test]
    fn tiles_keep_their_slots() {
        let t = |k: &str| Tile { key: k.into(), kind: Kind::Program, bytes: 1, count: 1, x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        let prev = ["a".to_string(), "gone".into(), "b".into()];
        assert_eq!(slots(&prev, &[t("b"), t("new"), t("a")], 4), [Some(2), Some(1), Some(0), None]);
    }
}
