//! Session matching after `asweep run` (§7.1): find the session created by the wrapped agent.

use std::path::Path;

use crate::adapters::{AdapterContext, HarnessAdapter, ListOptions};
use crate::core::fsx;
use crate::core::RUN_SESSION_MATCH_SLACK_MS;
use crate::error::Result;
use crate::model::SessionSummary;

/// Find the session belonging to a run: sessions updated no earlier than `started_at - slack`,
/// preferring one whose cwd equals the workspace root (§7.1). Returns the freshest match.
pub fn find_session(
    adapter: &dyn HarnessAdapter,
    ctx: &AdapterContext,
    started_at_ms: i64,
    workspace_root: Option<&Path>,
) -> Result<Option<SessionSummary>> {
    let opts = ListOptions { include_archived: true };
    let sessions = adapter
        .list_sessions(ctx, &opts)
        .map_err(|e| crate::error::AsweepError::Adapter { id: adapter.id().to_string(), message: e.to_string() })?;
    let threshold = started_at_ms.saturating_sub(RUN_SESSION_MATCH_SLACK_MS);
    let candidates: Vec<&SessionSummary> = sessions.iter().filter(|s| s.updated_at_ms >= threshold).collect();

    let best = if let Some(root) = workspace_root {
        candidates
            .iter()
            .copied()
            .find(|s| s.cwd.as_ref().map(|c| fsx::paths_equal(c, root)).unwrap_or(false))
            .or_else(|| candidates.iter().copied().max_by_key(|s| (s.updated_at_ms, s.session_id.clone())))
    } else {
        candidates.into_iter().max_by_key(|s| (s.updated_at_ms, s.session_id.clone()))
    };
    Ok(best.cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::{AdapterDetection, AdapterResult, Capabilities};
    use crate::model::SessionTrace;

    struct FakeAdapter {
        sessions: Vec<SessionSummary>,
    }

    fn summary(id: &str, updated_at_ms: i64, cwd: Option<&str>) -> SessionSummary {
        SessionSummary {
            harness_id: "fake".into(),
            session_id: id.into(),
            title: None,
            cwd: cwd.map(std::path::PathBuf::from),
            created_at_ms: updated_at_ms - 1000,
            updated_at_ms,
            storage_ref: id.into(),
            parent_session_id: None,
            message_count: None,
            archived: false,
        }
    }

    impl HarnessAdapter for FakeAdapter {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn display_name(&self) -> &'static str {
            "Fake"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn detect(&self, _ctx: &AdapterContext) -> AdapterDetection {
            AdapterDetection { installed: true, data_roots: vec![], notes: vec![] }
        }
        fn list_sessions(&self, _ctx: &AdapterContext, _opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
            Ok(self.sessions.clone())
        }
        fn read_session(&self, _ctx: &AdapterContext, _summary: &SessionSummary) -> AdapterResult<SessionTrace> {
            unreachable!("read_session not needed for matching")
        }
    }

    #[test]
    fn prefers_workspace_cwd_and_respects_slack() {
        let adapter = FakeAdapter {
            sessions: vec![
                summary("old", 1_000, Some(r"C:\proj")),             // way before the run
                summary("other-cwd", 90_500, Some(r"C:\elsewhere")), // within slack, wrong cwd
                summary("match", 90_400, Some(r"C:\proj")),          // within slack, right cwd
            ],
        };
        let ctx = AdapterContext::new(std::env::temp_dir(), std::env::temp_dir(), std::env::temp_dir());
        let found = find_session(&adapter, &ctx, 90_000, Some(Path::new(r"C:\proj"))).unwrap();
        assert_eq!(found.unwrap().session_id, "match");

        // Everything outside slack → None.
        let none = find_session(
            &FakeAdapter { sessions: vec![summary("ancient", 1_000, Some(r"C:\proj"))] },
            &ctx,
            90_000,
            Some(Path::new(r"C:\proj")),
        )
        .unwrap();
        assert!(none.is_none());
    }
}
