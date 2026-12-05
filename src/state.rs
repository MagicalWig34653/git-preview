//! Bookkeeping of stands (one per commit) and the pure cleanup decision.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandInfo {
    pub created: u64,
    pub last_access: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub stands: BTreeMap<String, StandInfo>,
}

/// Stands to remove because of `CLEANUP_DAYS` (no access for longer than that) and `MAX_REFS`
/// (least recently accessed first). `protect` are never returned.
pub fn expired(state: &State, now: u64, cleanup_days: u64, max_refs: usize, protect: &[&str]) -> Vec<String> {
    let max_age = cleanup_days.saturating_mul(86_400);
    let order = eviction_order(state, protect);
    let (mut out, keep): (Vec<String>, Vec<String>) = order
        .into_iter()
        .partition(|k| now.saturating_sub(state.stands[k].last_access) > max_age);
    let mut remaining = state.stands.len() - out.len();
    for k in keep {
        if remaining <= max_refs {
            break;
        }
        out.push(k);
        remaining -= 1;
    }
    out
}

/// Stands in eviction order (least recently accessed first), without `protect`.
pub fn eviction_order(state: &State, protect: &[&str]) -> Vec<String> {
    let mut v: Vec<(&String, &StandInfo)> = state
        .stands
        .iter()
        .filter(|(k, _)| !protect.contains(&k.as_str()))
        .collect();
    v.sort_by_key(|(k, i)| (i.last_access, *k));
    v.into_iter().map(|(k, _)| k.clone()).collect()
}
