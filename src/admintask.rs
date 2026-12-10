//! «Запускать с правами администратора без запроса UAC»: задача планировщика с наивысшими правами.
//! Создаёт и удаляет её администратор (через UAC один раз), а запускать её может сам пользователь —
//! так делают многие программы. Обычный запуск RustyRAM просто просит планировщик запустить её.
//! Задача запускает только копию из Program Files: exe в папке пользователя подменила бы любая
//! его программа и получила бы права администратора без UAC.
use std::os::windows::process::CommandExt;
use std::process::Command;

pub const NAME: &str = "RustyRAM Admin";
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW: без мелькающей консоли

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

/// Задача: запустить `exe --after` от имени `user` с наивысшими правами, без ограничений по времени и питанию.
pub fn xml(exe: &str, user: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>RustyRAM с правами администратора без запроса UAC</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
    <AllowStartOnDemand>true</AllowStartOnDemand>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>--after</Arguments></Exec></Actions>
</Task>
"#, esc(user), esc(exe))
}

fn schtasks(args: &[&str]) -> Result<(), String> {
    let out = Command::new("schtasks").args(args).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// Создать (или заменить) задачу для установленной программы и текущего пользователя. Нужны права администратора.
pub fn create() -> Result<(), String> {
    use crate::service::install::{data_dir, secure_data_dir, service_exe};
    let exe = service_exe();
    if !exe.exists() { return Err("сначала установите RustyRAM".into()); }
    let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").map_err(|e| e.to_string())?);
    // не во временную папку пользователя: оттуда XML успела бы подменить его программа до schtasks
    secure_data_dir()?;
    let path = data_dir().join("admin-task.xml");
    // schtasks ждёт XML в UTF-16 с BOM
    let bytes: Vec<u8> = [0xFF, 0xFE].into_iter().chain(xml(&exe.to_string_lossy(), &user).encode_utf16().flat_map(u16::to_le_bytes)).collect();
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let r = schtasks(&["/Create", "/TN", NAME, "/XML", &path.to_string_lossy(), "/F"]);
    let _ = std::fs::remove_file(&path);
    r
}

/// Удалить задачу (нет её — тоже хорошо). Нужны права администратора.
pub fn delete() -> Result<(), String> { if exists() { schtasks(&["/Delete", "/TN", NAME, "/F"]) } else { Ok(()) } }

pub fn exists() -> bool { schtasks(&["/Query", "/TN", NAME]).is_ok() }

/// Попросить планировщик запустить задачу; true — запустил.
pub fn run() -> bool { schtasks(&["/Run", "/TN", NAME]).is_ok() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_xml() {
        let x = xml(r"C:\Users\R&D\RustyRAM.exe", r"PC\Rusty<1>");
        assert!(x.contains(r"<Command>C:\Users\R&amp;D\RustyRAM.exe</Command>"), "{x}");
        assert!(x.contains(r"<UserId>PC\Rusty&lt;1&gt;</UserId>"), "{x}");
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>") && x.contains("<Arguments>--after</Arguments>"));
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"), "без ограничения по времени — иначе через 72 ч выключит");
        assert!(x.contains("<Priority>5</Priority>"), "обычный приоритет, а не «ниже среднего» по умолчанию");
        assert!(x.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
    }
}
