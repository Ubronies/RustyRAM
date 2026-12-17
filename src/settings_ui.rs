//! Окно настроек: «Память», «Программы», «Автоочистка», «Настройки» (Общие, Вид, О программе).
//! Всё применяется сразу. Правила автоочистки одни на программу и службу.
//! Окно живёт, только пока открыто: закрыли — уничтожаем и отдаём память системе, как поп-ап.
use crate::app::{self, Shared};
use crate::{AreaRow, Cfg, Pick, ProcItem, SettingsWindow, Theme};
use rustyram::ipc::{Request, Response};
use rustyram::settings::{Areas, Auto, Preset, ServiceConfig};
use rustyram::svc_client::{Conn, TIMEOUT};
use rustyram::{mem, procs, trayicon, update, winsys};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;

/// Разделы по порядку меню; номер — страница в settings.slint. «О программе» — вкладка «Настроек».
#[allow(dead_code)] // пока программа открывает «Обзор» и «О программе»; остальные — для ссылок
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Section { Overview, Processes, Auto, Settings, About }

/// Области очистки по уровням: ключ, название, что это и чем грозит, уровень
/// (0 — безопасно, 1 — заметно, 2 — будут тормоза: только вручную, автоочистка их не трогает).
const AREAS: [(&str, &str, &str, i32); 6] = [
    ("standby_low", "Список ожидания с низким приоритетом", "Самая малоценная часть кэша Windows. Сброс почти не замедляет работу.", 0),
    ("registry", "Кэш реестра", "Сжать данные реестра в памяти. Незаметно.", 0),
    ("combine", "Объединение одинаковых страниц", "Хранить одинаковые страницы памяти одной копией. Сама очистка — несколько секунд, после неё незаметно.", 0),
    ("file_cache", "Системный файловый кэш", "Недавно открытые файлы переходят в кэш Windows и остаются под рукой. Почти незаметно.", 0),
    ("own_ws", "Ваши программы", "Выгрузить из ОЗУ всё, чем ваши программы сейчас не пользуются. Свёрнутые программы при возврате на миг подтормаживают. Работает без прав администратора.", 1),
    ("all_ws", "Все программы", "То же для всех программ и служб компьютера сразу. Потом подтормаживает всё, что открыто.", 2),
];

/// Ширина карты памяти к высоте в окне: 976 × 320.
const MAP_ASPECT: f32 = 3.05;

/// Выпадающие списки автоочистки: порог (%), пауза между очистками (мин), таймер (мин); 0 — «выкл».
pub(crate) const THRESHOLDS: &[u32] = &[0, 60, 70, 75, 80, 85, 90, 95];
const COOLDOWNS: &[u32] = &[1, 2, 5, 10, 15, 30];
const EVERY: &[u32] = &[0, 5, 10, 15, 30, 60, 120];
const LISTS: [(&[u32], &str); 3] = [(THRESHOLDS, "%"), (COOLDOWNS, "мин"), (EVERY, "мин")];

/// Стандартные значения и нынешнее, если его там нет (из старых настроек или файла).
pub(crate) fn choices(base: &[u32], cur: u32) -> Vec<u32> {
    let mut v = base.to_vec();
    if !v.contains(&cur) { v.push(cur); v.sort(); }
    v
}

pub(crate) fn label(v: u32, unit: &str) -> String {
    match v {
        0 => "выкл".into(),
        _ if unit == "мин" && v >= 60 && v.is_multiple_of(60) => format!("{} ч", v / 60),
        _ => format!("{v} {unit}"),
    }
}

/// Что показать в списке `which`: выключенное — «выкл».
pub(crate) fn current(a: Auto, which: usize) -> u32 {
    match which {
        0 => if a.enabled && a.threshold_on { a.threshold_pct as u32 } else { 0 },
        1 => a.cooldown_min,
        _ => if a.enabled { a.every_min } else { 0 },
    }
}

/// Выбрали `v` в списке `which`. Порог и таймер оба «выкл» — автоочистки нет.
pub(crate) fn picked(mut a: Auto, which: usize, v: u32) -> Auto {
    if !a.enabled { a.threshold_on = false; a.every_min = 0; }
    match which {
        0 if v == 0 => a.threshold_on = false,
        0 => { a.threshold_on = true; a.threshold_pct = v as u8; }
        1 => a.cooldown_min = v,
        _ => a.every_min = v,
    }
    a.enabled = a.threshold_on || a.every_min > 0;
    a
}

fn pick_model(a: Auto, which: usize) -> Pick {
    let (base, unit) = LISTS[which];
    let cur = current(a, which);
    let v = choices(base, cur);
    let options: Vec<slint::SharedString> = v.iter().map(|x| label(*x, unit).into()).collect();
    Pick { options: ModelRc::new(VecModel::from(options)), index: v.iter().position(|x| *x == cur).unwrap_or(0) as i32 }
}

/// Номер в списке → значение (тот же список, что показан).
fn pick_value(a: Auto, which: usize, index: i32) -> u32 {
    choices(LISTS[which].0, current(a, which)).get(index as usize).copied().unwrap_or(0)
}

fn slot<'a>(a: &'a mut Areas, key: &str) -> &'a mut bool {
    match key {
        "own_ws" => &mut a.own_ws, "all_ws" => &mut a.all_ws, "file_cache" => &mut a.file_cache,
        "standby_low" => &mut a.standby_low, "registry" => &mut a.registry, _ => &mut a.combine,
    }
}

/// Строка области очистки для «Очистки». Недоступная показывается с замком и без галочки.
#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub key: &'static str, pub checked: bool, pub locked: bool, pub hint: &'static str }

/// Свои программы чистятся всегда; остальное — только через службу и только администратором.
pub fn area_rows(mut areas: Areas, service_ok: bool, admin: bool) -> Vec<Row> {
    AREAS.iter().map(|(key, ..)| {
        let hint = if *key == "own_ws" { "" } else if !service_ok { "Нужна служба — установите её в разделе «Автоочистка»" } else if !admin { "Только для администратора" } else { "" };
        Row { key, checked: *slot(&mut areas, key) && hint.is_empty(), locked: !hint.is_empty(), hint }
    }).collect()
}

fn area_model(areas: Areas, service_ok: bool, admin: bool) -> ModelRc<AreaRow> {
    let rows: Vec<AreaRow> = area_rows(areas, service_ok, admin).iter().zip(AREAS).map(|(r, (_, title, text, tier))| AreaRow {
        title: title.into(), text: text.into(), checked: r.checked, locked: r.locked, hint: r.hint.into(), tier,
    }).collect();
    ModelRc::new(VecModel::from(rows))
}

fn preset_index(a: &Areas) -> i32 { match a.preset() { Preset::Quick => 0, Preset::Deep => 1, Preset::Custom => 2 } }

thread_local! {
    static WIN: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
    /// Служба: (состояние, служба считает нас админом) — как в поп-апе.
    static SVC: std::cell::Cell<(i32, bool)> = const { std::cell::Cell::new((0, false)) };
    /// правила, по которым сейчас чистит служба (как она их прислала); None — не знаем
    static SVC_CFG: RefCell<Option<ServiceConfig>> = const { RefCell::new(None) };
    /// найденное обновление: с exe и SHA-256 из GitHub — иначе не предлагаем
    static PENDING: RefCell<Option<update::Release>> = const { RefCell::new(None) };
    static UPDATE_STATUS: RefCell<String> = const { RefCell::new(String::new()) };
    /// «Процессы»: столбец сортировки (0 — имя, 1 — всего, 2 — в ОЗУ, 3 — в подкачке), по возрастанию; строка поиска
    static SORT: std::cell::Cell<(i32, bool)> = const { std::cell::Cell::new((1, false)) };
    static FILTER: RefCell<String> = const { RefCell::new(String::new()) };
    /// чип над списком: 0 — все, 1 — тяжёлые, 2 — браузеры, 3 — свёрнутые
    static CHIP: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    /// раскрытые программы (ключ — имя exe строчными)
    static OPEN: RefCell<std::collections::HashSet<String>> = RefCell::new(Default::default());
}

/// «Тяжёлая» программа — от 500 МБ своей памяти.
const HEAVY: u64 = 500 * 1024 * 1024;

/// Список «Процессов» по программам: чип, поиск по имени, сортировка, первые 40.
/// `windows` — (pid со свёрнутыми окнами, pid с открытыми): свёрнутая — есть свёрнутое окно и нет открытых.
pub fn proc_list(v: &[procs::Proc], filter: &str, chip: i32, key: i32, asc: bool,
    windows: &(std::collections::HashSet<u32>, std::collections::HashSet<u32>)) -> Vec<procs::Group> {
    let f = filter.trim().to_lowercase();
    let mut g = procs::groups(v);
    g.retain(|g| (f.is_empty() || g.key.contains(&f)) && match chip {
        1 => g.private >= HEAVY,
        2 => procs::is_browser(&g.key),
        3 => g.procs.iter().any(|p| windows.0.contains(&p.pid)) && !g.procs.iter().any(|p| windows.1.contains(&p.pid)),
        _ => true,
    });
    match key {
        0 => g.sort_by_key(|g| g.key.clone()),
        2 => g.sort_by_key(|g| g.ws),
        3 => g.sort_by_key(|g| g.swapped()),
        _ => g.sort_by_key(|g| g.private),
    }
    if !asc { g.reverse(); }
    g.truncate(40);
    g
}

/// Служба чистит по тем же правилам, что у программы? Белый список сравниваем нормализованным.
pub fn same_rules(svc: &ServiceConfig, ours: &ServiceConfig) -> bool {
    use rustyram::settings::normalize_exclude;
    svc.areas == ours.areas && svc.auto == ours.auto && normalize_exclude(&svc.exclude) == normalize_exclude(&ours.exclude)
}

/// «1 процесс», «3 процесса», «7 процессов».
pub fn processes(n: usize) -> String {
    let w = match (n % 10, n % 100) { (1, 11) => "процессов", (1, _) => "процесс", (2..=4, 12..=14) => "процессов", (2..=4, _) => "процесса", _ => "процессов" };
    format!("{n} {w}")
}

fn win() -> Option<SettingsWindow> { WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) }

/// Тёмный заголовок окна и подложка Mica (Windows 11; на 10 атрибутов нет — false).
fn chrome(w: &slint::Window, dark: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let h = crate::popup::hwnd_of(w);
    if h == 0 { return false; }
    let (dark, mica) = (dark as i32, 2i32);
    // SAFETY: hwnd живой; DWMWA_USE_IMMERSIVE_DARK_MODE = 20, DWMWA_SYSTEMBACKDROP_TYPE = 38 (2 — Mica), значения по 4 байта
    unsafe {
        DwmSetWindowAttribute(h as _, 20, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(h as _, 38, (&mica as *const i32).cast(), 4) == 0
    }
}

pub fn open(app: &Shared, section: Section) {
    let w = match win() {
        Some(w) => w,
        None => {
            let Ok(w) = SettingsWindow::new() else { return };
            wire(app, &w);
            WIN.with(|c| *c.borrow_mut() = Some(w.clone_strong()));
            SVC.with(|s| s.set((0, false)));
            w
        }
    };
    let dark = winsys::system_dark();
    w.global::<Theme>().set_dark(dark);
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.global::<Theme>().set_shield(crate::popup::shield());
    match section {
        Section::About => { w.set_page(Section::Settings as i32); w.global::<Cfg>().set_settings_tab(2); }
        s => w.set_page(s as i32),
    }
    fill(app, &w);
    check_service();
    let _ = w.show();
    crate::appearance::fit(&w);
    w.set_mica(chrome(w.window(), w.global::<Theme>().get_dark()));
    w.window().set_minimized(false);
    // SAFETY: своё окно; право на передний план даёт клик по трею
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(crate::popup::hwnd_of(w.window()) as _) };
}

fn close() {
    let Some(w) = WIN.with(|w| w.borrow_mut().take()) else { return };
    let _ = w.hide();
    drop(w);
    crate::popup::trim_self_later();
}

/// Колбэки окна. Каждый берёт `App` из `APP`, чтобы окно не держало его сильной ссылкой.
fn wire(app: &Shared, w: &SettingsWindow) {
    let with_app = |f: fn(&Shared)| move || app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { f(a) });
    w.window().on_close_requested(|| {
        // уничтожать окно изнутри его же обработчика нельзя — следующим кругом цикла событий
        slint::Timer::single_shot(std::time::Duration::ZERO, close);
        slint::CloseRequestResponse::HideWindow
    });
    let a = app.clone();
    w.on_page_changed(move |_| { if let Some(w) = win() { fill(&a, &w); } });
    let cfg = w.global::<Cfg>();
    cfg.on_sort_procs(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        // тот же столбец — обратный порядок; новый: имя по алфавиту, числа — от больших
        SORT.with(|s| { let (k, asc) = s.get(); s.set(if k == key { (key, !asc) } else { (key, key == 0) }); });
        refresh(a);
    }));
    cfg.on_filter_procs(|t| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        FILTER.with(|f| *f.borrow_mut() = t.to_string());
        refresh(a);
    }));
    cfg.on_trim(|pid| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim(a, pid as u32) }));
    cfg.on_trim_group(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim_group(a, &key) }));
    cfg.on_set_chip(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { CHIP.with(|c| c.set(i)); refresh(a); }));
    cfg.on_toggle_group(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        OPEN.with(|o| { let mut o = o.borrow_mut(); if !o.remove(key.as_str()) { o.insert(key.to_string()); } });
        refresh(a);
    }));
    cfg.on_toggle_exclude(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        {
            let mut s = a.borrow_mut();
            let ex = &mut s.settings.exclude;
            match ex.iter().position(|k| *k == key.as_str()) { Some(i) => { ex.remove(i); } None => ex.push(key.to_string()) }
            s.settings.exclude = rustyram::settings::normalize_exclude(&s.settings.exclude);
        }
        rules_changed(a);
    }));
    cfg.on_set_threshold(|v| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let auto = s.settings.auto; s.settings.auto = picked(auto, 0, v.max(0) as u32); s.apply_auto(); }
        rules_changed(a);
    }));
    cfg.on_set_mode(|service| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        let svc = SVC.with(|c| c.get().0);
        if !service { elevated("--uninstall-service".into()) }
        else if svc == 7 { elevated("--restart-service".into()) }
        else if matches!(svc, 2..=4) { elevated(app::install_service_arg(a)) }
    }));
    cfg.on_apply_service(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { push_rules(a) }));
    cfg.on_clean_now(with_app(app::start_clean));
    cfg.on_set_preset(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        a.borrow_mut().settings.areas = if i == 0 { Areas::quick() } else { Areas::deep() };
        rules_changed(a);
    }));
    cfg.on_toggle_area(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let v = slot(&mut s.settings.areas, AREAS[i as usize].0); *v = !*v; }
        rules_changed(a);
    }));
    cfg.on_changed(with_app(read_back));
    w.global::<Theme>().on_appearance_changed(|| app::APP.with(|a| if let Some(app) = a.borrow().as_ref() && let Some(w) = win() {
        let t = w.global::<Theme>();
        app.borrow_mut().settings.appearance = rustyram::settings::Appearance {
            brightness: t.get_brightness().clamp(0, 2) as u8, motion: t.get_motion(),
            tray: t.get_tray_mode().clamp(0, 1) as u8, tray_frame: t.get_tray_frame().clamp(0, 2) as u8,
        };
        app::invalidate_icon(app);
        save_and_fill(app);
    }));
    cfg.on_pick(|which, i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        {
            let mut s = a.borrow_mut();
            let auto = s.settings.auto;
            s.settings.auto = picked(auto, which as usize, pick_value(auto, which as usize, i));
            s.apply_auto();
        }
        rules_changed(a);
    }));
    cfg.on_hotkey_key(|text, ctrl, alt, shift, meta| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        match rustyram::hotkey::from_key(&text, ctrl, alt, shift, meta) {
            Some(k) => set_hotkey(a, k),
            None => if let Some(w) = win() {
                w.global::<Cfg>().set_hotkey_error("Нужно сочетание с Ctrl, Alt, Shift или Win и буквой, цифрой или F1–F24".into());
            },
        }
    }));
    cfg.on_hotkey_clear(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { set_hotkey(a, String::new()) }));
    cfg.on_install(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { elevated(app::install_service_arg(a)) }));
    cfg.on_uninstall(|| elevated("--uninstall-service".into()));
    cfg.on_start_service(|| elevated("--restart-service".into()));
    cfg.on_open_log(|| {
        let p = rustyram::service::install::log_path();
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
    });
    cfg.on_open_url(|u| { let _ = std::process::Command::new("explorer").arg(u.as_str()).spawn(); });
    cfg.on_check_updates(check_updates);
    cfg.on_apply_update(apply_update);
    cfg.on_install_start(app::install_to_start);
    cfg.on_restart_admin(app::restart_elevated);
    let a = app.clone();
    cfg.on_set_admin_start(move |on| app::toggle_admin_start(&a, on));
}

/// Новое сочетание: зарегистрировать сразу, занято — подсветить.
fn set_hotkey(app: &Shared, k: String) {
    app.borrow_mut().settings.hotkey = k;
    let err = app::apply_hotkey(app);
    if let Some(w) = win() { w.global::<Cfg>().set_hotkey_error(err.into()); }
    save_and_fill(app);
}

fn picks(a: Auto) -> ModelRc<Pick> { ModelRc::new(VecModel::from((0..3).map(|i| pick_model(a, i)).collect::<Vec<_>>())) }

/// Поменялись правила очистки: сохранить и, если служба работает, дать их и ей.
pub(crate) fn rules_changed(app: &Shared) {
    save_and_fill(app);
    // с правами — молча сразу; без прав — кнопка «Применить к службе» (одно окно UAC на все правки)
    if SVC.with(|c| c.get().0) == 1 && winsys::is_elevated() { push_rules(app); }
}

/// Отдать службе правила программы: с правами — по каналу, без — через UAC (`--svc-config`).
fn push_rules(app: &Shared) {
    let cfg = app.borrow().settings.service_config();
    if winsys::is_elevated() {
        std::thread::spawn(move || {
            let r = Conn::open(TIMEOUT).map_err(|e| format!("{e:?}")).and_then(|mut c| c.call(Request::SetConfig { cfg }).map_err(|e| format!("{e:?}")));
            let note = match r {
                Ok(Response::Ok) => String::new(),
                Ok(Response::Denied { why }) => why,
                Ok(r) => format!("Служба ответила: {r:?}"),
                Err(e) => format!("Служба не ответила: {e}"),
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
                check_service();
            });
        });
    } else {
        elevated(format!("--svc-config {}", rustyram::ipc::config_arg(&cfg)));
    }
}

pub(crate) fn save_and_fill(app: &Shared) {
    let _ = app.borrow().settings.save();
    if let Some(w) = win() { fill(app, &w); w.set_mica(chrome(w.window(),w.global::<Theme>().get_dark())); }
    crate::popup::refresh(app);
}

/// Всё из настроек — в окно.
fn fill(app: &Shared, w: &SettingsWindow) {
    let cfg = w.global::<Cfg>();
    let s = app.borrow().settings.clone();
    crate::appearance::apply(w.global::<Theme>(), s.appearance);
    cfg.set_version(env!("CARGO_PKG_VERSION").into());
    let (svc, admin) = SVC.with(|c| c.get());
    cfg.set_svc(svc);
    cfg.set_admin(admin);
    let elevated = winsys::is_elevated();
    cfg.set_elevated(elevated);
    cfg.set_admin_member(winsys::in_admin_group());
    cfg.set_admin_start(s.admin_start);
    cfg.set_preset(preset_index(&s.areas));
    let est = s.est_mb[preset_index(&s.areas) as usize];
    cfg.set_estimate(if est > 0 { format!("~{}", crate::popup::fmt_size(est * 1024 * 1024)) } else { String::new() }.into());
    cfg.set_battery(s.auto.pause_on_battery);
    cfg.set_threshold(if s.auto.enabled && s.auto.threshold_on { s.auto.threshold_pct as i32 } else { 0 });
    cfg.set_last_threshold(s.auto.threshold_pct as i32);
    let svc_cfg = SVC_CFG.with(|c| c.borrow().clone());
    cfg.set_svc_dirty(svc == 1 && svc_cfg.is_some_and(|c| !same_rules(&c, &s.service_config())));
    tray_previews(w, s.appearance);
    // с правами администратора чистим системное и без службы
    cfg.set_areas(area_model(s.areas, svc == 1 || elevated, admin || elevated));
    cfg.set_picks(picks(s.auto));
    cfg.set_fullscreen(s.pause_in_fullscreen);
    cfg.set_hotkey(s.hotkey.as_str().into());
    cfg.set_notify(s.notify);
    cfg.set_autostart(s.autostart);
    cfg.set_svc_log(rustyram::service::install::log_path().display().to_string().into());
    cfg.set_can_install(!crate::install::is_installed() && !crate::install::is_dev_build());
    cfg.set_update_status(UPDATE_STATUS.with(|u| u.borrow().clone()).into());
    cfg.set_update_ready(PENDING.with(|p| p.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default()).into());
    refresh(app);
}

/// Живые цифры: раз в тик трея, пока окно открыто.
pub fn refresh(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    let st = mem::status();
    let a = app.borrow();
    let share = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f32 / b as f32 };
    cfg.set_ram(share(st.used(), st.total));
    cfg.set_ram_text(format!("{} из {} ГБ", trayicon::gb(st.used()), trayicon::gb(st.total)).into());
    cfg.set_commit_text(format!("{} из {} ГБ", trayicon::gb(st.commit), trayicon::gb(st.commit_limit)).into());
    cfg.set_cache_text(format!("{} ГБ", trayicon::gb(st.cache)).into());
    cfg.set_swap_text(if st.swap_total == 0 { "выключен".into() } else { format!("{} из {} ГБ", trayicon::gb(st.swap), trayicon::gb(st.swap_total)).into() });
    let mb = a.settings.freed_total_mb;
    cfg.set_freed_text(if mb >= 10 * 1024 { format!("{} ГБ", mb / 1024) } else { format!("{mb} МБ") }.into());
    cfg.set_busy(a.busy);
    let (freed, ago) = a.last_clean_text();
    cfg.set_last_freed(freed.into());
    cfg.set_last_ago(ago.into());
    if w.get_page() == Section::Overview as i32 {
        cfg.set_map(crate::map::update(cfg.get_map(), &procs::groups(&procs::own()), &st, MAP_ASPECT, 14, Some(&a)));
    }
    let (line, area) = rustyram::history::graph_path(&a.hist.values(), a.hist.cap(), 308.0, 64.0);
    cfg.set_line(line.into());
    cfg.set_area(area.into());
    cfg.set_times(ModelRc::new(VecModel::from(chart_times(winsys::local_minutes()))));
    if w.get_page() == Section::Processes as i32 {
        let (key, asc) = SORT.with(std::cell::Cell::get);
        let chip = CHIP.with(std::cell::Cell::get);
        let windows = if chip == 3 { procs::window_pids() } else { Default::default() };
        let list = FILTER.with(|f| proc_list(&procs::own(), &f.borrow(), chip, key, asc, &windows));
        let in_ram: u64 = list.iter().map(|g| g.ws).sum();
        let n: usize = list.iter().map(|g| g.procs.len()).sum();
        cfg.set_proc_sort(key);
        cfg.set_proc_asc(asc);
        cfg.set_chip(chip);
        cfg.set_proc_footer(format!("Программ: {}, {}, в ОЗУ у них {}", list.len(), processes(n), crate::popup::fmt_size(in_ram)).into());
        let open = OPEN.with(|o| o.borrow().clone());
        let mut items: Vec<ProcItem> = vec![];
        for g in list {
            let first = g.procs[0].pid;
            let (badge, badge_ok) = a.badge(first);
            let expanded = g.procs.len() > 1 && open.contains(&g.key);
            items.push(ProcItem {
                pid: first as i32, key: g.key.as_str().into(), name: crate::map::short(&g.name).into(), count: g.procs.len() as i32, child: false, expanded,
                excluded: a.settings.exclude.contains(&g.key),
                leak: g.procs.iter().any(|p| a.leaks.contains(&p.pid)),
                mb: crate::popup::fmt_size(g.private).into(), ws: crate::popup::fmt_size(g.ws).into(), swap: crate::popup::fmt_size(g.swapped()).into(),
                badge: badge.into(), badge_ok, icon: crate::popup::proc_icon(&g.path),
            });
            if expanded {
                for p in &g.procs {
                    let (badge, badge_ok) = a.badge(p.pid);
                    items.push(ProcItem {
                        pid: p.pid as i32, key: g.key.as_str().into(), name: format!("{}, PID {}", crate::map::short(&g.name), p.pid).into(), count: 1, child: true, expanded: false,
                        excluded: false, leak: a.leaks.contains(&p.pid),
                        mb: crate::popup::fmt_size(p.private).into(), ws: crate::popup::fmt_size(p.ws).into(), swap: crate::popup::fmt_size(p.swapped()).into(),
                        badge: badge.into(), badge_ok, icon: Default::default(),
                    });
                }
            }
        }
        cfg.set_procs(ModelRc::new(VecModel::from(items)));
    }
}

/// Подписи под графиком за час: час назад, −45, −30, −15 мин и сейчас — «14:50» … «15:50».
pub fn chart_times(now_min: u32) -> Vec<slint::SharedString> {
    (0..5).rev().map(|k| {
        let m = (now_min + 24 * 60 - 15 * k) % (24 * 60);
        format!("{:02}:{:02}", m / 60, m % 60).into()
    }).collect()
}

/// Значок трея, как он будет выглядеть на тёмной и светлой панели задач (настоящие пиксели, 32 × 32).
fn tray_previews(w: &SettingsWindow, ap: rustyram::settings::Appearance) {
    let ap = ap.clamped();
    let look = trayicon::Look { logo: ap.tray == 0, frame: ap.tray_frame, spark: false };
    let img = |light: bool| {
        let px = trayicon::pixels(62, trayicon::Level::Normal, 32, light, look);
        let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&rgba, 32, 32))
    };
    let t = w.global::<Theme>();
    t.set_tray_on_dark(img(false));
    t.set_tray_on_light(img(true));
}

/// Только «Очищаю…» на кнопке «Обзора» — сразу по нажатию, остальное догонит тик.
pub fn set_busy(busy: bool) {
    if let Some(w) = win() { w.global::<Cfg>().set_busy(busy); }
}

/// Замечание к очистке (без службы, нет прав) — под итогом на «Обзоре».
pub fn cleaned(text: String) {
    if let Some(w) = win() { w.global::<Cfg>().set_clean_note(text.into()); }
}

/// Окно → настройки: прочитать, проверить, сохранить, применить.
fn read_back(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    {
        let mut a = app.borrow_mut();
        let s = &mut a.settings;
        s.pause_in_fullscreen = cfg.get_fullscreen();
        s.auto.pause_on_battery = cfg.get_battery();
        s.notify = cfg.get_notify();
        if s.autostart != cfg.get_autostart() {
            s.autostart = cfg.get_autostart();
            let _ = winsys::set_autostart(s.autostart);
        }
        a.apply_auto();
    }
    rules_changed(app);
}

/// Служба: состояние и (если работает) её настройки — в фоне.
fn check_service() {
    std::thread::spawn(|| {
        let (svc, admin) = app::service_state();
        let cfg = if svc == 1 {
            Conn::open(TIMEOUT).ok().and_then(|mut c| match c.call(Request::GetConfig) { Ok(Response::Config { cfg }) => Some(cfg), _ => None })
        } else { None };
        let _ = slint::invoke_from_event_loop(move || {
            SVC.with(|c| c.set((svc, admin)));
            let Some(w) = win() else { return };
            let c = w.global::<Cfg>();
            SVC_CFG.with(|c| *c.borrow_mut() = cfg);
            let _ = c;
            app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { fill(a, &w) });
        });
    });
}

/// Установить/удалить службу или отдать ей правила: себя же с ключом через UAC, потом — спросить службу заново.
fn elevated(arg: String) {
    if let Some(w) = win() { w.global::<Cfg>().set_svc(5); w.global::<Cfg>().set_svc_note("".into()); }
    std::thread::spawn(move || {
        let r = std::env::current_exe().ok().and_then(|exe| winsys::run_elevated(&exe, &arg));
        let _ = slint::invoke_from_event_loop(move || {
            let note = match r {
                Some(0) => "",
                None => "Отменено",
                Some(_) => "Не получилось — подробности в журнале службы",
            };
            if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
            check_service();
        });
    });
}

/// Итог проверки обновлений: строкой в «О программе» (и запомнить — окно могут открыть позже).
fn set_update(text: String, busy: bool) {
    UPDATE_STATUS.with(|u| *u.borrow_mut() = text.clone());
    let Some(w) = win() else { return };
    let c = w.global::<Cfg>();
    c.set_update_busy(busy);
    c.set_update_status(text.into());
    c.set_update_ready(PENDING.with(|p| p.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default()).into());
}

/// Новая версия годится, только если у exe есть SHA-256 от GitHub: без него не проверить, что скачали.
fn offer(r: update::Release) -> String {
    let v = r.version.clone();
    if r.exe_url.is_some() && r.digest.is_some() {
        PENDING.with(|p| *p.borrow_mut() = Some(r));
        format!("Вышла версия {v}")
    } else {
        format!("Вышла версия {v}, но в релизе нет проверяемого exe — скачайте её со страницы GitHub")
    }
}

/// Кнопка «Проверить обновления» (и пункт трея).
pub fn check_updates() {
    set_update("Проверка обновлений…".into(), true);
    std::thread::spawn(|| {
        let r = update::latest();
        let _ = slint::invoke_from_event_loop(move || {
            let text = match r {
                Ok(Some(r)) if update::is_newer(&r.version, env!("CARGO_PKG_VERSION")) => offer(r),
                Ok(_) => format!("У вас последняя версия ({})", env!("CARGO_PKG_VERSION")),
                Err(e) => format!("Не удалось проверить: {e}"),
            };
            set_update(text, false);
        });
    });
}

/// Тихо через минуту после старта: нашлось — одно уведомление, ошибки сети молча.
pub fn check_updates_quietly() {
    slint::Timer::single_shot(std::time::Duration::from_secs(60), || {
        std::thread::spawn(|| {
            let Ok(Some(r)) = update::latest() else { return };
            if !update::is_newer(&r.version, env!("CARGO_PKG_VERSION")) { return; }
            let _ = slint::invoke_from_event_loop(move || {
                let v = r.version.clone();
                let text = offer(r);
                set_update(text, false);
                crate::tray::toast(&format!("Вышла RustyRAM {v}"), "Обновить можно в настройках, «О программе»");
            });
        });
    });
}

/// «Обновить до …». Установленная копия: обновляет сама себя через UAC (`--update`) — в Program Files
/// программа с обычными правами не пишет. Неустановленная (dist, скачанная): скачать, сверить SHA-256, подменить exe.
/// Потом — запустить новую копию и уйти.
fn apply_update() {
    let Some(rel) = PENDING.with(|p| p.borrow().clone()) else { return };
    set_update("Загрузка обновления…".into(), true);
    std::thread::spawn(move || {
        let r = (|| -> Result<std::path::PathBuf, String> {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if crate::install::is_installed() {
                return match winsys::run_elevated(&exe, crate::install::UPDATE_ARG) {
                    Some(0) => Ok(exe),
                    None => Err("нужны права администратора, а в окне UAC отказались".into()),
                    Some(_) => Err("подробности — в журнале службы".into()),
                };
            }
            let (url, digest) = (rel.exe_url.ok_or("нет exe")?, rel.digest.ok_or("нет SHA-256")?);
            let bytes = update::https_get(&url, |_, _| {})?;
            update::verify(&bytes, &digest)?;
            update::swap_in(&exe, &bytes)?;
            Ok(exe)
        })();
        let _ = slint::invoke_from_event_loop(move || match r {
            Ok(exe) => {
                // мьютекс отпускаем заранее, иначе новая копия решит, что она вторая
                crate::tray::release();
                match crate::install::launch(&exe, crate::install::SETTINGS_ARG) {
                    Ok(()) => crate::tray::exit_now(),
                    Err(e) => set_update(format!("Обновилось, но не запустилось: {e}. Запустите RustyRAM заново."), false),
                }
            }
            Err(e) => set_update(format!("Не обновилось: {e}"), false),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Все разделы рисуются в обеих темах; кадры — в target/settings-*.bmp.
    #[test]
    fn pages_render() {
        crate::test_ui::init();
        for dark in [false, true] {
            let w = SettingsWindow::new().unwrap();
            w.global::<Theme>().set_dark(dark);
            // в тесте время не идёт: без анимации страница не проявилась бы
            w.global::<Theme>().set_motion(false);
            w.window().set_size(slint::PhysicalSize::new(1040, 740));
            let c = w.global::<Cfg>();
            c.set_version("0.1.0".into());
            c.set_ram(0.63); c.set_ram_text("10,1 из 16 ГБ".into()); c.set_map(crate::map::sample(MAP_ASPECT, 14));
            c.set_proc_footer("Программ: 2, 13 процессов, в ОЗУ у них 1,2 ГБ".into());
            let mut ring = rustyram::history::Ring::new(1800);
            for i in 0..1800 { ring.push((60.0 + 15.0 * (i as f32 / 120.0).sin()) as u8); }
            let (line, area) = rustyram::history::graph_path(&ring.values(), 1800, 308.0, 64.0);
            c.set_line(line.into()); c.set_area(area.into());
            c.set_times(ModelRc::new(VecModel::from(chart_times(15 * 60 + 50))));
            c.set_commit_text("14,2 из 31,5 ГБ".into());
            c.set_cache_text("4,3 ГБ".into()); c.set_swap_text("1,1 из 3,9 ГБ".into()); c.set_freed_text("2 345 МБ".into());
            c.set_procs(ModelRc::new(VecModel::from(vec![
                ProcItem { pid: 1, key: "firefox.exe".into(), name: "firefox".into(), count: 12, child: false, expanded: true, excluded: false, mb: "2,3 ГБ".into(), ws: "1,1 ГБ".into(), swap: "1,2 ГБ".into(), leak: true, badge: "".into(), badge_ok: true, icon: crate::popup::proc_icon(&(std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into()) + r"\explorer.exe")) },
                ProcItem { pid: 1, key: "firefox.exe".into(), name: "firefox, PID 1".into(), count: 1, child: true, expanded: false, excluded: false, mb: "1,4 ГБ".into(), ws: "700 МБ".into(), swap: "700 МБ".into(), leak: false, badge: "".into(), badge_ok: true, icon: Default::default() },
                ProcItem { pid: 2, key: "telegram.exe".into(), name: "Telegram".into(), count: 1, child: false, expanded: false, excluded: true, mb: "812 МБ".into(), ws: "96 МБ".into(), swap: "716 МБ".into(), leak: false, badge: "−640 МБ".into(), badge_ok: true, icon: Default::default() },
            ])));
            c.set_areas(area_model(Areas { all_ws: true, ..Areas::deep() }, true, true));
            c.set_picks(picks(Auto::default()));
            c.set_hotkey("Ctrl+F1".into());
            c.set_last_freed("2,4 ГБ".into()); c.set_last_ago("только что".into());
            w.global::<Theme>().set_shield(crate::popup::shield());
            c.set_admin_member(true);
            c.set_svc(1); c.set_svc_dirty(true); c.set_svc_log(r"C:\ProgramData\RustyRAM\service.log".into());
            c.set_estimate("~1,8 ГБ".into()); c.set_freed_text("2 345 МБ".into()); c.set_threshold(85); c.set_battery(true);
            tray_previews(&w, rustyram::settings::Appearance::default());
            w.show().unwrap();
            // страницы 0–3 (первая — целиком по высоте), «Настройки» — по вкладкам; 6 и 7 — маленький экран
            for (shot, page, tab, (sw, sh)) in [(0, 0, 0, (1040, 1300)), (1, 1, 0, (1040, 740)), (2, 2, 0, (1040, 800)), (3, 3, 0, (1040, 740)), (4, 3, 1, (1040, 740)), (5, 3, 2, (1040, 740)), (6, 0, 0, (640, 480)), (7, 2, 0, (640, 900)), (8, 0, 0, (1040, 740))] {
                w.window().set_size(slint::PhysicalSize::new(sw, sh));
                w.set_fit_width(sw as f32);
                w.set_fit_height(sh as f32);
                w.set_page(page);
                c.set_settings_tab(tab);
                let page = shot;
                if shot == 8 {
                    // щелчок по самому большому куску карты: он выбран, под картой — его действия
                    let before = crate::test_ui::render(sw, sh);
                    let position = slint::LogicalPosition::new(100.0, 260.0);
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
                    let after = crate::test_ui::render(sw, sh);
                    let row = |px: &[[u8; 4]]| px[478 * sw as usize..500 * sw as usize].to_vec();
                    assert_ne!(row(&before), row(&after), "щелчок по карте ничего не показал");
                }
                let px = crate::test_ui::render(sw, sh);
                let bg = px[10];
                assert!(px.iter().filter(|p| **p != bg).count() > 5000, "страница {page} почти пустая");
                crate::test_ui::save_bmp(&format!("{}/target/settings-{page}-{}.bmp", env!("CARGO_MANIFEST_DIR"), if dark { "dark" } else { "light" }), sw, sh, &px);
            }
        }
    }

    #[test]
    fn process_list_sorts_and_filters() {
        const MB: u64 = 1024 * 1024;
        let p = |pid, name: &str, private, ws| procs::Proc { pid, name: name.into(), private, ws, path: String::new() };
        let v = vec![p(1, "Code.exe", 30 * MB, 10 * MB), p(2, "chrome.exe", 400 * MB, 40 * MB), p(4, "chrome.exe", 300 * MB, 1), p(3, "Telegram.exe", 20 * MB, 5 * MB)];
        let none = Default::default();
        let keys = |g: Vec<procs::Group>| g.iter().map(|g| g.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(proc_list(&v, "", 0, 1, false, &none)), ["chrome.exe", "code.exe", "telegram.exe"], "по программам, всего — от больших");
        assert_eq!(proc_list(&v, "", 0, 1, false, &none)[0].procs.len(), 2, "два процесса хрома — одна строка");
        assert_eq!(keys(proc_list(&v, "", 0, 0, true, &none)), ["chrome.exe", "code.exe", "telegram.exe"], "имя без учёта регистра");
        assert_eq!(keys(proc_list(&v, " TELE", 0, 1, false, &none)), ["telegram.exe"], "поиск без учёта регистра");
        assert_eq!(keys(proc_list(&v, "", 1, 1, false, &none)), ["chrome.exe"], "тяжёлые — от 500 МБ на программу");
        assert_eq!(keys(proc_list(&v, "", 2, 1, false, &none)), ["chrome.exe"], "браузеры");
        let w = ([3u32].into_iter().collect(), [2u32].into_iter().collect());
        assert_eq!(keys(proc_list(&v, "", 3, 1, false, &w)), ["telegram.exe"], "свёрнутые: окно свёрнуто, открытых нет");
        assert_eq!(processes(1), "1 процесс");
        assert_eq!(processes(3), "3 процесса");
        assert_eq!(processes(11), "11 процессов");
        assert_eq!(processes(22), "22 процесса");
    }

    #[test]
    fn chart_times_wrap_midnight() {
        let t: Vec<String> = chart_times(20).iter().map(|s| s.to_string()).collect();
        assert_eq!(t, ["23:20", "23:35", "23:50", "00:05", "00:20"]);
    }

    #[test]
    fn service_rules_compared_loosely() {
        let ours = ServiceConfig { exclude: vec!["Game.exe".into()], ..ServiceConfig::default() };
        let svc = ServiceConfig { exclude: vec!["game.exe".into()], ..ServiceConfig::default() };
        assert!(same_rules(&svc, &ours), "регистр в белом списке не важен");
        assert!(!same_rules(&ServiceConfig { areas: Areas::deep(), ..svc }, &ours));
    }

    #[test]
    fn dropdown_values() {
        assert_eq!(choices(THRESHOLDS, 88), [0, 60, 70, 75, 80, 85, 88, 90, 95]);
        assert_eq!(choices(COOLDOWNS, 5), COOLDOWNS);
        assert_eq!(label(0, "%"), "выкл");
        assert_eq!(label(90, "%"), "90 %");
        assert_eq!(label(120, "мин"), "2 ч");
        assert_eq!(label(30, "мин"), "30 мин");
        let a = Auto { threshold_on: false, every_min: 0, ..Auto::default() };
        assert_eq!(picked(a, 0, 90), Auto { threshold_on: true, threshold_pct: 90, ..a }, "порог включили");
        let off = picked(Auto::default(), 0, 0);
        assert!(!off.threshold_on && off.enabled, "таймер ещё работает");
        let none = picked(off, 2, 0);
        assert!(!none.enabled && none.every_min == 0, "всё выключено");
        assert_eq!(picked(Auto::default(), 1, 15).cooldown_min, 15);
        assert_eq!(current(Auto { threshold_on: false, ..Auto::default() }, 0), 0);
    }

    #[test]
    fn area_rows_hints() {
        let a = Areas::deep();
        let find = |rows: &[Row], k: &str| rows.iter().find(|r| r.key == k).cloned().unwrap();
        let no_svc = area_rows(a, false, true);
        assert_eq!(no_svc.len(), 6);
        let st = find(&no_svc, "all_ws");
        assert!(st.locked && !st.checked && st.hint.starts_with("Нужна служба"), "недоступное — с замком и без галочки");
        assert!(!find(&no_svc, "own_ws").locked && find(&no_svc, "own_ws").checked);
        let user = area_rows(a, true, false);
        assert_eq!(find(&user, "all_ws").hint, "Только для администратора");
        assert!(find(&user, "all_ws").locked);
        let admin = area_rows(Areas::quick(), true, true);
        assert_eq!(admin.len(), AREAS.len());
        assert_eq!(find(&admin, "all_ws"), Row { key: "all_ws", checked: false, locked: false, hint: "" });
        // уровни: быстрая — только зелёные, глубокая — без красных
        for (key, .., tier) in AREAS {
            let mut q = Areas::quick();
            assert_eq!(*slot(&mut q, key), tier == 0, "{key}");
            let mut d = Areas::deep();
            assert_eq!(*slot(&mut d, key), tier < 2, "{key}");
        }
    }
}
