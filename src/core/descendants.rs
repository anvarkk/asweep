//! Descendant tracking for `asweep run` (§7.8): poll the process table once per second and
//! collect `{pid, start_time_ms}` of everything below the wrapped agent.

use std::collections::{HashMap, HashSet};

/// Collects transitive descendants of a root pid across repeated polls (PID-reuse safe:
/// entries are keyed by `(pid, start_time_ms)`).
pub struct DescendantTracker {
    root_pid: u32,
    seen: HashSet<(u32, i64)>,
}

impl DescendantTracker {
    pub fn new(root_pid: u32) -> Self {
        Self { root_pid, seen: HashSet::new() }
    }

    /// One `sysinfo` snapshot; adds all transitive descendants of the root to the set.
    pub fn poll(&mut self) {
        let procs = crate::core::processes::snapshot();
        let children: HashMap<u32, Vec<(u32, i64)>> = {
            let mut map: HashMap<u32, Vec<(u32, i64)>> = HashMap::new();
            for p in &procs {
                if let Some(ppid) = p.ppid {
                    map.entry(ppid).or_default().push((p.pid, p.start_time_ms));
                }
            }
            map
        };
        // BFS from the root agent process.
        let mut stack: Vec<u32> = vec![self.root_pid];
        while let Some(pid) = stack.pop() {
            for (child_pid, start_ms) in children.get(&pid).cloned().unwrap_or_default() {
                if self.seen.insert((child_pid, start_ms)) {
                    stack.push(child_pid);
                }
            }
        }
    }

    /// The accumulated descendant set so far.
    pub fn descendants(&self) -> Vec<(u32, i64)> {
        self.seen.iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_poll_is_idempotent() {
        // The test process itself is the "root"; polling must not fail and must be stable.
        let mut t = DescendantTracker::new(std::process::id());
        t.poll();
        let a = t.descendants().len();
        t.poll();
        assert_eq!(a, t.descendants().len());
    }

    #[test]
    fn tracker_root_is_not_included() {
        let mut t = DescendantTracker::new(std::process::id());
        t.poll();
        assert!(!t.descendants().iter().any(|(pid, _)| *pid == std::process::id()));
    }
}
