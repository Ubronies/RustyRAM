//! Значок в трее, меню, уведомления, горячая клавиша и один экземпляр на сессию. Win32 напрямую
//! (схема из RustShooter): окно-невидимка ловит клики по значку и просьбу второго экземпляра открыть настройки.
use crate::MenuRow;
use rustyram::winsys::wide;
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd { /** левый щелчок по значку */ Toggle, /** правый */ Menu, Clean, Settings, CheckUpdates, Install, Quit, Hotkey, /** порог автоочистки из меню; 0 — выкл */ Threshold(u32), /** щелчок по уведомлению */ Toast }

const CLASS: &str = "RustyRAM.tray";
const WM_TRAY: u32 = WM_APP + 1;
/// Второй экземпляр просит первый открыть настройки.
const WM_SHOW: u32 = WM_APP + 2;
/// Просьба выйти от `--uninstall`.
const WM_EXIT: u32 = WM_APP + 3;
const HOTKEY_ID: i32 = 1;

type Handler = Box<dyn Fn(TrayCmd)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    static WND: Cell<HWND> = const { Cell::new(null_mut()) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
    static CAN_INSTALL: Cell<bool> = const { Cell::new(false) };
    /// порог автоочистки для подменю (0 — выкл)
    static THRESHOLD: Cell<u32> = const { Cell::new(0) };
    /// работающая горячая клавиша и найденная новая версия — для меню
    static HOTKEY_NAME: RefCell<String> = const { RefCell::new(String::new()) };
    static NEW_VERSION: RefCell<String> = const { RefCell::new(String::new()) };
    /// автоочистка словами («при 90 %», «каждые 30 мин», «выкл») — справа в меню
    static AUTO: RefCell<String> = const { RefCell::new(String::new()) };
    /// какую страницу откроет щелчок по последнему уведомлению
    static TOAST_PAGE: Cell<crate::Page> = const { Cell::new(crate::Page::Main) };
    static ICON: Cell<HICON> = const { Cell::new(null_mut()) };
    static TIP: RefCell<String> = const { RefCell::new(String::new()) };
    static MUTEX: Cell<windows_sys::Win32::Foundation::HANDLE> = const { Cell::new(null_mut()) };
}

fn put(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n).chain(std::iter::repeat(0))) { *d = c; }
}

fn data(h: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW — простая C-структура, нули в ней допустимы
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    (d.cbSize, d.hWnd, d.uID) = (size_of::<NOTIFYICONDATAW>() as u32, h, 1);
    d
}

/// false — программа в этой сессии уже запущена: ей отправлена просьба открыть настройки, этому экземпляру выйти.
pub fn single() -> bool {
    // SAFETY: имя — строка с NUL; мьютекс держим до конца процесса
    unsafe {
        let m = CreateMutexW(null(), 0, wide(r"Local\RustyRAM.single").as_ptr());
        if m.is_null() || GetLastError() != ERROR_ALREADY_EXISTS { MUTEX.with(|c| c.set(m)); return true; }
        CloseHandle(m);
        let h = FindWindowW(wide(CLASS).as_ptr(), null());
        if !h.is_null() {
            AllowSetForegroundWindow(ASFW_ANY);
            PostMessageW(h, WM_SHOW, 0, 0);
        }
        false
    }
}

/// Программа в этой сессии уже запущена (кем угодно из нас).
pub fn running() -> bool {
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE as SYNCHRONIZE};
    // SAFETY: имя с NUL; хэндл закрываем сразу
    unsafe {
        let m = OpenMutexW(SYNCHRONIZE, 0, wide(r"Local\RustyRAM.single").as_ptr());
        if m.is_null() { return false; }
        CloseHandle(m);
        true
    }
}

/// Подождать (до 10 с), пока прошлая копия выйдет и отпустит значок и горячую клавишу.
pub fn wait_previous() {
    for _ in 0..100 {
        if !running() { return; }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Отпустить «я уже запущена» перед стартом новой копии (после обновления или установки).
pub fn release() {
    let m = MUTEX.with(|c| c.replace(null_mut()));
    // SAFETY: свой хэндл, закрываем один раз
    if !m.is_null() { unsafe { CloseHandle(m) }; }
}

/// Попросить запущенную копию выйти (для `--uninstall`).
pub fn ask_running_to_quit() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
    // ждём сам процесс, а не окно: exe отпускается только с выходом процесса, а его перезапишут
    // SAFETY: имя класса — строка с NUL; хэндл процесса закрываем в конце
    unsafe {
        let h = FindWindowW(wide(CLASS).as_ptr(), null());
        if h.is_null() { return; }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        let p = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
        PostMessageW(h, WM_EXIT, 0, 0);
        if p.is_null() { std::thread::sleep(Duration::from_secs(3)); return; }
        // за 3 с не закрылась — зависла: завершаем сами
        if WaitForSingleObject(p, 3000) != 0 { TerminateProcess(p, 0); WaitForSingleObject(p, 2000); }
        CloseHandle(p);
    }
}

/// Показывать ли в меню «Установить в «Пуск»».
pub fn set_can_install(on: bool) { CAN_INSTALL.with(|c| c.set(on)); }
/// `text` — автоочистка словами: порог может быть выключен, а таймер работать.
pub fn set_auto(threshold: u32, text: String) { THRESHOLD.with(|c| c.set(threshold)); AUTO.with(|c| *c.borrow_mut() = text); }
pub fn set_hotkey_name(s: String) { HOTKEY_NAME.with(|c| *c.borrow_mut() = s); }
pub fn set_new_version(v: String) { NEW_VERSION.with(|c| *c.borrow_mut() = v); }
pub fn toast_page() -> crate::Page { TOAST_PAGE.with(Cell::get) }

/// Пункты списка порогов: id = 100 + значение (0 — выкл).
const THRESHOLD_ID: usize = 100;
/// «Автоочистка при» — открыть список порогов и вернуться из него.
pub const LIMITS_ID: usize = 6;
pub const BACK_ID: usize = 7;

/// Окно-невидимка и значок; вызывать в потоке UI. Команды приходят в `on_cmd` после текущего сообщения.
pub fn install(on_cmd: impl Fn(TrayCmd) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(on_cmd)));
    let (class, tb) = (wide(CLASS), wide("TaskbarCreated"));
    // SAFETY: строки живут до конца вызовов, класс регистрируется один раз за запуск
    unsafe {
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        WND.with(|w| w.set(h));
        let taskbar = RegisterWindowMessageW(tb.as_ptr());
        TASKBAR.with(|t| t.set(taskbar));
        // запущены с правами администратора — Windows (UIPI) не пропустит к нам сообщения обычных процессов:
        // «покажись» от второго запуска, «выйди» от удаления и Проводник, пересоздавший панель задач
        for m in [WM_SHOW, WM_EXIT, taskbar] { ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, null_mut()); }
        apply(h, NIM_ADD);
    }
}

/// Светлая панель задач → тёмные цифры.
pub fn light_taskbar() -> bool {
    let (key, val) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("SystemUsesLightTheme"));
    let (mut v, mut n) = (0u32, 4u32);
    // SAFETY: буфер на 4 байта под DWORD
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n) };
    r == 0 && v == 1
}

/// Размер значка трея в пикселях для текущего DPI.
pub fn icon_size() -> i32 {
    // SAFETY: без указателей
    unsafe { windows_sys::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CXSMICON, windows_sys::Win32::UI::HiDpi::GetDpiForSystem()) }
}

/// Новый значок и подсказка. Старый значок уничтожается.
pub fn set_status(icon: HICON, tip: &str) {
    let old = ICON.with(|i| i.replace(icon));
    TIP.with(|t| *t.borrow_mut() = tip.to_string());
    let h = WND.with(Cell::get);
    // SAFETY: окно-невидимка наше, значок уже добавлен; старый значок больше нигде не используется
    unsafe {
        if !h.is_null() { apply(h, NIM_MODIFY); }
        if !old.is_null() { DestroyIcon(old); }
    }
}

unsafe fn apply(h: HWND, op: u32) {
    let mut d = data(h);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = ICON.with(Cell::get);
    TIP.with(|t| { let t = t.borrow(); put(&mut d.szTip, if t.is_empty() { "RustyRAM" } else { &t }) });
    // SAFETY: d заполнена для нашего окна
    unsafe {
        Shell_NotifyIconW(op, &d);
        if op == NIM_ADD {
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
    }
}

/// Где значок на экране (рядом открывается окно).
pub fn icon_rect() -> Option<RECT> {
    let h = WND.with(Cell::get);
    // SAFETY: идентификатор нашего значка
    unsafe {
        let id = NOTIFYICONIDENTIFIER { cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: h, uID: 1, guidItem: std::mem::zeroed() };
        let mut r: RECT = std::mem::zeroed();
        (Shell_NotifyIconGetRect(&id, &mut r) == 0).then_some(r)
    }
}

/// Уведомление у значка; без значка — молча ничего. Щелчок по нему открывает главную.
pub fn toast(title: &str, text: &str) { toast_to(title, text, crate::Page::Main) }

/// То же, но щелчок открывает `page`.
pub fn toast_to(title: &str, text: &str, page: crate::Page) {
    TOAST_PAGE.with(|c| c.set(page));
    let h = WND.with(Cell::get);
    if h.is_null() { return; }
    let mut d = data(h);
    (d.uFlags, d.dwInfoFlags) = (NIF_INFO, NIIF_INFO | NIIF_RESPECT_QUIET_TIME);
    put(&mut d.szInfoTitle, title);
    put(&mut d.szInfo, text);
    // SAFETY: d заполнена для нашего окна и значка
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// Горячая клавиша очистки; false — занята другой программой.
pub fn set_hotkey(mods: u32, vk: u32) -> bool {
    let h = WND.with(Cell::get);
    // SAFETY: окно наше
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
        UnregisterHotKey(h, HOTKEY_ID);
        vk == 0 || RegisterHotKey(h, HOTKEY_ID, mods | 0x4000 /* MOD_NOREPEAT */, vk) != 0
    }
}

/// Убрать значок и завершиться сразу (настройки уже на диске — пишутся при каждом изменении).
pub fn exit_now() -> ! {
    let h = WND.with(Cell::get);
    // SAFETY: тот же значок, что добавлен в install
    if !h.is_null() { unsafe { Shell_NotifyIconW(NIM_DELETE, &data(h)) }; }
    std::process::exit(0)
}

/// Команду выполняем после текущего сообщения: изнутри оконной процедуры Slint не трогаем.
fn send(cmd: TrayCmd) {
    slint::Timer::single_shot(Duration::ZERO, move || HANDLER.with(|h| if let Some(f) = h.borrow().as_ref() { f(cmd) }));
}

const MENU: &[(usize, &str, Option<TrayCmd>)] = &[
    (1, "Очистить память", Some(TrayCmd::Clean)),
    (2, "Открыть RustyRAM", Some(TrayCmd::Settings)),
    (0, "", None),
    (3, "Проверить обновления", Some(TrayCmd::CheckUpdates)),
    (4, "Установить RustyRAM", Some(TrayCmd::Install)),
    (5, "Выход", Some(TrayCmd::Quit)),
];

/// Пункты меню; `limits` — список порогов автоочистки (как у Mem Reduct: прямо из трея).
pub fn rows(limits: bool) -> Vec<MenuRow> {
    let value = |v: u32| crate::window::label(v, "%");
    let cur = THRESHOLD.with(Cell::get);
    let auto = AUTO.with(|c| c.borrow().clone());
    let off = auto == value(0);
    if limits {
        let back = MenuRow { id: BACK_ID as i32, title: "Автоочистка при".into(), back: true, ..Default::default() };
        return std::iter::once(back).chain(crate::window::choices(crate::window::THRESHOLDS, cur).into_iter()
            .map(|v| MenuRow { id: (THRESHOLD_ID + v as usize) as i32, title: value(v).into(), on: v == cur && (v > 0 || off), ..Default::default() })).collect();
    }
    let mut out = vec![];
    for &(id, title, cmd) in MENU {
        if cmd == Some(TrayCmd::Install) && !CAN_INSTALL.with(Cell::get) { continue; }
        let new = NEW_VERSION.with(|c| c.borrow().clone());
        let title = if cmd == Some(TrayCmd::CheckUpdates) && !new.is_empty() { format!("Вышла версия {new}") } else { title.into() };
        let value = if cmd == Some(TrayCmd::Clean) { HOTKEY_NAME.with(|c| c.borrow().clone()) } else { String::new() };
        out.push(MenuRow { id: id as i32, title: title.into(), value: value.into(), ..Default::default() });
        if id == 2 { out.push(MenuRow { id: LIMITS_ID as i32, title: "Автоочистка".into(), value: auto.as_str().into(), more: true, ..Default::default() }); }
    }
    out
}

pub(crate) fn dispatch_menu(id:usize) {
    if (THRESHOLD_ID..THRESHOLD_ID+100).contains(&id){send(TrayCmd::Threshold((id-THRESHOLD_ID)as u32));}
    else if let Some(cmd)=MENU.iter().find(|e|e.0==id&&id!=0).and_then(|e|e.2){send(cmd);}
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SHOW => send(TrayCmd::Settings),
        WM_EXIT => send(TrayCmd::Quit),
        WM_HOTKEY if w as i32 == HOTKEY_ID => send(TrayCmd::Hotkey),
        // NOTIFYICON_VERSION_4: событие — в младшем слове lParam
        WM_TRAY => match (l as u32) & 0xffff {
            // NIN_SELECT (WM_USER) и NIN_KEYSELECT (WM_USER + 1)
            0x400 | 0x401 => send(TrayCmd::Toggle),
            WM_CONTEXTMENU => send(TrayCmd::Menu),
            // NIN_BALLOONUSERCLICK
            0x405 => send(TrayCmd::Toast),
            _ => {}
        },
        // Проводник перезапустился — значок пропал, ставим заново
        m if m != 0 && m == TASKBAR.with(Cell::get) => unsafe { apply(h, NIM_ADD) },
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}
