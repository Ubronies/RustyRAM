//! Служба-помощник: работает от SYSTEM, чистит по порогу/таймеру и по просьбе администратора.
pub mod install;
pub mod run;
pub mod server;

use crate::ipc::Request;

/// winnt.h (в windows-sys они в SystemServices, ради двух чисел фичу не тянем)
pub const SE_GROUP_ENABLED: u32 = 0x4;
pub const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;

/// Можно ли этому клиенту такой запрос. Свои процессы клиент поджимает сам — службе их не шлют.
pub fn authorize(req: &Request, admin: bool) -> Result<(), String> {
    match req {
        Request::Clean { areas } if !areas.needs_service() => Err("свои процессы программа поджимает сама".into()),
        Request::Clean { .. } | Request::SetConfig { .. } if !admin => Err("только для администратора".into()),
        _ => Ok(()),
    }
}

/// Группы токена клиента: (это SID «Администраторы», атрибуты группы). Админ и с урезанным UAC-токеном
/// (группа там «только для запрета»): дома так работает без лишних окон UAC, а на RDS обычные пользователи
/// в группу не входят.
pub fn is_admin_groups(groups: &[(bool, u32)]) -> bool {
    groups.iter().any(|&(admins, attrs)| admins && attrs & (SE_GROUP_ENABLED | SE_GROUP_USE_FOR_DENY_ONLY) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Areas, ServiceConfig};

    #[test]
    fn non_admin_gets_own_only() {
        let deep = Request::Clean { areas: Areas::quick() };
        assert!(authorize(&deep, false).is_err());
        assert!(authorize(&Request::SetConfig { cfg: ServiceConfig::default() }, false).is_err());
        assert!(authorize(&Request::Status, false).is_ok());
        assert!(authorize(&Request::Pause, false).is_ok());
        assert!(authorize(&Request::GetConfig, false).is_ok());
        assert!(authorize(&deep, true).is_ok());
        assert!(authorize(&Request::SetConfig { cfg: ServiceConfig::default() }, true).is_ok());
        // только свои процессы — это делает клиент, службе такой запрос не нужен
        assert!(authorize(&Request::Clean { areas: Areas { own_ws: true, ..Default::default() } }, true).is_err());
    }

    #[test]
    fn filtered_admin_counts() {
        assert!(is_admin_groups(&[(false, SE_GROUP_ENABLED), (true, SE_GROUP_USE_FOR_DENY_ONLY)]));
        assert!(is_admin_groups(&[(true, SE_GROUP_ENABLED)]));
        assert!(!is_admin_groups(&[(false, SE_GROUP_ENABLED)]));
        // группа есть, но выключена и не «для запрета» — не считается
        assert!(!is_admin_groups(&[(true, 0)]));
        assert!(!is_admin_groups(&[]));
    }
}
