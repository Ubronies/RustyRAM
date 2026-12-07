//! Служба для SCM: регистрация, цикл автоочистки, канал, самообновление раз в сутки.
use super::server::{State, clean_shared, listen, now_s};
use crate::settings::ServiceConfig;
use crate::winsys::wide;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::System::Services::*;

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

const TICK: Duration = Duration::from_secs(15);
const UPDATE_EVERY_S: u64 = 24 * 60 * 60;
/// первая проверка обновлений — не сразу после загрузки системы
const UPDATE_FIRST_S: u64 = 5 * 60;

fn log(msg: &str) { crate::applog::log_to(&super::install::log_path(), msg) }

fn set_state(state: u32) {
    // SAFETY: хэндл от RegisterServiceCtrlHandlerExW
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        st.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
        st.dwCurrentState = state;
        st.dwControlsAccepted = if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 };
        st.dwWaitHint = 5000;
        SetServiceStatus(STATUS.load(Ordering::Relaxed), &st);
    }
}

unsafe extern "system" fn handler(ctrl: u32, _: u32, _: *mut core::ffi::c_void, _: *mut core::ffi::c_void) -> u32 {
    if ctrl == SERVICE_CONTROL_STOP || ctrl == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::Relaxed);
        set_state(SERVICE_STOP_PENDING);
    }
    0
}

unsafe extern "system" fn service_main(_: u32, _: *mut windows_sys::core::PWSTR) {
    let name = wide(super::install::NAME);
    // SAFETY: имя с NUL, обработчик живёт всю программу
    let h = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(handler), std::ptr::null_mut()) };
    STATUS.store(h, Ordering::Relaxed);
    set_state(SERVICE_RUNNING);
    work();
    set_state(SERVICE_STOPPED);
}

/// `--service`: отдать управление SCM. Запуск не из SCM — сразу ошибка.
pub fn run() -> Result<(), String> {
    let mut name = wide(super::install::NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: std::ptr::null_mut(), lpServiceProc: None },
    ];
    // SAFETY: таблица с нулевым концом, живёт до возврата
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 { return Err(std::io::Error::last_os_error().to_string()); }
    Ok(())
}

fn is_server_sku() -> bool {
    use windows_sys::Win32::UI::Shell::{IsOS, OS_ANYSERVER};
    // SAFETY: без указателей
    unsafe { IsOS(OS_ANYSERVER) != 0 }
}

fn work() {
    // чужая папка настроек = запись SYSTEM по чужим ссылкам; не вышло починить — молча не работаем
    if super::install::secure_data_dir().is_err() { return; }
    let path = ServiceConfig::path();
    let state = Arc::new(Mutex::new(State::new(ServiceConfig::load_from(&path), path, is_server_sku(), crate::clean::system, log)));
    log(&format!("служба {} запущена", env!("CARGO_PKG_VERSION")));
    let stop = Arc::new(AtomicBool::new(false));
    let listener = { let (s, f) = (state.clone(), stop.clone()); std::thread::spawn(move || listen(s, f)) };
    let mut next_update = now_s() + UPDATE_FIRST_S;
    while !STOP.load(Ordering::Relaxed) {
        let now = now_s();
        let load = crate::mem::status().load_pct;
        let due = { let mut st = state.lock().unwrap(); st.sched.due(now, load).map(|why| (why, st.cfg.areas.for_auto())) };
        if let Some((why, areas)) = due {
            clean_shared(&state, areas, now, match why { crate::auto::Why::Threshold => "порог", crate::auto::Why::Timer => "таймер" });
        }
        if now >= next_update {
            next_update = now + UPDATE_EVERY_S;
            super::selfupdate::check_and_apply(log);
        }
        for _ in 0..TICK.as_secs() { if STOP.load(Ordering::Relaxed) { break; } std::thread::sleep(Duration::from_secs(1)); }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = listener.join();
    log("служба остановлена");
}
