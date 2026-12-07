//! Журнал: строка с временем в файл; больше 1 МБ — старый уходит в `.old`.
use std::io::Write;
use std::path::Path;

pub const MAX: u64 = 1024 * 1024;

pub fn log_to(path: &Path, msg: &str) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX) { let _ = std::fs::rename(path, path.with_extension("log.old")); }
    // SAFETY: выходная структура
    let t = unsafe { let mut t = std::mem::zeroed(); GetLocalTime(&mut t); t };
    let line = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} {msg}\r\n", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) { let _ = f.write_all(line.as_bytes()); }
}

/// Журнал программы в трее: `%APPDATA%\RustyRAM\app.log`.
pub fn log(msg: &str) { log_to(&crate::winsys::known_folder_roaming_appdata().join("RustyRAM").join("app.log"), msg) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_rotates() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("app.log");
        log_to(&p, "первая");
        assert!(std::fs::read_to_string(&p).unwrap().contains("первая"));
        std::fs::write(&p, vec![b'x'; MAX as usize + 1]).unwrap();
        log_to(&p, "после");
        assert!(p.with_extension("log.old").exists());
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(now.contains("после") && now.len() < 200);
    }
}
