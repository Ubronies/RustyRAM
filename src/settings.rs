//! Настройки: пользовательские (`%APPDATA%\RustyRAM\settings.json`) и службы
//! (`%ProgramData%\RustyRAM\service.json`). Битый файл уходит в `.bak`, вместо него — умолчания.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;
use std::path::{Path, PathBuf};

/// Что чистить. Без службы `all_ws` работает как `own_ws` (чужие процессы недоступны).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Areas {
    pub own_ws: bool,
    pub all_ws: bool,
    pub file_cache: bool,
    pub modified: bool,
    pub standby: bool,
    pub standby_low: bool,
    pub registry: bool,
    pub combine: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preset { Quick, Deep, Custom }

impl Areas {
    /// Быстрая: рабочие наборы, низкоприоритетный standby, modified — почти не сказывается на скорости.
    pub fn quick() -> Areas { Areas { own_ws: true, all_ws: true, modified: true, standby_low: true, ..Default::default() } }
    pub fn deep() -> Areas {
        Areas { own_ws: true, all_ws: true, file_cache: true, modified: true, standby: true, standby_low: true, registry: true, combine: true }
    }
    pub fn preset(&self) -> Preset {
        if *self == Areas::quick() { Preset::Quick } else if *self == Areas::deep() { Preset::Deep } else { Preset::Custom }
    }
    /// Отмечено хоть что-то, кроме своих процессов.
    pub fn needs_service(&self) -> bool { *self != Areas { own_ws: self.own_ws, ..Default::default() } }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Auto {
    pub enabled: bool,
    pub threshold_pct: u8,
    /// по порогу — не чаще раза в столько минут
    pub cooldown_min: u32,
    /// по таймеру; 0 — выключено
    pub every_min: u32,
}

impl Default for Auto {
    fn default() -> Self { Auto { enabled: true, threshold_pct: 90, cooldown_min: 5, every_min: 30 } }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub areas: Areas,
    pub auto: Auto,
    pub warn_pct: u8,
    pub danger_pct: u8,
    pub hotkey: String,
    pub notify: bool,
    pub autostart: bool,
    pub pause_in_fullscreen: bool,
    pub freed_total_mb: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            areas: Areas::quick(), auto: Auto::default(), warn_pct: 80, danger_pct: 90, hotkey: "Ctrl+F1".into(),
            notify: true, autostart: true, pause_in_fullscreen: true, freed_total_mb: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ServiceConfig {
    pub areas: Areas,
    pub auto: Auto,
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
    fn clamped(mut self) -> Settings {
        self.auto = self.auto.clamped();
        self.warn_pct = self.warn_pct.clamp(10, 99);
        self.danger_pct = self.danger_pct.clamp(self.warn_pct, 99);
        self
    }
}

impl ServiceConfig {
    pub fn path() -> PathBuf { crate::winsys::known_folder_program_data().join("RustyRAM").join("service.json") }
    pub fn load() -> ServiceConfig { Self::load_from(&Self::path()) }
    pub fn save(&self) -> io::Result<()> { self.save_to(&Self::path()) }
    pub fn load_from(p: &Path) -> ServiceConfig { let mut c = load::<ServiceConfig>(p); c.auto = c.auto.clamped(); c }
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
        assert_eq!(s.auto, Auto { enabled: true, threshold_pct: 90, cooldown_min: 5, every_min: 30 });
        assert_eq!(s.areas, Areas::quick());
        assert_eq!((s.warn_pct, s.danger_pct), (80, 90));
        assert_eq!(s.hotkey, "Ctrl+F1");
        assert!(s.notify && s.pause_in_fullscreen && s.autostart);
        assert_eq!(ServiceConfig::default().auto, s.auto);
    }

    #[test]
    fn presets_detected() {
        let q = Areas::quick();
        assert!(q.own_ws && q.all_ws && q.standby_low && q.modified);
        assert!(!q.standby && !q.file_cache && !q.registry && !q.combine);
        assert_eq!(q.preset(), Preset::Quick);
        assert_eq!(Areas::deep().preset(), Preset::Deep);
        assert_eq!(Areas { registry: true, ..q }.preset(), Preset::Custom);
        assert_eq!(Areas::default().preset(), Preset::Custom);
    }

    #[test]
    fn needs_service() {
        assert!(!Areas { own_ws: true, ..Default::default() }.needs_service());
        assert!(!Areas::default().needs_service());
        assert!(Areas::quick().needs_service());
        assert!(Areas { combine: true, ..Default::default() }.needs_service());
    }

    #[test]
    fn roundtrip() {
        let (_d, p) = tmp();
        let mut s = Settings::default();
        s.freed_total_mb = 1234;
        s.areas = Areas::deep();
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let c = ServiceConfig { areas: Areas::deep(), auto: Auto { every_min: 0, ..Auto::default() } };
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
