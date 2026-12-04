//! Long-term memory: who keeps attacking this machine, and which defense
//! tactics tend to come before a victory. Saved atomically as JSON.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub const VERSION: u32 = 3;
const MAX_OFFENDERS: usize = 200;
const MAX_HISTORY: usize = 20;

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct Offender {
    pub seen: u32,
    pub wars: u32,
    pub kills: u32,
    pub peak_cpu: f32,
    pub peak_rss: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct WarRec {
    pub n: u32,
    pub won: bool,
    pub secs: f32,
    pub kills: u32,
    pub freed_rss: u64,
    pub freed_cpu: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Brain {
    pub version: u32,
    pub wars: u32,
    pub wins: u32,
    pub losses: u32,
    pub weights: HashMap<String, f32>,
    pub offenders: HashMap<String, Offender>,
    pub history: Vec<WarRec>,
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

impl Default for Brain {
    fn default() -> Self {
        Brain {
            version: VERSION,
            wars: 0,
            wins: 0,
            losses: 0,
            weights: HashMap::new(),
            offenders: HashMap::new(),
            history: Vec::new(),
            path: None,
        }
    }
}

impl Brain {
    /// Load, or start fresh. An older-format file is kept as brain.v2.json.
    pub fn load(path: Option<PathBuf>) -> Brain {
        let mut b = path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok().map(|s| (p, s)))
            .and_then(|(p, s)| match serde_json::from_str::<Brain>(&s) {
                Ok(b) if b.version == VERSION => Some(b),
                _ => {
                    let _ = fs::rename(p, p.with_file_name("brain.v2.json"));
                    None
                }
            })
            .unwrap_or_default();
        b.path = path;
        b
    }

    pub fn save(&self) {
        let Some(p) = &self.path else { return };
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        let tmp = p.with_extension("json.tmp");
        if let Ok(s) = serde_json::to_string(self)
            && fs::write(&tmp, s).is_ok()
        {
            let _ = fs::rename(&tmp, p);
        }
    }

    pub fn weight(&self, opt: &str) -> f32 {
        self.weights.get(opt).copied().unwrap_or(1.0)
    }

    /// EMA toward the war outcome, clamped so no tactic dies out.
    pub fn learn(&mut self, opt: &str, reward: f32, share: f32) {
        let w = self.weights.entry(opt.to_string()).or_insert(1.0);
        *w = (*w + (1.0 + reward - *w) * 0.25 * share).clamp(0.4, 2.2);
    }

    pub fn wanted(&self, name: &str) -> u32 {
        self.offenders.get(name).map(|o| o.wars).unwrap_or(0)
    }

    pub fn offender(&mut self, name: &str) -> &mut Offender {
        if self.offenders.len() >= MAX_OFFENDERS
            && !self.offenders.contains_key(name)
            && let Some(k) = self
                .offenders
                .iter()
                .min_by_key(|(_, o)| (o.wars, o.seen))
                .map(|(k, _)| k.clone())
        {
            self.offenders.remove(&k);
        }
        self.offenders.entry(name.to_string()).or_default()
    }

    pub fn record_war(&mut self, r: WarRec) {
        self.wars += 1;
        if r.won {
            self.wins += 1;
        } else {
            self.losses += 1;
        }
        self.history.push(r);
        let n = self.history.len();
        if n > MAX_HISTORY {
            self.history.drain(..n - MAX_HISTORY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_migration() {
        let dir = std::env::temp_dir().join(format!("orbit-brain-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("brain.json");
        fs::write(&p, r#"{"wars": 4, "weights": {}}"#).unwrap(); // old v2 file
        let mut b = Brain::load(Some(p.clone()));
        assert_eq!(b.wars, 0);
        assert!(dir.join("brain.v2.json").exists());
        b.offender("firefox").wars = 3;
        b.learn("fortify", 1.0, 1.0);
        b.record_war(WarRec {
            n: 1,
            won: true,
            secs: 9.0,
            kills: 2,
            freed_rss: 1,
            freed_cpu: 0.5,
        });
        b.save();
        let c = Brain::load(Some(p));
        assert_eq!(c.wanted("firefox"), 3);
        assert_eq!(c.wins, 1);
        assert!(c.weight("fortify") > 1.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn offender_cap() {
        let mut b = Brain::default();
        for i in 0..MAX_OFFENDERS + 50 {
            b.offender(&format!("p{i}")).seen = 1;
        }
        assert!(b.offenders.len() <= MAX_OFFENDERS);
    }
}
