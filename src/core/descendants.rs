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
        self.poll_procs(&procs);
    }

    fn poll_procs(&mut self, procs: &[crate::core::processes::ProcInfo]) {
        let children: HashMap<u32, Vec<(u32, i64)>> = {
            let mut map: HashMap<u32, Vec<(u32, i64)>> = HashMap::new();
            for p in procs {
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

    fn fake_proc(pid: u32, ppid: Option<u32>) -> crate::core::processes::ProcInfo {
        crate::core::processes::ProcInfo {
            pid,
            ppid,
            name: "fake".into(),
            cmdline: String::new(),
            cwd: None,
            start_time_ms: 1_000,
        }
    }

    #[test]
    fn tracker_poll_is_idempotent() {
        // Deterministic synthetic tree: polling the same snapshot twice must accumulate once.
        // (The live process table is racy under parallel tests: children come and go.)
        let procs =
            vec![fake_proc(10, None), fake_proc(11, Some(10)), fake_proc(12, Some(11)), fake_proc(13, Some(99))];
        let mut t = DescendantTracker::new(10);
        t.poll_procs(&procs);
        let first: HashSet<u32> = t.descendants().iter().map(|(pid, _)| *pid).collect();
        assert_eq!(first, HashSet::from([11, 12]));
        t.poll_procs(&procs);
        assert_eq!(t.descendants().len(), first.len());
    }

    #[test]
    fn tracker_root_is_not_included() {
        let mut t = DescendantTracker::new(std::process::id());
        t.poll();
        assert!(!t.descendants().iter().any(|(pid, _)| *pid == std::process::id()));
    }
}
