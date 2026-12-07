//! Подсказка об утечке: процесс почти непрерывно растёт больше часа и вырос заметно.
use crate::procs::Proc;
use std::collections::HashMap;

const MB: u64 = 1024 * 1024;
/// окно наблюдения: час сэмплов раз в минуту
const WINDOW_S: u64 = 60 * 60;
const MAX_SAMPLES: usize = 61;
const MIN_GROWTH: u64 = 500 * MB;
/// доля неубывающих шагов
const STEADY: f32 = 0.8;
const REPEAT_S: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Suspect { pub pid: u32, pub name: String, pub grown: u64 }

#[derive(Default)]
pub struct Tracker {
    /// (pid, имя) → сэмплы (время, private)
    hist: HashMap<(u32, String), Vec<(u64, u64)>>,
    /// когда последний раз предупреждали
    warned: HashMap<(u32, String), u64>,
}

impl Tracker {
    pub fn new() -> Tracker { Tracker::default() }

    /// Раз в минуту: новые сэмплы → процессы, о которых пора предупредить.
    pub fn sample(&mut self, now_s: u64, procs: &[Proc]) -> Vec<Suspect> {
        let alive: std::collections::HashSet<_> = procs.iter().map(|p| (p.pid, p.name.clone())).collect();
        self.hist.retain(|k, _| alive.contains(k));
        self.warned.retain(|k, _| alive.contains(k));
        let mut out = vec![];
        for p in procs {
            let key = (p.pid, p.name.clone());
            let h = self.hist.entry(key.clone()).or_default();
            h.push((now_s, p.private));
            if h.len() > MAX_SAMPLES { h.remove(0); }
            let ((t0, first), (_, last)) = (h[0], h[h.len() - 1]);
            if now_s - t0 < WINDOW_S || last < first + MIN_GROWTH { continue; }
            let up = h.windows(2).filter(|w| w[1].1 >= w[0].1).count();
            if (up as f32) < STEADY * (h.len() - 1) as f32 { continue; }
            if self.warned.get(&key).is_some_and(|&w| now_s - w < REPEAT_S) { continue; }
            self.warned.insert(key, now_s);
            out.push(Suspect { pid: p.pid, name: p.name.clone(), grown: last - first });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, mb: u64) -> Proc { Proc { pid, name: "app.exe".into(), private: mb * MB, ws: 0 } }

    /// Минута за минутой: `f(i)` — МБ на i-й минуте. Все предупреждения.
    fn run(t: &mut Tracker, from_min: u64, mins: u64, f: impl Fn(u64) -> u64) -> Vec<Suspect> {
        (from_min..from_min + mins).flat_map(|i| t.sample(i * 60, &[p(7, f(i))])).collect()
    }

    #[test]
    fn steady_growth_flagged() {
        let s = run(&mut Tracker::new(), 0, 61, |i| 100 + 10 * i);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].pid, s[0].name.as_str()), (7, "app.exe"));
        assert_eq!(s[0].grown, 600 * MB);
    }

    #[test]
    fn not_before_an_hour() {
        assert!(run(&mut Tracker::new(), 0, 59, |i| 100 + 50 * i).is_empty());
    }

    #[test]
    fn sawtooth_not_flagged() {
        assert!(run(&mut Tracker::new(), 0, 120, |i| 100 + 30 * i - if i % 2 == 1 { 40 } else { 0 }).is_empty());
    }

    #[test]
    fn small_growth_not_flagged() {
        assert!(run(&mut Tracker::new(), 0, 120, |i| 100 + 5 * i).is_empty());
    }

    #[test]
    fn flags_once_per_day() {
        let mut t = Tracker::new();
        assert_eq!(run(&mut t, 0, 61, |i| 100 + 10 * i).len(), 1);
        assert!(run(&mut t, 61, 60, |i| 100 + 10 * i).is_empty());
        let later = 24 * 60 + 1;
        assert_eq!(run(&mut t, later, 61, |i| 100 + 10 * (i - later)).len(), 1);
    }

    #[test]
    fn dead_process_forgotten() {
        let mut t = Tracker::new();
        run(&mut t, 0, 30, |i| 100 + 20 * i);
        t.sample(30 * 60, &[]);
        assert!(t.hist.is_empty());
    }
}
