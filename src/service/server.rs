//! Что служба отвечает на запросы и как она слушает канал.
use crate::auto::Scheduler;
use crate::clean::Report;
use crate::ipc::{self, Request, Response};
use super::Client;
use crate::settings::{Areas, ServiceConfig};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Общее состояние службы: его делят цикл автоочистки и потоки клиентов.
pub struct State {
    pub cfg: ServiceConfig,
    pub cfg_path: PathBuf,
    pub sched: Scheduler,
    pub last_clean_s: Option<u64>,
    pub freed_total_mb: u64,
    /// Windows Server: пауза «идёт игра» не действует
    pub server_sku: bool,
    pub cleaner: fn(Areas, &[String]) -> Report,
    pub log: fn(&str),
}

impl State {
    pub fn new(cfg: ServiceConfig, cfg_path: PathBuf, server_sku: bool, cleaner: fn(Areas, &[String]) -> Report, log: fn(&str)) -> State {
        State { sched: Scheduler::new(cfg.auto), cfg, cfg_path, last_clean_s: None, freed_total_mb: 0, server_sku, cleaner, log }
    }

    /// Очистить и запомнить итог (под замком — только для тестов; служба зовёт `clean_shared`).
    pub fn clean(&mut self, areas: Areas, now_s: u64, why: &str) -> Report {
        // свои процессы службы (SYSTEM) пользователю не интересны
        let r = (self.cleaner)(Areas { own_ws: false, ..areas }, &self.cfg.exclude);
        self.record(&r, now_s, why);
        r
    }

    fn record(&mut self, r: &Report, now_s: u64, why: &str) {
        self.last_clean_s = Some(now_s);
        self.freed_total_mb += r.freed / (1024 * 1024);
        (self.log)(&format!("очистка ({why}): освобождено {} МБ{}", r.freed / (1024 * 1024),
            if r.failed.is_empty() { String::new() } else { format!(", не удалось: {}", r.failed.join(", ")) }));
    }

    /// Ответ на запрос клиента.
    pub fn respond(&mut self, req: Request, who: Client, now_s: u64) -> Response {
        if let Err(why) = super::authorize(&req, who) { return Response::Denied { why }; }
        match req {
            Request::Hello { proto, .. } => Response::Hello { proto: ipc::answer_proto(proto, ipc::PROTO), version: env!("CARGO_PKG_VERSION").into(), is_admin: who.admin },
            Request::Status => Response::Status {
                paused: self.sched.paused(now_s),
                last_clean_s: self.last_clean_s.map(|t| now_s.saturating_sub(t)),
                freed_total_mb: self.freed_total_mb,
            },
            Request::Clean { areas } => {
                let r = self.clean(areas, now_s, "по просьбе администратора");
                Response::Cleaned { freed: r.freed, failed: r.failed.iter().map(|s| s.to_string()).collect() }
            }
            Request::Pause => {
                if !self.server_sku { self.sched.pause_ping(now_s); }
                Response::Ok
            }
            Request::GetConfig => Response::Config { cfg: self.cfg.clone() },
            Request::SetConfig { cfg } => match cfg.save_to(&self.cfg_path) {
                Ok(()) => {
                    self.cfg = ServiceConfig::load_from(&self.cfg_path);
                    self.sched.set_config(self.cfg.auto);
                    Response::Ok
                }
                Err(e) => Response::Error { why: format!("не сохранить настройки: {e}") },
            },
        }
    }
}

/// Очистка без замка на всё время: глубокая идёт секунды, а Hello/Status других сессий ждать не должны.
pub fn clean_shared(state: &Mutex<State>, areas: Areas, now_s: u64, why: &str) -> Report {
    let (cleaner, exclude) = { let st = state.lock().unwrap(); (st.cleaner, st.cfg.exclude.clone()) };
    let r = cleaner(Areas { own_ws: false, ..areas }, &exclude);
    state.lock().unwrap().record(&r, now_s, why);
    r
}

/// Ответ клиенту: очистка — через `clean_shared`, остальное — под замком.
pub fn handle(state: &Mutex<State>, req: Request, who: Client, now_s: u64) -> Response {
    match req {
        Request::Clean { areas } if super::authorize(&req, who).is_ok() => {
            let r = clean_shared(state, areas, now_s, "по просьбе администратора");
            Response::Cleaned { freed: r.freed, failed: r.failed.iter().map(|s| s.to_string()).collect() }
        }
        req => state.lock().unwrap().respond(req, who, now_s),
    }
}

/// Секунды монотонных часов (сон входит).
pub fn now_s() -> u64 {
    // SAFETY: без аргументов
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

/// Слушать канал, пока `stop` не поднят: по потоку на клиента.
pub fn listen(state: Arc<Mutex<State>>, stop: Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        let pipe = match crate::pipeio::create(ipc::PIPE, first) {
            Ok(p) => p,
            Err(e) => {
                (state.lock().unwrap().log)(&format!("канал: {e}"));
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        first = false;
        loop {
            if stop.load(Ordering::Relaxed) { return; }
            match crate::pipeio::accept(pipe.0, Duration::from_secs(1)) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(_) => break,
            }
        }
        let st = state.clone();
        std::thread::spawn(move || serve(pipe, st));
    }
}

/// Простаивающий клиент отключается через столько: программа держит канал только на время запроса,
/// а занять все экземпляры надолго никто не сможет.
const IDLE: Duration = Duration::from_secs(30);

fn serve(pipe: crate::pipeio::Owned, state: Arc<Mutex<State>>) {
    let mut who = None;
    while let Ok(line) = crate::pipeio::read_line(pipe.0, IDLE) {
        // кто клиент — узнаём после первого чтения (так требует ImpersonateNamedPipeClient)
        let who = *who.get_or_insert_with(|| client(pipe.0));
        let resp = match ipc::decode::<Request>(&line) {
            Ok(req) => handle(&state, req, who, now_s()),
            Err(e) => Response::Error { why: e },
        };
        if crate::pipeio::write_all(pipe.0, &ipc::encode(&resp), Duration::from_secs(5)).is_err() { break; }
    }
    // SAFETY: серверный конец канала
    unsafe { windows_sys::Win32::System::Pipes::DisconnectNamedPipe(pipe.0) };
}

/// Клиент канала: в группе ли «Администраторы» и подтвердил ли UAC.
fn client(pipe: windows_sys::Win32::Foundation::HANDLE) -> Client {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
    // SAFETY: токен открываем под олицетворением и сразу возвращаемся к себе
    unsafe {
        if ImpersonateNamedPipeClient(pipe) == 0 { return Client::default(); }
        let mut tok = std::ptr::null_mut();
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut tok) != 0;
        RevertToSelf();
        if !opened { return Client::default(); }
        token_is_admin(crate::pipeio::Owned(tok).0)
    }
}

/// Владелец токена — в группе «Администраторы» (даже если UAC сейчас её не включил) и включена ли она.
/// # Safety
/// `tok` — открытый токен с правом TOKEN_QUERY.
pub unsafe fn token_is_admin(tok: windows_sys::Win32::Foundation::HANDLE) -> Client {
    use windows_sys::Win32::Security::*;
    // SAFETY: буферы с запасом и выравниванием
    unsafe {
        let mut admins = [0u64; 16];
        let mut alen = size_of_val(&admins) as u32;
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, std::ptr::null_mut(), admins.as_mut_ptr().cast(), &mut alen) == 0 { return Client::default(); }
        let mut n = 0u32;
        GetTokenInformation(tok, TokenGroups, std::ptr::null_mut(), 0, &mut n);
        let mut buf = vec![0u64; (n as usize).div_ceil(8)];
        if GetTokenInformation(tok, TokenGroups, buf.as_mut_ptr().cast(), n, &mut n) == 0 { return Client::default(); }
        let g = &*(buf.as_ptr() as *const TOKEN_GROUPS);
        let list = std::slice::from_raw_parts(g.Groups.as_ptr(), g.GroupCount as usize);
        let groups: Vec<(bool, u32)> = list.iter().map(|x| (EqualSid(x.Sid, admins.as_mut_ptr().cast()) != 0, x.Attributes)).collect();
        super::is_admin_groups(&groups)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    const USER: Client = Client { admin: false, elevated: false };
    const ADMIN: Client = Client { admin: true, elevated: false };
    const ELEVATED: Client = Client { admin: true, elevated: true };

    static CALLS: AtomicU32 = AtomicU32::new(0);
    fn fake_clean(_: Areas, _: &[String]) -> Report { CALLS.fetch_add(1, Ordering::SeqCst); Report { freed: 3 * 1024 * 1024, failed: vec![] } }
    fn quiet(_: &str) {}

    fn st(dir: &tempfile::TempDir, server: bool) -> State {
        State::new(ServiceConfig::default(), dir.path().join("service.json"), server, fake_clean, quiet)
    }

    fn slow_clean(_: Areas, _: &[String]) -> Report { std::thread::sleep(Duration::from_millis(600)); Report { freed: 1024 * 1024, failed: vec![] } }

    /// Долгая очистка не держит состояние: Hello/Status других сессий отвечают сразу.
    #[test]
    fn clean_does_not_hold_lock() {
        let d = tempfile::tempdir().unwrap();
        let s = Arc::new(Mutex::new(State::new(ServiceConfig::default(), d.path().join("service.json"), false, slow_clean, quiet)));
        let t = { let s = s.clone(); std::thread::spawn(move || handle(&s, Request::Clean { areas: Areas::deep() }, ADMIN, 0)) };
        std::thread::sleep(Duration::from_millis(100));
        let at = std::time::Instant::now();
        let r = handle(&s, Request::Status, USER, 1);
        assert!(at.elapsed() < Duration::from_millis(200), "Status ждал очистку {:?}", at.elapsed());
        assert!(matches!(r, Response::Status { .. }));
        assert!(matches!(t.join().unwrap(), Response::Cleaned { freed: 1048576, .. }));
        assert_eq!(s.lock().unwrap().freed_total_mb, 1);
        assert!(matches!(handle(&s, Request::Clean { areas: Areas::deep() }, USER, 2), Response::Denied { .. }));
    }

    #[test]
    fn user_clean_denied_without_cleaning() {
        let d = tempfile::tempdir().unwrap();
        let mut s = st(&d, false);
        let before = CALLS.load(Ordering::SeqCst);
        assert!(matches!(s.respond(Request::Clean { areas: Areas::deep() }, USER, 0), Response::Denied { .. }));
        assert_eq!(CALLS.load(Ordering::SeqCst), before);
        assert!(matches!(s.respond(Request::Clean { areas: Areas::deep() }, ADMIN, 0), Response::Cleaned { freed: 3145728, .. }));
        assert_eq!(s.freed_total_mb, 3);
    }

    #[test]
    fn pause_ignored_on_server() {
        let d = tempfile::tempdir().unwrap();
        let mut s = st(&d, true);
        s.respond(Request::Pause, USER, 100);
        assert!(!s.sched.paused(110));
        let mut w = st(&d, false);
        w.respond(Request::Pause, USER, 100);
        assert!(w.sched.paused(110));
    }

    #[test]
    fn set_config_saved_and_applied() {
        let d = tempfile::tempdir().unwrap();
        let mut s = st(&d, false);
        let cfg = ServiceConfig { areas: Areas::deep(), ..Default::default() };
        assert!(matches!(s.respond(Request::SetConfig { cfg: cfg.clone() }, USER, 0), Response::Denied { .. }));
        assert!(matches!(s.respond(Request::SetConfig { cfg: cfg.clone() }, ADMIN, 0), Response::Denied { .. }), "без UAC — нельзя");
        assert_eq!(s.respond(Request::SetConfig { cfg: cfg.clone() }, ELEVATED, 0), Response::Ok);
        assert_eq!(ServiceConfig::load_from(&d.path().join("service.json")), cfg.clone());
        assert_eq!(s.respond(Request::GetConfig, USER, 0), Response::Config { cfg });
    }

    #[test]
    fn status_reports_seconds_since_clean() {
        let d = tempfile::tempdir().unwrap();
        let mut s = st(&d, false);
        s.clean(Areas::quick(), 50, "тест");
        assert_eq!(s.respond(Request::Status, USER, 80), Response::Status { paused: false, last_clean_s: Some(30), freed_total_mb: 3 });
    }
}
