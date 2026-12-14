//! Когда пора чистить автоматически: по порогу (с паузой между очистками) и по таймеру.
//! Время — секунды монотонных часов (`GetTickCount64() / 1000`, сон в них входит), передаёт вызывающий.
use crate::settings::Auto;

/// Пауза держится столько секунд после последнего сигнала «идёт игра».
pub const PAUSE_TTL_S: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why { Threshold, Timer }

pub struct Scheduler {
    cfg: Auto,
    /// первый вызов `due`: от него считается таймер, пока очисток не было
    start: Option<u64>,
    last_clean: Option<u64>,
    last_pause: Option<u64>,
}

impl Scheduler {
    pub fn new(cfg: Auto) -> Scheduler { Scheduler { cfg, start: None, last_clean: None, last_pause: None } }
    pub fn set_config(&mut self, cfg: Auto) { self.cfg = cfg; }
    pub fn pause_ping(&mut self, now_s: u64) { self.last_pause = Some(now_s); }
    pub fn paused(&self, now_s: u64) -> bool { self.last_pause.is_some_and(|p| now_s.saturating_sub(p) <= PAUSE_TTL_S) }

    /// Пора чистить? `Some` сразу засчитывается как очистка. `on_battery` — ноутбук сейчас от батареи.
    pub fn due(&mut self, now_s: u64, load_pct: u8, on_battery: bool) -> Option<Why> {
        let start = *self.start.get_or_insert(now_s);
        if !self.cfg.enabled || self.paused(now_s) || (on_battery && self.cfg.pause_on_battery) { return None; }
        let since = |t: u64| now_s.saturating_sub(t);
        let why = if self.cfg.threshold_on && load_pct >= self.cfg.threshold_pct && self.last_clean.is_none_or(|t| since(t) >= self.cfg.cooldown_min as u64 * 60) {
            Why::Threshold
        } else if self.cfg.every_min > 0 && since(self.last_clean.unwrap_or(start)) >= self.cfg.every_min as u64 * 60 {
            Why::Timer
        } else {
            return None;
        };
        self.last_clean = Some(now_s);
        Some(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    fn s() -> Scheduler { Scheduler::new(Auto::default()) }

    #[test]
    fn threshold_fires() {
        assert_eq!(s().due(0, 90, false), Some(Why::Threshold));
        assert_eq!(s().due(0, 89, false), None);
    }

    #[test]
    fn cooldown_respected() {
        let mut s = s();
        assert_eq!(s.due(0, 95, false), Some(Why::Threshold));
        assert_eq!(s.due(4 * MIN, 95, false), None);
        assert_eq!(s.due(5 * MIN, 95, false), Some(Why::Threshold));
    }

    #[test]
    fn timer_fires_every_30() {
        let mut s = s();
        assert_eq!(s.due(1000, 10, false), None);
        assert_eq!(s.due(1000 + 29 * MIN, 10, false), None);
        assert_eq!(s.due(1000 + 30 * MIN, 10, false), Some(Why::Timer));
        assert_eq!(s.due(1000 + 59 * MIN, 10, false), None);
        assert_eq!(s.due(1000 + 60 * MIN, 10, false), Some(Why::Timer));
    }

    #[test]
    fn timer_off_when_zero() {
        let mut s = Scheduler::new(Auto { every_min: 0, ..Auto::default() });
        s.due(0, 10, false);
        assert_eq!(s.due(10 * 60 * MIN, 10, false), None);
    }

    #[test]
    fn threshold_resets_timer() {
        let mut s = s();
        s.due(0, 10, false);
        assert_eq!(s.due(20 * MIN, 95, false), Some(Why::Threshold));
        assert_eq!(s.due(30 * MIN, 10, false), None);
        assert_eq!(s.due(50 * MIN, 10, false), Some(Why::Timer));
    }

    #[test]
    fn paused_blocks() {
        let mut s = s();
        s.pause_ping(100);
        assert!(s.paused(160));
        assert_eq!(s.due(160, 99, false), None);
    }

    #[test]
    fn pause_expires() {
        let mut s = s();
        s.pause_ping(100);
        assert!(!s.paused(100 + PAUSE_TTL_S + 1));
        assert_eq!(s.due(100 + PAUSE_TTL_S + 1, 99, false), Some(Why::Threshold));
    }

    #[test]
    fn battery_pauses_when_asked() {
        assert_eq!(s().due(0, 99, true), None);
        let mut off = Scheduler::new(Auto { pause_on_battery: false, ..Auto::default() });
        assert_eq!(off.due(0, 99, true), Some(Why::Threshold));
    }

    #[test]
    fn disabled_never_fires() {
        let mut s = Scheduler::new(Auto { enabled: false, ..Auto::default() });
        assert_eq!(s.due(0, 99, false), None);
        assert_eq!(s.due(10 * 60 * MIN, 99, false), None);
    }

    #[test]
    fn threshold_off_keeps_timer() {
        let mut s = Scheduler::new(Auto { threshold_on: false, ..Auto::default() });
        assert_eq!(s.due(0, 99, false), None);
        assert_eq!(s.due(30 * MIN, 99, false), Some(Why::Timer));
    }

    #[test]
    fn no_burst_after_sleep() {
        let mut s = s();
        assert_eq!(s.due(0, 95, false), Some(Why::Threshold));
        assert!(s.due(5 * 60 * MIN, 95, false).is_some());
        assert_eq!(s.due(5 * 60 * MIN + 15, 95, false), None);
        assert_eq!(s.due(5 * 60 * MIN + 30, 10, false), None);
    }
}
