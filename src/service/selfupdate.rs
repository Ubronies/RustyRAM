//! Служба обновляет сама себя: в Program Files пользователи писать не могут, значит, и обновить её некому.
use crate::update;

/// Проверить релиз; если новее — скачать, сверить SHA-256 с GitHub, подменить exe и перезапуститься.
pub fn check_and_apply(log: fn(&str)) {
    if let Err(e) = try_update() { log(&format!("обновление: {e}")); }
    fn try_update() -> Result<(), String> {
        let Some(rel) = update::latest()? else { return Ok(()) };
        if !update::is_newer(&rel.version, env!("CARGO_PKG_VERSION")) { return Ok(()); }
        let url = rel.exe_url.ok_or("в релизе нет exe")?;
        let digest = rel.digest.ok_or("у exe в релизе нет дайджеста — не обновляюсь")?;
        let bytes = update::https_get(&url, |_, _| {})?;
        update::verify(&bytes, &digest)?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        update::swap_in(&exe, &bytes)?;
        // перезапуск — отдельным процессом: служба не может дождаться собственной остановки
        std::process::Command::new(&exe).arg("--restart-service").spawn().map_err(|e| e.to_string())?;
        Err(format!("обновлено до {}, перезапуск", rel.version))
    }
}
