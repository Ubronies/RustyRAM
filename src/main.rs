//! RustyRAM: одна программа в двух ролях — значок в трее у пользователя и служба (`--service`).
#![windows_subsystem = "windows"]

slint::include_modules!();

mod app;
mod install;
mod popup;
mod settings_ui;
mod tray;
mod tray_design;
mod appearance;
#[cfg(test)]
mod test_ui;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode { Tray, Service, InstallService, UninstallService, RestartService, AdminTask(bool), Settings, Uninstall, Install, Update, UninstallSystem }

/// Первый аргумент выбирает роль; неизвестное — обычный запуск в трее.
fn mode(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some("--service") => Mode::Service,
        Some("--install-service") => Mode::InstallService,
        Some("--uninstall-service") => Mode::UninstallService,
        Some("--restart-service") => Mode::RestartService,
        Some("--admin-task") => Mode::AdminTask(args.get(1).map(String::as_str) == Some("on")),
        Some("--settings") => Mode::Settings,
        Some("--uninstall") => Mode::Uninstall,
        Some("--install") => Mode::Install,
        Some("--update") => Mode::Update,
        Some("--uninstall-system") => Mode::UninstallSystem,
        _ => Mode::Tray,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    use rustyram::service::{install, run};
    // служебные режимы — без окон: их запускают и скрипты/GPO; итог — код возврата и журнал службы
    let done = |what: &str, r: Result<(), String>| {
        // без прав папки нет — не создаём её от имени пользователя (он стал бы владельцем)
        let log = |m: &str| if install::trusted(&install::data_dir()) { rustyram::applog::log_to(&install::log_path(), m) };
        match r {
            Ok(()) => { log(&format!("{what}: готово")); std::process::exit(0) }
            Err(e) => { log(&format!("{what}: {e}")); std::process::exit(1) }
        }
    };
    match mode(&args) {
        Mode::Service => done("служба", run::run()),
        Mode::InstallService => done("установка службы", install::install_service()),
        Mode::UninstallService => done("удаление службы", install::uninstall_service()),
        Mode::RestartService => done("перезапуск службы", install::restart_service()),
        Mode::AdminTask(on) => std::process::exit(app::set_admin_task(on).is_err() as i32),
        // --after: нас запустила прошлая копия, которая сейчас выходит, — дождаться её
        Mode::Tray => if !crate::install::take_over() { app::run(false, args.iter().any(|a| a == "--after")) },
        // старая версия после самообновления запускает новую с --settings: та тоже должна переехать в Program Files
        Mode::Settings => if !crate::install::take_over() { app::run(true, false) },
        Mode::Uninstall => crate::install::uninstall(),
        Mode::Install => done("установка программы", crate::install::install_system()),
        Mode::Update => done("обновление программы", crate::install::update_system()),
        Mode::UninstallSystem => done("удаление программы", crate::install::uninstall_system()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(a: &[&str]) -> Mode { mode(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()) }

    #[test]
    fn parses_modes() {
        assert_eq!(m(&[]), Mode::Tray);
        assert_eq!(m(&["--service"]), Mode::Service);
        assert_eq!(m(&["--install-service"]), Mode::InstallService);
        assert_eq!(m(&["--uninstall-service"]), Mode::UninstallService);
        assert_eq!(m(&["--restart-service"]), Mode::RestartService);
        assert_eq!(m(&["--admin-task", "on"]), Mode::AdminTask(true));
        assert_eq!(m(&["--admin-task", "off"]), Mode::AdminTask(false));
        assert_eq!(m(&["--after"]), Mode::Tray);
        assert_eq!(m(&["--settings"]), Mode::Settings);
        assert_eq!(m(&["--uninstall"]), Mode::Uninstall);
        assert_eq!(m(&["--install"]), Mode::Install);
        assert_eq!(m(&["--update"]), Mode::Update);
        assert_eq!(m(&["--uninstall-system"]), Mode::UninstallSystem);
        assert_eq!(m(&["--junk"]), Mode::Tray);
    }
}
