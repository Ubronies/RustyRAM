//! Протокол между программой в трее и службой: по одной JSON-строке на запрос и ответ.
use crate::settings::{Areas, ServiceConfig};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const PROTO: u32 = 1;
pub const PIPE: &str = r"\\.\pipe\RustyRAM";
/// Больше — не наше сообщение.
pub const MAX_MSG: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t")]
pub enum Request {
    Hello { proto: u32, version: String },
    Status,
    Clean { areas: Areas },
    /// у пользователя полноэкранная игра/видео
    Pause,
    GetConfig,
    SetConfig { cfg: ServiceConfig },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t")]
pub enum Response {
    Hello { proto: u32, version: String, is_admin: bool },
    Status { paused: bool, last_clean_s: Option<u64>, freed_total_mb: u64 },
    Cleaned { freed: u64, failed: Vec<String> },
    Config { cfg: ServiceConfig },
    Ok,
    Denied { why: String },
    Error { why: String },
}

/// JSON и `\n`.
pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    let mut b = serde_json::to_vec(v).expect("наши типы всегда сериализуются");
    b.push(b'\n');
    b
}

pub fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T, String> {
    if b.len() > MAX_MSG { return Err("слишком длинное сообщение".into()); }
    serde_json::from_slice(b.trim_ascii()).map_err(|e| e.to_string())
}

/// Настройки службы в одном аргументе командной строки (hex от JSON): кавычки и пробелы не мешают.
pub fn config_arg(cfg: &ServiceConfig) -> String {
    encode(cfg).iter().take_while(|b| **b != b'\n').map(|b| format!("{b:02x}")).collect()
}

pub fn config_from_arg(s: &str) -> Option<ServiceConfig> {
    if s.is_empty() || !s.len().is_multiple_of(2) || s.len() > 2 * MAX_MSG { return None; }
    let b: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect();
    serde_json::from_slice(&b?).ok()
}

/// Понимаем текущую версию протокола и предыдущую.
pub fn proto_ok(p: u32) -> bool { compatible(p, PROTO) }
fn compatible(p: u32, ours: u32) -> bool { p >= 1 && (p == ours || p + 1 == ours) }

/// Служба отвечает клиенту на его версии, если её понимает; иначе — своей (клиент сам решит, кто устарел).
pub fn answer_proto(client: u32, ours: u32) -> u32 { if compatible(client, ours) { client } else { ours } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_variants() {
        let reqs = [
            Request::Hello { proto: PROTO, version: "0.1.0".into() }, Request::Status, Request::Clean { areas: Areas::deep() },
            Request::Pause, Request::GetConfig, Request::SetConfig { cfg: ServiceConfig::default() },
        ];
        for r in reqs {
            let b = encode(&r);
            assert_eq!(b.last(), Some(&b'\n'));
            assert_eq!(decode::<Request>(&b).unwrap(), r);
        }
        let resps = [
            Response::Hello { proto: 1, version: "0.1.0".into(), is_admin: true },
            Response::Status { paused: false, last_clean_s: Some(5), freed_total_mb: 7 },
            Response::Cleaned { freed: 1, failed: vec!["Кэш реестра".into()] },
            Response::Config { cfg: ServiceConfig::default() }, Response::Ok,
            Response::Denied { why: "нет".into() }, Response::Error { why: "x".into() },
        ];
        for r in resps { assert_eq!(decode::<Response>(&encode(&r)).unwrap(), r); }
    }

    #[test]
    fn answer_in_client_proto() {
        // служба версии 2 понимает клиента версии 1 и отвечает ему на его версии
        assert_eq!(answer_proto(1, 2), 1);
        assert_eq!(answer_proto(2, 2), 2);
        // незнакомый клиент получает версию службы — и сам решает, кто устарел
        assert_eq!(answer_proto(3, 2), 2);
        assert_eq!(answer_proto(0, 2), 2);
    }

    #[test]
    fn rejects_unknown_proto() {
        assert!(proto_ok(1));
        assert!(!proto_ok(2));
        assert!(!proto_ok(0));
    }

    #[test]
    fn oversized_rejected() {
        let big = vec![b' '; MAX_MSG + 1];
        assert!(decode::<Request>(&big).is_err());
    }

    #[test]
    fn garbage_is_error() {
        assert!(decode::<Request>(b"{\"t\":\"RmRf\"}\n").is_err());
        assert!(decode::<Request>(b"\xff\xfe").is_err());
    }

    #[test]
    fn config_survives_command_line() {
        let cfg = ServiceConfig { exclude: vec!["obs64.exe".into(), "a b\"c".into()], ..ServiceConfig::default() };
        let arg = config_arg(&cfg);
        assert!(arg.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(config_from_arg(&arg), Some(cfg));
        assert_eq!(config_from_arg("zz"), None);
        assert_eq!(config_from_arg("abc"), None);
    }
}
