//! Программа в трее → служба: подключиться к каналу, поздороваться, задать вопрос.
//! Всё с тайм-аутом: зависшая служба не должна подвешивать трей. Звать только из фонового потока.
use crate::ipc::{self, Request, Response};
use std::time::Duration;
use windows_sys::Win32::Foundation::HANDLE;

pub const TIMEOUT: Duration = Duration::from_secs(2);
/// Глубокая очистка (modified, standby, все рабочие наборы, объединение страниц) идёт секунды.
pub const CLEAN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub enum SvcErr { NotInstalled, Outdated { service: String }, Newer { service: String }, Timeout, Io(String) }

pub struct Conn { h: HANDLE, admin: bool, version: String, timeout: Duration }

// SAFETY: хэндл канала можно использовать из любого потока, но не из двух сразу (&mut self)
unsafe impl Send for Conn {}

impl Conn {
    pub fn open(timeout: Duration) -> Result<Conn, SvcErr> { Self::open_at(ipc::PIPE, timeout) }
    pub fn open_at(name: &str, timeout: Duration) -> Result<Conn, SvcErr> {
        use windows_sys::Win32::Foundation::*;
        use windows_sys::Win32::Storage::FileSystem::*;
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
        let deadline = std::time::Instant::now() + timeout; // одно ожидание на всё: канал, Hello, ответ
        let n = crate::winsys::wide(name);
        let gone = |e: u32| match e {
            ERROR_FILE_NOT_FOUND => SvcErr::NotInstalled,
            ERROR_SEM_TIMEOUT | ERROR_PIPE_BUSY => SvcErr::Timeout,
            e => SvcErr::Io(std::io::Error::from_raw_os_error(e as i32).to_string()),
        };
        // SAFETY: имя с NUL; хэндл отдаём Conn, он его закроет
        let h = unsafe {
            if WaitNamedPipeW(n.as_ptr(), timeout.as_millis() as u32) == 0 { return Err(gone(GetLastError())); }
            // уровень «опознание»: служба узнает, кто мы, но действовать от нашего имени не сможет
            let h = CreateFileW(n.as_ptr(), crate::pipeio::CLIENT_ACCESS, 0, std::ptr::null(), OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE { return Err(gone(GetLastError())); }
            h
        };
        let mut c = Conn { h, admin: false, version: String::new(), timeout };
        match c.call_until(Request::Hello { proto: ipc::PROTO, version: env!("CARGO_PKG_VERSION").into() }, deadline)? {
            Response::Hello { proto, is_admin, version } if ipc::proto_ok(proto) => { c.admin = is_admin; c.version = version; Ok(c) }
            Response::Hello { proto, version, .. } if proto > ipc::PROTO => Err(SvcErr::Newer { service: version }),
            Response::Hello { version, .. } => Err(SvcErr::Outdated { service: version }),
            r => Err(SvcErr::Io(format!("служба ответила не по протоколу: {r:?}"))),
        }
    }

    pub fn call(&mut self, req: Request) -> Result<Response, SvcErr> { self.call_until(req, std::time::Instant::now() + self.timeout) }

    fn call_until(&mut self, req: Request, deadline: std::time::Instant) -> Result<Response, SvcErr> {
        let io = |e: std::io::Error| if e.kind() == std::io::ErrorKind::TimedOut { SvcErr::Timeout } else { SvcErr::Io(e.to_string()) };
        let left = || deadline.saturating_duration_since(std::time::Instant::now()).max(Duration::from_millis(1));
        crate::pipeio::write_all(self.h, &ipc::encode(&req), left()).map_err(io)?;
        let line = crate::pipeio::read_line(self.h, left()).map_err(io)?;
        ipc::decode(&line).map_err(SvcErr::Io)
    }
    /// Очистка через службу: ждём ответа дольше обычного.
    pub fn clean(&mut self, areas: crate::settings::Areas) -> Result<Response, SvcErr> {
        self.call_until(Request::Clean { areas }, std::time::Instant::now() + CLEAN_TIMEOUT)
    }
    /// Служба считает нас администратором.
    pub fn is_admin(&self) -> bool { self.admin }
    /// Версия службы из Hello.
    pub fn version(&self) -> &str { &self.version }
}

impl Drop for Conn {
    // SAFETY: хэндл наш, закрываем один раз
    fn drop(&mut self) { unsafe { windows_sys::Win32::Foundation::CloseHandle(self.h) }; }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn name() -> String {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        format!(r"\\.\pipe\RustyRAM-test-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    /// Сервер-заглушка: принимает одно соединение, читает Hello, отвечает `reply` (или молчит), держит канал.
    fn stub(name: &str, reply: Option<Response>) -> std::thread::JoinHandle<()> {
        let pipe = crate::pipeio::create(name, false).expect("канал");
        std::thread::spawn(move || {
            let p = pipe;
            crate::pipeio::accept(p.0, Duration::from_secs(5)).unwrap();
            let _ = crate::pipeio::read_line(p.0, Duration::from_secs(5));
            if let Some(r) = reply { crate::pipeio::write_all(p.0, &ipc::encode(&r), Duration::from_secs(5)).unwrap(); }
            std::thread::sleep(Duration::from_secs(4));
        })
    }

    #[test]
    fn not_installed_when_no_pipe() {
        let t = Instant::now();
        assert_eq!(Conn::open_at(&name(), TIMEOUT).err(), Some(SvcErr::NotInstalled));
        assert!(t.elapsed() < TIMEOUT);
    }

    #[test]
    fn client_times_out_fast() {
        let n = name();
        let _s = stub(&n, None);
        let t = Instant::now();
        assert_eq!(Conn::open_at(&n, TIMEOUT).err(), Some(SvcErr::Timeout));
        assert!(t.elapsed() < Duration::from_millis(2500), "{:?}", t.elapsed());
    }

    #[test]
    fn outdated_detected() {
        let n = name();
        let _s = stub(&n, Some(Response::Hello { proto: 0, version: "0.0.1".into(), is_admin: false }));
        assert_eq!(Conn::open_at(&n, TIMEOUT).err(), Some(SvcErr::Outdated { service: "0.0.1".into() }));
    }

    /// Служба обновилась сама и говорит на новом протоколе: обновлять надо программу, а не службу.
    #[test]
    fn newer_service_detected() {
        let n = name();
        let _s = stub(&n, Some(Response::Hello { proto: 99, version: "9.0.0".into(), is_admin: false }));
        assert_eq!(Conn::open_at(&n, TIMEOUT).err(), Some(SvcErr::Newer { service: "9.0.0".into() }));
    }

    /// Глубокая очистка идёт дольше 2 с — ответ всё равно дождёмся.
    #[test]
    fn slow_clean_waits() {
        let n = name();
        let pipe = crate::pipeio::create(&n, false).unwrap();
        let srv = std::thread::spawn(move || {
            let pipe = pipe; // целиком, а не поле-указатель
            crate::pipeio::accept(pipe.0, Duration::from_secs(5)).unwrap();
            let _ = crate::pipeio::read_line(pipe.0, Duration::from_secs(5));
            let hello = Response::Hello { proto: ipc::PROTO, version: "0.1.0".into(), is_admin: true };
            crate::pipeio::write_all(pipe.0, &ipc::encode(&hello), Duration::from_secs(5)).unwrap();
            let _ = crate::pipeio::read_line(pipe.0, Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2500));
            crate::pipeio::write_all(pipe.0, &ipc::encode(&Response::Cleaned { freed: 1, failed: vec![] }), Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        let mut c = Conn::open_at(&n, TIMEOUT).unwrap();
        assert_eq!(c.clean(crate::settings::Areas::deep()), Ok(Response::Cleaned { freed: 1, failed: vec![] }));
        srv.join().unwrap();
    }

    /// Единственный экземпляр занят и освобождается под конец ожидания, а служба молчит:
    /// на всё подключение — не больше 2 с, а не по 2 с на каждый шаг.
    #[test]
    fn open_respects_one_deadline() {
        use std::os::windows::fs::OpenOptionsExt;
        let n = name();
        let busy = crate::pipeio::create(&n, false).unwrap();
        let a = std::fs::OpenOptions::new().access_mode(crate::pipeio::CLIENT_ACCESS).open(&n).unwrap();
        let late = std::thread::spawn(move || {
            let busy = busy;
            std::thread::sleep(Duration::from_millis(1500));
            drop(a);
            // SAFETY: серверный конец канала
            unsafe { windows_sys::Win32::System::Pipes::DisconnectNamedPipe(busy.0) };
            let _ = crate::pipeio::accept(busy.0, Duration::from_secs(4)); // принять и молчать
            std::thread::sleep(Duration::from_secs(3));
        });
        let t = Instant::now();
        assert!(Conn::open_at(&n, TIMEOUT).is_err());
        assert!(t.elapsed() < Duration::from_millis(2500), "{:?}", t.elapsed());
        late.join().unwrap();
    }

    /// С установленной службой: `cargo test -- --ignored live_service`. Обычный пользователь получает отказ,
    /// администратор (и с урезанным UAC-токеном) — очистку.
    #[test]
    #[ignore]
    fn live_service_respects_rights() {
        let mut c = Conn::open(TIMEOUT).expect("служба установлена и запущена");
        let r = c.clean(crate::settings::Areas::quick()).unwrap();
        if c.is_admin() {
            assert!(matches!(r, Response::Cleaned { .. }), "{r:?}");
        } else {
            assert!(matches!(r, Response::Denied { .. }), "{r:?}");
        }
        assert!(matches!(c.call(Request::Status).unwrap(), Response::Status { .. }));
    }

    /// С установленной службой, из админской консоли: глубокая очистка идёт дольше 2 с — ответ дождёмся.
    #[test]
    #[ignore]
    fn live_service_deep_clean() {
        let mut c = Conn::open(TIMEOUT).expect("служба установлена и запущена");
        assert!(c.is_admin(), "запускать под администратором");
        let t = Instant::now();
        let r = c.clean(crate::settings::Areas::deep());
        println!("глубокая очистка службой: {:?}, {r:?}", t.elapsed());
        assert!(matches!(r, Ok(Response::Cleaned { .. })), "{r:?}");
    }

    #[test]
    fn hello_gives_admin_flag() {
        let n = name();
        let _s = stub(&n, Some(Response::Hello { proto: ipc::PROTO, version: "0.1.0".into(), is_admin: true }));
        assert!(Conn::open_at(&n, TIMEOUT).unwrap().is_admin());
    }
}
