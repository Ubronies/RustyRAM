//! Служба-помощник: работает от SYSTEM, чистит по порогу/таймеру и по просьбе администратора.
pub mod install;
pub mod run;
pub mod server;

use crate::ipc::Request;

/// winnt.h (в windows-sys они в SystemServices, ради двух чисел фичу не тянем)
pub const SE_GROUP_ENABLED: u32 = 0x4;
pub const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;

/// Кто подключился к службе.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Client {
    /// в группе «Администраторы», хоть и без UAC
    pub admin: bool,
    /// запущен с правами администратора (UAC подтверждён)
    pub elevated: bool,
}

/// Можно ли этому клиенту такой запрос. Свои процессы клиент поджимает сам — службе их не шлют.
/// Очистить — любому администратору; менять настройки службы — только с подтверждённым UAC,
/// иначе любая программа администратора поменяла бы их без спроса.
pub fn authorize(req: &Request, who: Client) -> Result<(), String> {
    match req {
        Request::Clean { areas } if !areas.needs_service() => Err("свои процессы программа поджимает сама".into()),
        Request::Clean { .. } | Request::SetConfig { .. } if !who.admin => Err("только для администратора".into()),
        Request::SetConfig { .. } if !who.elevated => Err("менять настройки службы можно только с правами администратора".into()),
        _ => Ok(()),
    }
}

/// Группы токена клиента: (это SID «Администраторы», атрибуты группы). Админ и с урезанным UAC-токеном
/// (группа там «только для запрета»): дома так работает без лишних окон UAC, а на RDS обычные пользователи
/// в группу не входят.
pub fn is_admin_groups(groups: &[(bool, u32)]) -> Client {
    let has = |mask: u32| groups.iter().any(|&(admins, attrs)| admins && attrs & mask != 0);
    Client { admin: has(SE_GROUP_ENABLED | SE_GROUP_USE_FOR_DENY_ONLY), elevated: has(SE_GROUP_ENABLED) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Areas, ServiceConfig};

    const USER: Client = Client { admin: false, elevated: false };
    const ADMIN: Client = Client { admin: true, elevated: false };
    const ELEVATED: Client = Client { admin: true, elevated: true };

    #[test]
    fn non_admin_gets_own_only() {
        let quick = Request::Clean { areas: Areas::quick() };
        let set = Request::SetConfig { cfg: ServiceConfig::default() };
        assert!(authorize(&quick, USER).is_err());
        assert!(authorize(&set, USER).is_err());
        assert!(authorize(&Request::Status, USER).is_ok());
        assert!(authorize(&Request::Pause, USER).is_ok());
        assert!(authorize(&Request::GetConfig, USER).is_ok());
        assert!(authorize(&quick, ADMIN).is_ok(), "чистить — любому администратору");
        assert!(authorize(&set, ADMIN).is_err(), "настройки службы — только с UAC");
        assert!(authorize(&set, ELEVATED).is_ok());
        // только свои процессы — это делает клиент, службе такой запрос не нужен
        assert!(authorize(&Request::Clean { areas: Areas { own_ws: true, ..Default::default() } }, ELEVATED).is_err());
    }

    #[test]
    fn filtered_admin_counts() {
        assert_eq!(is_admin_groups(&[(false, SE_GROUP_ENABLED), (true, SE_GROUP_USE_FOR_DENY_ONLY)]), ADMIN, "без UAC — админ, но не с правами");
        assert_eq!(is_admin_groups(&[(true, SE_GROUP_ENABLED)]), ELEVATED);
        assert_eq!(is_admin_groups(&[(false, SE_GROUP_ENABLED)]), USER);
        // группа есть, но выключена и не «для запрета» — не считается
        assert_eq!(is_admin_groups(&[(true, 0)]), USER);
        assert_eq!(is_admin_groups(&[]), USER);
    }
}
