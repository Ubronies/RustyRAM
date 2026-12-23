//! Настройки: пользовательские (`%APPDATA%\RustyRAM\settings.json`) и службы
//! (`%ProgramData%\RustyRAM\service.json`). Битый файл уходит в `.bak`, вместо него — умолчания.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;
use std::path::{Path, PathBuf};

/// Что чистить. Без службы `all_ws` работает как `own_ws` (чужие процессы недоступны).
/// Весь список ожидания и изменённые страницы убраны в 0.1.7: после них компьютер тормозит.
/// Старые поля в файлах и в запросах просто игнорируются.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Areas {
    pub own_ws: bool,
    pub all_ws: bool,
    pub file_cache: bool,
    pub standby_low: bool,
    pub registry: bool,
    pub combine: bool,
}

/// Версия набора областей в файле настроек: до 0.1.7 — 0 (поля не было), с 0.1.7 — 2.
pub const AREAS_VER: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preset { Quick, Deep, Custom }

impl Areas {
    /// Быстрая — только то, что не замедляет работу после очистки: программы из памяти не выгружаются.
    pub fn quick() -> Areas { Areas { standby_low: true, registry: true, combine: true, file_cache: true, ..Default::default() } }
    /// Глубокая — ещё выгрузить ваши программы: свёрнутые потом на миг подтормаживают.
    pub fn deep() -> Areas { Areas { own_ws: true, ..Areas::quick() } }
    /// Все программы компьютера: после этого подтормаживает всё сразу.
    pub fn has_slow(&self) -> bool { self.all_ws }
    /// Автоочистка «тормозное» не трогает никогда — его чистят только вручную (как «*» у Mem Reduct).
    pub fn for_auto(self) -> Areas { Areas { all_ws: false, ..self } }
    /// Настройки до 0.1.7: прежние «Быстрая» и «Глубокая» → новая «Быстрая»; свой набор остаётся
    /// (без удалённых областей — их отбросил разбор файла). Зовётся один раз — по версии в файле.
    fn migrated(self) -> Areas {
        let presets = [
            Areas { own_ws: true, all_ws: true, standby_low: true, ..Default::default() }, // 0.1.0–0.1.3, «Быстрая»
            Areas { own_ws: true, standby_low: true, registry: true, combine: true, ..Default::default() }, // 0.1.4–0.1.6, «Быстрая»
            Areas { own_ws: true, all_ws: true, file_cache: true, standby_low: true, registry: true, combine: true }, // «Глубокая»
        ];
        if presets.contains(&self) { Areas::quick() } else { self }
    }
    pub fn preset(&self) -> Preset {
        if *self == Areas::quick() { Preset::Quick } else if *self == Areas::deep() { Preset::Deep } else { Preset::Custom }
    }
    /// Отмечено хоть что-то, кроме своих процессов.
    pub fn needs_service(&self) -> bool { *self != Areas { own_ws: self.own_ws, ..Default::default() } }
    /// Отмечен только кэш Windows: без службы или прав такая очистка не сделает ничего.
    pub fn only_system(&self) -> bool { self.needs_service() && !self.own_ws && !self.all_ws }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Auto {
    /// автоочистка вообще (по порогу или таймеру)
    pub enabled: bool,
    /// чистить по порогу; выкл — только по таймеру
    pub threshold_on: bool,
    pub threshold_pct: u8,
    /// по порогу — не чаще раза в столько минут
    pub cooldown_min: u32,
    /// по таймеру; 0 — выключено
    pub every_min: u32,
    /// ноутбук от батареи — не чистить
    pub pause_on_battery: bool,
}

impl Default for Auto {
    fn default() -> Self { Auto { enabled: true, threshold_on: true, threshold_pct: 90, cooldown_min: 5, every_min: 30, pause_on_battery: true } }
}

/// Белый список: имена exe без учёта регистра, которые автоочистка и общая очистка не выгружают из ОЗУ.
/// Приходит и в службу — поэтому с пределами: не больше 200 имён по 260 символов.
pub fn normalize_exclude(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = v.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty() && n.len() <= 260 && !n.contains(['\\', '/'])).collect();
    out.sort();
    out.dedup();
    out.truncate(200);
    out
}

/// UI-only preferences. No service/cleanup permissions are stored here.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Appearance {
    /// 0 — как в Windows, 1 — тёмная, 2 — светлая
    pub brightness: u8,
    pub motion: bool,
    /// значок в трее: 0 — эмблема, 1 — цифры
    pub tray: u8,
    /// цифры в трее: 0 — без фона, 1 — в рамке, 2 — на плашке
    pub tray_frame: u8,
}
impl Default for Appearance {
    fn default() -> Self { Self { brightness: 0, motion: true, tray: 1, tray_frame: 0 } }
}
impl Appearance {
    pub fn clamped(mut self) -> Self {
        self.brightness = self.brightness.min(2);
        self.tray = self.tray.min(1);
        self.tray_frame = self.tray_frame.min(2);
        self
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub areas: Areas,
    pub auto: Auto,
    pub warn_pct: u8,
    pub danger_pct: u8,
    pub hotkey: String,
    pub notify: bool,
    pub autostart: bool,
    pub pause_in_fullscreen: bool,
    pub freed_total_mb: u64,
    /// от обновления службы до этой версии программы отказались (UAC «Нет») — больше не спрашиваем сами
    pub svc_update_declined: String,
    /// запускаться с правами администратора без UAC (через задачу планировщика)
    pub admin_start: bool,
    /// версия набора областей; нет в файле — 0 (до 0.1.7)
    #[serde(default)]
    pub areas_ver: u32,
    /// белый список (см. `normalize_exclude`)
    pub exclude: Vec<String>,
    /// сколько обычно освобождает каждый режим (безопасная, глубокая, своя), МБ — для «Очистить (~1,8 ГБ)»
    pub est_mb: [u64; 3],
    /// последний набор «Своя»: щелчок по «Безопасной» или «Глубокой» его не стирает
    pub own_set: Option<Areas>,
    /// при первом закрытии окна уже сказали, что программа осталась в трее
    pub tray_told: bool,
    /// от установки этой версии в Program Files отказались (UAC «Нет») — сами больше не просим
    pub install_declined: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            appearance: Appearance::default(),
            areas: Areas::quick(), auto: Auto::default(), warn_pct: 80, danger_pct: 90, hotkey: "Ctrl+F1".into(),
            notify: true, autostart: true, pause_in_fullscreen: true, freed_total_mb: 0, svc_update_declined: String::new(), admin_start: false,
            areas_ver: AREAS_VER, exclude: vec![], est_mb: [0; 3], own_set: None, tray_told: false, install_declined: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ServiceConfig {
    pub areas: Areas,
    pub auto: Auto,
    /// как у `Settings::areas_ver`
    #[serde(default)]
    pub areas_ver: u32,
    pub exclude: Vec<String>,
}

/// Служба чистит весь компьютер, в том числе чужие сеансы, — по умолчанию только безопасное.
impl Default for ServiceConfig {
    fn default() -> Self { ServiceConfig { areas: Areas::quick(), auto: Auto::default(), areas_ver: AREAS_VER, exclude: vec![] } }
}

fn load<T: DeserializeOwned + Default>(p: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(p) else { return T::default() };
    serde_json::from_str(&text).unwrap_or_else(|_| {
        // битый файл не затираем молча: он остаётся рядом для разбора
        let _ = std::fs::rename(p, p.with_extension("json.bak"));
        T::default()
    })
}

/// Через временный файл: выключение посреди записи не оставит полупустой JSON.
fn save<T: Serialize>(v: &T, p: &Path) -> io::Result<()> {
    if let Some(dir) = p.parent() { std::fs::create_dir_all(dir)?; }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v).map_err(io::Error::other)?)?;
    std::fs::rename(&tmp, p)
}

impl Settings {
    pub fn path() -> PathBuf { crate::winsys::known_folder_roaming_appdata().join("RustyRAM").join("settings.json") }
    pub fn load() -> Settings { Self::load_from(&Self::path()) }
    pub fn save(&self) -> io::Result<()> { self.save_to(&Self::path()) }
    pub fn load_from(p: &Path) -> Settings { load::<Settings>(p).clamped() }
    pub fn save_to(&self, p: &Path) -> io::Result<()> { save(self, p) }
    pub fn clamped(mut self) -> Settings {
        self.appearance = self.appearance.clamped();
        self.auto = self.auto.clamped();
        if self.areas_ver < AREAS_VER { self.areas = self.areas.migrated(); self.areas_ver = AREAS_VER; }
        self.exclude = normalize_exclude(&self.exclude);
        self.warn_pct = self.warn_pct.clamp(10, 99);
        self.danger_pct = self.danger_pct.clamp(self.warn_pct, 99);
        self
    }

    /// Один набор правил на всё: служба чистит по тем же области, порогу, таймеру и белому списку.
    pub fn service_config(&self) -> ServiceConfig {
        ServiceConfig { areas: self.areas, auto: self.auto, areas_ver: AREAS_VER, exclude: self.exclude.clone() }
    }

    /// Запомнить, сколько освободил режим: среднее с прошлым разом, чтобы один выброс не врал.
    pub fn note_freed(&mut self, mb: u64) {
        let i = match self.areas.preset() { Preset::Quick => 0, Preset::Deep => 1, Preset::Custom => 2 };
        let e = &mut self.est_mb[i];
        *e = if *e == 0 { mb } else { (*e + mb) / 2 };
    }
}

impl ServiceConfig {
    pub fn path() -> PathBuf { crate::winsys::known_folder_program_data().join("RustyRAM").join("service.json") }
    pub fn load() -> ServiceConfig { Self::load_from(&Self::path()) }
    pub fn save(&self) -> io::Result<()> { self.save_to(&Self::path()) }
    pub fn load_from(p: &Path) -> ServiceConfig { 
        let mut c = load::<ServiceConfig>(p);
        c.auto = c.auto.clamped();
        c.exclude = normalize_exclude(&c.exclude);
        if c.areas_ver < AREAS_VER { c.areas = c.areas.migrated(); c.areas_ver = AREAS_VER; }
        c
    }
    pub fn save_to(&self, p: &Path) -> io::Result<()> { save(self, p) }
}

impl Auto {
    fn clamped(mut self) -> Auto {
        self.threshold_pct = self.threshold_pct.clamp(10, 99);
        self.cooldown_min = self.cooldown_min.max(1);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::write;

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        (d, p)
    }

    #[test]
    fn defaults_match_spec() {
        let s = Settings::default();
        assert_eq!(s.auto, Auto { enabled: true, threshold_on: true, threshold_pct: 90, cooldown_min: 5, every_min: 30, pause_on_battery: true });
        assert_eq!(s.areas, Areas::quick());
        assert_eq!((s.warn_pct, s.danger_pct), (80, 90));
        assert_eq!(s.hotkey, "Ctrl+F1");
        assert!(s.notify && s.pause_in_fullscreen && s.autostart);
        assert_eq!(s.svc_update_declined, "");
        assert!(!s.admin_start, "без UAC — только если включили сами");
        assert_eq!(ServiceConfig::default(), ServiceConfig { areas: Areas::quick(), auto: s.auto, areas_ver: AREAS_VER, exclude: vec![] }, "служба по умолчанию — быстрая");
    }

    #[test]
    fn presets_detected() {
        let q = Areas::quick();
        assert_eq!(q, Areas { standby_low: true, registry: true, combine: true, file_cache: true, ..Default::default() });
        assert!(!q.own_ws && !q.all_ws, "быстрая программы из памяти не выгружает");
        assert_eq!(Areas::deep(), Areas { own_ws: true, ..q });
        assert_eq!(q.preset(), Preset::Quick);
        assert_eq!(Areas::deep().preset(), Preset::Deep);
        assert_eq!(Areas { all_ws: true, ..q }.preset(), Preset::Custom);
        assert_eq!(Areas::default().preset(), Preset::Custom);
    }

    #[test]
    fn slow_areas_only_by_hand() {
        assert!(!Areas::quick().has_slow() && !Areas::deep().has_slow());
        let all = Areas { all_ws: true, ..Areas::deep() };
        assert!(all.has_slow());
        assert_eq!(all.for_auto(), Areas::deep());
        assert_eq!(Areas::quick().for_auto(), Areas::quick());
    }

    #[test]
    fn old_presets_migrate() {
        let (_d, p) = tmp();
        // 0.1.0–0.1.3: «быстрая» включала изменённые страницы, «глубокая» — всё
        write(&p, r#"{"areas":{"own_ws":true,"all_ws":true,"modified":true,"standby_low":true}}"#).unwrap();
        assert_eq!(Settings::load_from(&p).areas, Areas::quick());
        write(&p, r#"{"areas":{"own_ws":true,"all_ws":true,"file_cache":true,"modified":true,"standby":true,"standby_low":true,"registry":true,"combine":true}}"#).unwrap();
        assert_eq!(Settings::load_from(&p).areas, Areas::quick(), "старая глубокая — на быструю, как у службы");
        assert_eq!(ServiceConfig::load_from(&p).areas, Areas::quick(), "служба со старым пресетом — на быструю");
        // 0.1.4–0.1.6: «быстрая» выгружала ваши программы
        write(&p, r#"{"areas":{"own_ws":true,"standby_low":true,"registry":true,"combine":true}}"#).unwrap();
        assert_eq!(Settings::load_from(&p).areas, Areas::quick());
        // свой набор остаётся, удалённые области отброшены
        write(&p, r#"{"areas":{"own_ws":true,"standby":true}}"#).unwrap();
        assert_eq!(Settings::load_from(&p).areas, Areas { own_ws: true, ..Default::default() });
    }

    /// Миграция — один раз: тот же набор, выбранный уже в 0.1.7, не сбрасывается при каждом запуске.
    #[test]
    fn migration_runs_once() {
        let (_d, p) = tmp();
        let old = Areas { own_ws: true, standby_low: true, registry: true, combine: true, ..Default::default() };
        let s = Settings { areas: old, ..Settings::default() };
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p).areas, old, "выбран в новой версии — остаётся");
        let c = ServiceConfig { areas: old, ..Default::default() };
        c.save_to(&p).unwrap();
        assert_eq!(ServiceConfig::load_from(&p).areas, old);
    }

    #[test]
    fn exclude_normalized_and_bounded() {
        let v: Vec<String> = [" Chrome.EXE", "chrome.exe", "", "a\\b.exe", "obs64.exe"].iter().map(|s| s.to_string()).collect();
        assert_eq!(normalize_exclude(&v), ["chrome.exe", "obs64.exe"]);
        let many: Vec<String> = (0..500).map(|i| format!("p{i}.exe")).collect();
        assert_eq!(normalize_exclude(&many).len(), 200);
        let s = Settings { exclude: vec!["Game.exe".into()], ..Settings::default() };
        assert_eq!(s.service_config().exclude, ["Game.exe"], "в службу — как есть, нормализует она при чтении");
    }

    #[test]
    fn estimate_averages_per_preset() {
        let mut s = Settings::default();
        s.note_freed(1000);
        s.note_freed(500);
        assert_eq!(s.est_mb, [750, 0, 0]);
        s.areas = Areas::deep();
        s.note_freed(2000);
        assert_eq!(s.est_mb, [750, 2000, 0]);
    }

    #[test]
    fn needs_service() {
        assert!(Areas::quick().only_system(), "безопасная без службы не чистит ничего");
        assert!(!Areas::deep().only_system() && !Areas::default().only_system());
        assert!(!Areas { own_ws: true, ..Default::default() }.needs_service());
        assert!(!Areas::default().needs_service());
        assert!(Areas::quick().needs_service());
        assert!(Areas { combine: true, ..Default::default() }.needs_service());
    }

    #[test]
    fn roundtrip() {
        let (_d, p) = tmp();
        let s = Settings { freed_total_mb: 1234, areas: Areas::deep(), ..Settings::default() };
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let c = ServiceConfig { areas: Areas::deep(), auto: Auto { every_min: 0, ..Auto::default() }, ..Default::default() };
        c.save_to(&p).unwrap();
        assert_eq!(ServiceConfig::load_from(&p), c);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let (_d, p) = tmp();
        write(&p, r#"{"notify":false,"auto":{"threshold_pct":70},"unknown":1}"#).unwrap();
        let s = Settings::load_from(&p);
        assert!(!s.notify);
        assert_eq!(s.auto.threshold_pct, 70);
        assert_eq!(s.auto.cooldown_min, 5);
        assert!(s.auto.threshold_on, "старый файл без поля — порог включён");
        assert_eq!(s.hotkey, "Ctrl+F1");
    }

    #[test]
    fn broken_json_keeps_backup() {
        let (_d, p) = tmp();
        write(&p, "{").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        assert_eq!(std::fs::read_to_string(p.with_extension("json.bak")).unwrap(), "{");
    }

    #[test]
    fn missing_file_is_default() {
        let (_d, p) = tmp();
        assert_eq!(Settings::load_from(&p), Settings::default());
        assert_eq!(ServiceConfig::load_from(&p), ServiceConfig::default());
    }

    #[test]
    fn thresholds_clamped() {
        let (_d, p) = tmp();
        write(&p, r#"{"auto":{"threshold_pct":150,"cooldown_min":0},"warn_pct":95,"danger_pct":60}"#).unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.auto.threshold_pct, 99);
        assert_eq!(s.auto.cooldown_min, 1);
        assert_eq!(s.danger_pct, 95);
        write(&p, r#"{"auto":{"threshold_pct":5}}"#).unwrap();
        assert_eq!(ServiceConfig::load_from(&p).auto.threshold_pct, 10);
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    #[test] fn older_settings_keep_behaviour() {
        let old=r#"{"hotkey":"Ctrl+F7","notify":false,"auto":{"threshold_pct":85}}"#;
        let s:Settings=serde_json::from_str(old).unwrap();
        assert_eq!(s.appearance,Appearance::default());assert_eq!(s.hotkey,"Ctrl+F7");assert!(!s.notify);assert_eq!(s.auto.threshold_pct,85);
    }
    #[test] fn appearance_round_trip_is_ui_only() {
        let s=Settings { appearance: Appearance{brightness:2,motion:false,tray:0,tray_frame:2}, ..Settings::default() };
        let encoded=serde_json::to_string(&s).unwrap();let restored:Settings=serde_json::from_str(&encoded).unwrap();assert_eq!(s,restored);
        assert!(!serde_json::to_string(&ServiceConfig::default()).unwrap().contains("appearance"));
        let c=Appearance{brightness:255,tray:9,tray_frame:9,..Appearance::default()}.clamped();
        assert_eq!((c.brightness,c.tray,c.tray_frame),(2,1,2));
        // настройки дизайна 0.2.0 (стили, эмблемы) читаются без ошибок, лишнее забывается
        let old:Settings=serde_json::from_str(r#"{"appearance":{"simple":true,"signal":false,"palette":1,"icon_family":2,"brightness":1,"motion":true}}"#).unwrap();
        assert_eq!(old.appearance,Appearance{brightness:1,..Appearance::default()});
    }
}
