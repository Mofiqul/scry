//! Dev-only render counts, for idle-energy hunts: with `SCRY_DEBUG_FRAMES=1`, each view's
//! renders are counted and, once a second when any happened, logged to stderr. An idle window
//! should log nothing (spec 4.9).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

static COUNTS: OnceLock<Option<Mutex<BTreeMap<&'static str, u64>>>> = OnceLock::new();

fn counts() -> Option<&'static Mutex<BTreeMap<&'static str, u64>>> {
    COUNTS
        .get_or_init(|| {
            if std::env::var_os("SCRY_DEBUG_FRAMES").is_none() {
                return None;
            }
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let Some(counts) = counts() else { return };
                    let taken = std::mem::take(&mut *counts.lock().unwrap());
                    if !taken.is_empty() {
                        let line: Vec<String> = taken.iter().map(|(view, n)| format!("{view} {n}")).collect();
                        eprintln!("[frames] {}", line.join(", "));
                    }
                }
            });
            Some(Mutex::new(BTreeMap::new()))
        })
        .as_ref()
}

/// Counts one render of `view`; nothing unless `SCRY_DEBUG_FRAMES` is set.
pub fn rendered(view: &'static str) {
    if let Some(counts) = counts() {
        *counts.lock().unwrap().entry(view).or_default() += 1;
    }
}
