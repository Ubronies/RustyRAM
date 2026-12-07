//! Именованный канал с тайм-аутами (overlapped-ввод): общий для службы и клиента.
use std::io;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::ipc::MAX_MSG;
use crate::winsys::wide;

/// Кто может подключиться: SYSTEM и администраторы — всё, вошедшие пользователи — читать и писать данные
/// (0x12008B = FILE_GENERIC_READ | FILE_WRITE_DATA). Не GW: в нём FILE_APPEND_DATA = FILE_CREATE_PIPE_INSTANCE,
/// и любой пользователь открыл бы свой экземпляр канала и отвечал клиентам вместо службы.
const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12008B;;;AU)";
/// Права клиента на канал: ровно то, что даёт PIPE_SDDL пользователям.
pub const CLIENT_ACCESS: u32 = 0x0012_008B;
/// Одновременных клиентов (на RDS — по одному на сессию).
pub const MAX_INSTANCES: u32 = 64;

/// Хэндл, который закрывается сам.
pub struct Owned(pub HANDLE);
// SAFETY: хэндлы ядра можно передавать между потоками
unsafe impl Send for Owned {}
impl Drop for Owned {
    // SAFETY: хэндл наш, закрываем один раз
    fn drop(&mut self) { if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE { unsafe { CloseHandle(self.0) }; } }
}

/// Новый экземпляр канала. `first` — канал должен создаваться впервые (чужой процесс не успел его занять).
pub fn create(name: &str, first: bool) -> io::Result<Owned> {
    // SAFETY: строки с NUL; дескриптор безопасности освобождаем LocalFree
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(PIPE_SDDL).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
        let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let h = CreateNamedPipeW(wide(name).as_ptr(), open, mode, MAX_INSTANCES, MAX_MSG as u32, MAX_MSG as u32, 0, &sa);
        let err = io::Error::last_os_error();
        LocalFree(sd);
        if h == INVALID_HANDLE_VALUE { Err(err) } else { Ok(Owned(h)) }
    }
}

/// Одна overlapped-операция с тайм-аутом; по тайм-ауту операция отменяется.
fn overlapped(h: HANDLE, timeout: Duration, start: impl FnOnce(*mut OVERLAPPED) -> BOOL) -> io::Result<u32> {
    // SAFETY: OVERLAPPED и событие живут до завершения операции (ждём GetOverlappedResult с bWait=TRUE после отмены)
    unsafe {
        let ev = Owned(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()));
        if ev.0.is_null() { return Err(io::Error::last_os_error()); }
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = ev.0;
        let mut n = 0u32;
        if start(&mut ov) == 0 {
            match GetLastError() {
                ERROR_IO_PENDING => {}
                ERROR_PIPE_CONNECTED => return Ok(0),
                e => return Err(io::Error::from_raw_os_error(e as i32)),
            }
            if WaitForSingleObject(ev.0, timeout.as_millis().min(u32::MAX as u128 - 1) as u32) == WAIT_TIMEOUT {
                CancelIoEx(h, &ov);
                GetOverlappedResult(h, &ov, &mut n, 1);
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        if GetOverlappedResult(h, &ov, &mut n, 1) == 0 { return Err(io::Error::last_os_error()); }
        Ok(n)
    }
}

/// Дождаться клиента на экземпляре канала.
// HANDLE — дескриптор ядра, а не указатель на данные: разыменования нет
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn accept(h: HANDLE, timeout: Duration) -> io::Result<()> {
    // SAFETY: h — серверный конец канала
    overlapped(h, timeout, |ov| unsafe { ConnectNamedPipe(h, ov) }).map(drop)
}

// HANDLE — дескриптор ядра, а не указатель на данные: разыменования нет
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn write_all(h: HANDLE, mut buf: &[u8], timeout: Duration) -> io::Result<()> {
    while !buf.is_empty() {
        // SAFETY: буфер живёт до конца операции
        let n = overlapped(h, timeout, |ov| unsafe { WriteFile(h, buf.as_ptr(), buf.len() as u32, std::ptr::null_mut(), ov) })?;
        if n == 0 { return Err(io::ErrorKind::WriteZero.into()); }
        buf = &buf[n as usize..];
    }
    Ok(())
}

/// Читать до `\n` (не больше MAX_MSG).
// HANDLE — дескриптор ядра, а не указатель на данные: разыменования нет
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn read_line(h: HANDLE, timeout: Duration) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // SAFETY: буфер живёт до конца операции
        let n = overlapped(h, timeout, |ov| unsafe { ReadFile(h, chunk.as_mut_ptr(), chunk.len() as u32, std::ptr::null_mut(), ov) })?;
        if n == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
        out.extend_from_slice(&chunk[..n as usize]);
        if out.ends_with(b"\n") { return Ok(out); }
        if out.len() > MAX_MSG { return Err(io::Error::other("слишком длинное сообщение")); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Права «Прошедших проверку» на канал (generic развёрнуты для файлов).
    fn users_mask() -> u32 {
        use windows_sys::Win32::Security::*;
        use windows_sys::Win32::Storage::FileSystem::*;
        // SAFETY: SDDL-константа; ACE читаем внутри дескриптора, потом LocalFree
        unsafe {
            let mut sd = std::ptr::null_mut();
            assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(PIPE_SDDL).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
            let (mut present, mut dacl, mut def) = (0, std::ptr::null_mut(), 0);
            GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut def);
            let mut mask = 0;
            for i in 0..(*dacl).AceCount as u32 {
                let mut ace = std::ptr::null_mut();
                GetAce(dacl, i, &mut ace);
                let ace = ace as *const ACCESS_ALLOWED_ACE;
                if IsWellKnownSid(std::ptr::addr_of!((*ace).SidStart).cast_mut().cast(), WinAuthenticatedUserSid) != 0 { mask |= (*ace).Mask; }
            }
            let map = GENERIC_MAPPING { GenericRead: FILE_GENERIC_READ, GenericWrite: FILE_GENERIC_WRITE, GenericExecute: FILE_GENERIC_EXECUTE, GenericAll: FILE_ALL_ACCESS };
            MapGenericMask(&mut mask, &map);
            LocalFree(sd);
            mask
        }
    }

    /// Обычный пользователь не может открыть свой экземпляр канала службы и выдать себя за неё
    /// (FILE_CREATE_PIPE_INSTANCE = FILE_APPEND_DATA). Проверяем дескриптор: создатель канала
    /// в тесте сам владелец, и Windows пускает его в обход DACL — живой тест тут ничего не докажет.
    #[test]
    fn users_cannot_add_instances() {
        use windows_sys::Win32::Storage::FileSystem::{FILE_APPEND_DATA, FILE_READ_DATA, FILE_WRITE_DATA};
        let m = users_mask();
        assert_eq!(m & FILE_APPEND_DATA, 0, "{m:#x}");
        assert_eq!(m & (FILE_READ_DATA | FILE_WRITE_DATA), FILE_READ_DATA | FILE_WRITE_DATA, "{m:#x}");
        assert_eq!(CLIENT_ACCESS & !m, 0, "клиент просит больше, чем дают");
    }
}
