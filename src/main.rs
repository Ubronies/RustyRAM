//! RustyRAM: одна программа в двух ролях — значок в трее у пользователя и служба (`--service`).
#![windows_subsystem = "windows"]

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode { Tray, Service, InstallService, UninstallService, RestartService, Settings, Uninstall }

/// Первый аргумент выбирает роль; неизвестное — обычный запуск в трее.
fn mode(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some("--service") => Mode::Service,
        Some("--install-service") => Mode::InstallService,
        Some("--uninstall-service") => Mode::UninstallService,
        Some("--restart-service") => Mode::RestartService,
        Some("--settings") => Mode::Settings,
        Some("--uninstall") => Mode::Uninstall,
        _ => Mode::Tray,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match mode(&args) {
        Mode::Tray => {}
        m => todo!("{m:?}"),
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
        assert_eq!(m(&["--settings"]), Mode::Settings);
        assert_eq!(m(&["--uninstall"]), Mode::Uninstall);
        assert_eq!(m(&["--junk"]), Mode::Tray);
    }
}
