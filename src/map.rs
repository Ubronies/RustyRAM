//! Карта памяти для окон: куски из `rustyram::memmap` — в модель Slint.
use crate::MapTile;
use crate::popup::{fmt_size, proc_icon};
use rustyram::{mem::Status, memmap::{self, Kind}, procs::Group, trayicon};
use slint::{Model, ModelRc, VecModel};

/// Обновить карту. Модель та же самая, куски остаются на своих местах — поэтому размеры меняются плавно.
pub fn update(model: ModelRc<MapTile>, groups: &[Group], st: &Status, aspect: f32, max: usize, app: Option<&crate::app::App>) -> ModelRc<MapTile> {
    let tiles = memmap::layout(groups, st, aspect, max);
    let n = max + 4; // программы, «остальные», Windows, кэш, свободно
    let prev: Vec<String> = model.iter().map(|t| t.key.to_string()).collect();
    let rows: Vec<MapTile> = memmap::slots(&prev, &tiles, n).into_iter().map(|s| s.map(|i| tile(&tiles[i], groups, st, app)).unwrap_or_default()).collect();
    if model.row_count() != n { return ModelRc::new(VecModel::from(rows)); }
    for (i, r) in rows.into_iter().enumerate() { if model.row_data(i).as_ref() != Some(&r) { model.set_row_data(i, r); } }
    model
}

fn tile(t: &memmap::Tile, groups: &[Group], st: &Status, app: Option<&crate::app::App>) -> MapTile {
    let mut m = MapTile { x: t.x, y: t.y, w: t.w, h: t.h, key: t.key.as_str().into(), kind: t.kind as i32, size: fmt_size(t.bytes).into(), ..Default::default() };
    let (name, detail) = match t.kind {
        Kind::Program => {
            let Some(g) = groups.iter().find(|g| g.key == t.key) else { return m };
            m.icon = proc_icon(&g.path);
            if let Some(app) = app {
                m.excluded = app.settings.exclude.contains(&g.key);
                m.leak = g.procs.iter().any(|p| app.leaks.contains(&p.pid));
                if let Some(p) = g.procs.first() { let (b, ok) = app.badge(p.pid); m.badge = b.into(); m.badge_ok = ok; }
            }
            (short(&g.name).to_string(), format!("{} в памяти, {} в подкачке, {}", fmt_size(g.ws), fmt_size(g.swapped()), crate::settings_ui::processes(g.procs.len())))
        }
        Kind::Rest => (format!("Ещё {}", t.count), "Программы помельче. Весь список — в разделе «Программы».".into()),
        Kind::Windows => ("Windows и прочее".into(), "Ядро, драйверы, службы, общая память и программы с правами администратора.".into()),
        Kind::Cache => ("Кэш".into(), "Недавние файлы. Windows отдаст это место по первому требованию.".into()),
        Kind::Free => ("Свободно".into(), format!("Ничем не занято. Всего в компьютере {} ГБ.", trayicon::gb(st.total))),
    };
    (m.name, m.detail) = (name.into(), detail.into());
    m
}

/// Имя программы без «.exe».
pub fn short(n: &str) -> &str { n.strip_suffix(".exe").or(n.strip_suffix(".EXE")).unwrap_or(n) }

/// Карта для снимков в тестах.
#[cfg(test)]
pub fn sample(aspect: f32, max: usize) -> ModelRc<MapTile> {
    const MB: u64 = 1 << 20;
    let groups: Vec<Group> = [("firefox", 2345), ("Code", 1480), ("Telegram", 812), ("Photoshop", 690), ("Discord", 540), ("Spotify", 310), ("explorer", 220), ("Teams", 180), ("a", 60), ("b", 40), ("c", 30)]
        .iter().map(|(n, mb)| Group { key: format!("{}.exe", n.to_lowercase()), name: format!("{n}.exe"), path: if *n == "explorer" { r"C:\Windows\explorer.exe".into() } else { String::new() }, procs: vec![], private: mb * MB * 2, ws: mb * MB }).collect();
    let st = Status { total: 16384 * MB, avail: 6042 * MB, cache: 1946 * MB, ..Default::default() };
    update(ModelRc::default(), &groups, &st, aspect, max, None)
}
