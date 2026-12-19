use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::core::baseline::{diff, entry_abs, Baseline};
use crate::core::classify::{self, source_reasons};
use crate::core::fsx;
use crate::core::ids;
use crate::core::ignore_rules_impl::IgnoreRules;
use crate::core::rules::{self, DenyContext, PatternRules};
use crate::core::time::{now_ms, rfc3339_utc};
use crate::core::walk::{walk, EntryKind, WalkLimits};
use crate::core::{FS_TIME_SLACK_MS, MAX_DIR_SNAPSHOT_ENTRIES};
use crate::model::*;
use crate::paths::AppPaths;

/// Roots injected into the engine (overridable in tests, §7.7).
#[derive(Clone)]
pub struct EngineContext {
    pub home_dir: PathBuf,
    pub temp_dirs: Vec<PathBuf>,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl EngineContext {
    pub fn from_paths(p: &AppPaths, extra_temp_dirs: &[String]) -> Self {
        let mut temp = crate::paths::temp_dirs();
        for d in rules::extra_temp_dirs(extra_temp_dirs) {
            if !temp.iter().any(|t| fsx::paths_equal(t, &d)) {
                temp.push(d);
            }
        }
        Self {
            home_dir: p.home_dir.clone(),
            temp_dirs: temp,
            data_dir: p.data_dir.clone(),
            config_dir: p.config_dir.clone(),
        }
    }

    pub fn deny_context(&self, workspace_root: Option<&Path>) -> DenyContext {
        DenyContext {
            home_dir: self.home_dir.clone(),
            temp_dirs: self.temp_dirs.clone(),
            data_dir: self.data_dir.clone(),
            config_dir: self.config_dir.clone(),
            workspace_root: workspace_root.map(|p| p.to_path_buf()),
        }
    }

    /// `true` when the path is under one of the allowed roots (workspace/temp/home).
    pub fn allowed_root_for(&self, p: &Path, workspace_root: Option<&Path>) -> Option<Scope> {
        if let Some(ws) = workspace_root {
            if fsx::is_inside_or_same(ws, p) {
                return Some(Scope::Project);
            }
        }
        if self.temp_dirs.iter().any(|t| fsx::paths_equal(t, p) || fsx::is_inside(t, p)) {
            return Some(Scope::Temp);
        }
        if fsx::is_inside(&self.home_dir, p) {
            return Some(Scope::Home);
        }
        None
    }
}

/// Everything a scan needs (§7.2/§7.6). Built by the command layer / wrapper.
pub struct ScanRequest<'a> {
    pub harness_id: String,
    pub session_id: Option<String>,
    pub trace: Option<&'a SessionTrace>,
    /// Resolved workspace root (from `--cwd`, session cwd or TUI selection).
    pub workspace_root: Option<PathBuf>,
    pub categories: Vec<Category>,
    pub mode: ScanMode,
    pub baseline_before: Option<&'a Baseline>,
    pub baseline_after: Option<&'a Baseline>,
    /// Wrapper-mode surviving descendants `{pid, start_time_ms}` (§7.8).
    pub descendants: Vec<(u32, i64)>,
    pub scan_id: String,
}

struct ScanState<'a> {
    ctx: &'a EngineContext,
    deny: DenyContext,
    patterns: PatternRules,
    ignore: Option<IgnoreRules>,
    workspace_root: Option<PathBuf>,
    window: Option<TimeWindow>,
    trace: Option<&'a SessionTrace>,
    config: &'a Config,
    candidates: Vec<Candidate>,
    protected_work: Vec<ProtectedWorkItem>,
    notes: Vec<String>,
    warnings: Vec<String>,
    seen_ids: HashSet<String>,
    unknown_count: usize,
}

impl<'a> ScanState<'a> {
    fn in_window(&self, mtime_ms: i64) -> bool {
        match self.window {
            Some(w) => {
                mtime_ms >= w.start_ms.saturating_sub(FS_TIME_SLACK_MS) && mtime_ms <= w.end_ms + FS_TIME_SLACK_MS
            }
            None => false,
        }
    }

    fn add_candidate(&mut self, c: FileCandidate) {
        if self.seen_ids.insert(c.id.clone()) {
            self.candidates.push(Candidate::File(c));
        }
    }

    /// Common pre-checks for a file candidate (§7.6 rule 1, §10, §13). `false` → skip.
    fn precheck(&mut self, path: &Path) -> bool {
        // Deny list (§7.6 rule 1); mentioned deny paths become manual-cleanup work items.
        if let Some(reason) = rules::deny_reason(path, &self.deny) {
            let mentioned = self.trace.map(|t| t.trace_references(path)).unwrap_or(false);
            if mentioned {
                self.protected_work.push(ProtectedWorkItem {
                    kind: ProtectedKind::ProtectedLocation,
                    path: path.to_path_buf(),
                    note: Some(format!("deny:{} — очистите вручную", reason)),
                });
            }
            return false;
        }
        // .asweepignore (§10): protection-only, never produces candidates.
        if let (Some(root), Some(ig)) = (self.workspace_root.as_ref(), &self.ignore) {
            if fsx::is_inside_or_same(root, path) {
                if let Ok(rel) = path.strip_prefix(root) {
                    if ig.is_ignored(path, Some(&rel.to_string_lossy().replace('\\', "/"))) {
                        return false;
                    }
                }
            }
        }
        // Protect patterns (§7.5).
        let rel_hint = self.rel_hint(path);
        if let Some(bn) = path.file_name() {
            if self.patterns.is_protected_pattern(&bn.to_string_lossy(), rel_hint.as_deref()) {
                return false;
            }
        }
        // realpath inside allowed root (§13).
        let scope = self.ctx.allowed_root_for(path, self.workspace_root.as_deref());
        if scope.is_none() {
            return false;
        }
        if let Some(canon) = fsx::canonicalize(path) {
            let expected_root = match scope {
                Some(Scope::Project) => self.workspace_root.clone(),
                // Most specific temp root wins when roots are nested.
                Some(Scope::Temp) => self
                    .ctx
                    .temp_dirs
                    .iter()
                    .filter(|t| fsx::is_inside_or_same(t, path))
                    .max_by_key(|t| t.as_os_str().len())
                    .cloned(),
                _ => None,
            };
            if let Some(root) = expected_root {
                // Compare canonical forms on both sides: temp/workspace roots from config or
                // tempfile may differ from the resolved path by short names (Windows `RUNNER~1`)
                // or symlinked prefixes (macOS `/var` → `/private/var`).
                let root_canon = fsx::canonical_or_self(&root);
                if !fsx::is_inside_or_same(&root_canon, &canon) {
                    self.warnings.push(format!("outside-root:{}", display(path)));
                    return false;
                }
            }
        }
        true
    }

    /// `true` when the temp scan owns this path: inside a temp root, but not inside the
    /// workspace (project scope wins) and not inside asweep's own data/config storage.
    fn temp_owns(&self, p: &Path) -> bool {
        if let Some(ws) = self.workspace_root.as_ref() {
            if fsx::is_inside_or_same(ws, p) {
                return false;
            }
        }
        for own in [&self.ctx.data_dir, &self.ctx.config_dir] {
            if fsx::is_inside_or_same(own, p) {
                return false;
            }
        }
        self.ctx.temp_dirs.iter().any(|t| fsx::is_inside_or_same(t, p))
    }

    fn rel_hint(&self, path: &Path) -> Option<String> {
        if let Some(root) = self.workspace_root.as_ref() {
            if fsx::is_inside_or_same(root, path) {
                if let Ok(rel) = path.strip_prefix(root) {
                    return Some(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        None
    }

    /// Build a file candidate from prepared evidence; classification per §7.6 (§4–8).
    fn make_candidate(&mut self, path: PathBuf, mut ev: Evidence) -> Option<()> {
        if !self.precheck(&path) {
            return None;
        }
        let scope = self.ctx.allowed_root_for(&path, self.workspace_root.as_deref())?;
        let md = std::fs::symlink_metadata(&path).ok()?;
        let is_dir = md.is_dir();

        // Pattern classification (§7.5 / Appendix A).
        if path.file_name().is_some() {
            let bn = path.file_name().unwrap().to_string_lossy().to_string();
            let (pattern, detail) = self.patterns.classify_pattern(&bn, is_dir, self.rel_hint(&path).as_deref());
            ev.pattern = pattern;
            ev.pattern_detail = detail;
        } else {
            return None; // filesystem root reached: never a candidate
        }

        if let Some(t) = self.trace {
            ev.mentioned_in_final = t.mentions_in_final(&path, self.workspace_root.as_deref());
        }
        if md.is_file() {
            ev.in_window = self.in_window(mtime_of_md(&md));
        }

        // Origin gate (§7.6 rules 2–3): Unknown is not a candidate (counter only).
        if ev.origin == Origin::Unknown {
            self.unknown_count += 1;
            return None;
        }

        let (confidence, mut reasons) = classify::classify_session(scope, &ev)?;
        reasons.extend(source_reasons(&ev));
        reasons.push(format!("scope:{}", scope.as_str()));
        reasons.sort();
        reasons.dedup();

        let size_bytes = if is_dir { dir_size(&path).0 } else { md.len() };
        let id = ids::candidate_id(scope.as_str(), &path);
        let display_path = fsx::display_relative(&path, self.workspace_root.as_deref());
        let dir_snapshot = if is_dir
            && (confidence == Confidence::Review
                || matches!(
                    ev.pattern,
                    PatternClass::Build | PatternClass::Dep | PatternClass::Cache | PatternClass::Garbage
                )) {
            Some(self.dir_snapshot_of(&path))
        } else {
            None
        };

        self.add_candidate(FileCandidate {
            id,
            kind: if is_dir { CandidateKind::Dir } else { CandidateKind::File },
            category: scope,
            confidence,
            selected_by_default: confidence == Confidence::Obvious,
            path: path.clone(),
            display_path,
            size_bytes,
            mtime_ms: mtime_of_md(&md),
            evidence: ev,
            reasons,
            dir_snapshot,
        });
        Some(())
    }

    /// Snapshot a directory tree for revalidation (§7.2/§8.3): full tree when affordable,
    /// top level only for heavy directories or beyond the entry cap.
    fn dir_snapshot_of(&self, path: &Path) -> Vec<DirSnapshotEntry> {
        let mut out = Vec::new();
        let Ok(md) = std::fs::symlink_metadata(path) else { return out };
        out.push(DirSnapshotEntry { rel_path: String::new(), is_dir: true, size_bytes: 0, mtime_ms: mtime_of_md(&md) });
        if crate::core::is_heavy_dir(path.file_name().and_then(|s| s.to_str()).unwrap_or("")) {
            // skip-deep: top level + own mtime only.
            self.snapshot_level(path, &mut out);
            return out;
        }
        let mut stack = vec![(path.to_path_buf(), String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                if out.len() >= MAX_DIR_SNAPSHOT_ENTRIES {
                    return out;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let rel = if prefix.is_empty() { name.clone() } else { format!("{}/{}", prefix, name) };
                let Ok(md) = std::fs::symlink_metadata(entry.path()) else { continue };
                out.push(DirSnapshotEntry {
                    rel_path: rel.clone(),
                    is_dir: md.is_dir(),
                    size_bytes: md.len(),
                    mtime_ms: mtime_of_md(&md),
                });
                if md.is_dir() && !crate::core::is_heavy_dir(&name) {
                    stack.push((entry.path(), rel));
                }
            }
        }
        out
    }

    fn snapshot_level(&self, dir: &Path, out: &mut Vec<DirSnapshotEntry>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            if out.len() >= MAX_DIR_SNAPSHOT_ENTRIES {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let Ok(md) = std::fs::symlink_metadata(entry.path()) else { continue };
            out.push(DirSnapshotEntry {
                rel_path: name,
                is_dir: md.is_dir(),
                size_bytes: md.len(),
                mtime_ms: mtime_of_md(&md),
            });
        }
    }

    fn add_process_candidate(&mut self, p: ProcessCandidate) {
        if self.seen_ids.insert(p.id.clone()) {
            self.candidates.push(Candidate::Process(p));
        }
    }
}

fn mtime_of_md(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn dir_size(root: &Path) -> (u64, u32) {
    fsx::tree_stats(root, MAX_DIR_SNAPSHOT_ENTRIES)
}

fn display(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// Run a full scan and return the report (§7). Does not persist; callers write `scans/<id>.json`.
pub fn run_scan(ctx: &EngineContext, req: &ScanRequest, config: &Config) -> crate::error::Result<ScanReport> {
    let workspace_root = req.workspace_root.clone();

    // Activity window (§7.1).
    let window = match (req.trace, req.baseline_before, req.baseline_after) {
        (Some(t), _, _) => Some(t.window),
        (_, Some(b), Some(a)) => Some(TimeWindow { start_ms: b.captured_at, end_ms: a.captured_at }),
        (_, Some(b), None) => Some(TimeWindow { start_ms: b.captured_at, end_ms: now_ms() }),
        _ => None,
    };

    let patterns = PatternRules::new(&config.rules.extra_garbage_patterns, &config.rules.protect_patterns);
    let ignore = workspace_root.as_ref().and_then(|r| IgnoreRules::load(r).ok().flatten());

    let mut state = ScanState {
        ctx,
        deny: ctx.deny_context(workspace_root.as_deref()),
        patterns,
        ignore,
        workspace_root: workspace_root.clone(),
        window,
        trace: req.trace,
        config,
        candidates: Vec::new(),
        protected_work: Vec::new(),
        notes: Vec::new(),
        warnings: Vec::new(),
        seen_ids: HashSet::new(),
        unknown_count: 0,
    };

    let has = |c: Category| req.categories.contains(&c);

    // Wrapper/baseline modes are only safe with the "after" snapshot: without it the activity
    // window is open-ended and heuristic temp/home/process scans would surface unrelated junk
    // (e.g. `run --harness none` must not turn the whole temp directory into candidates).
    let only_project = matches!(req.mode, ScanMode::Wrapper | ScanMode::BaselineOnly) && req.baseline_after.is_none();

    if has(Category::Project) {
        scan_project(ctx, req, &mut state)?;
    }
    if has(Category::Temp) && !only_project {
        scan_temp(req, &mut state);
    }
    if has(Category::Home) && !only_project {
        scan_home(req, &mut state);
    }
    if has(Category::Processes) && !only_project {
        scan_processes(ctx, req, &mut state);
    }

    // Nesting rule (§7.6 6): drop file candidates whose ancestor is already a candidate dir.
    apply_nesting_rule(&mut state.candidates);

    if state.unknown_count > 0 {
        state.notes.push(format!(
            "{} новых файлов не атрибутированы сессии — используйте `asweep run` для надёжного результата",
            state.unknown_count
        ));
    }

    let mut report = ScanReport {
        version: 1,
        scan_id: req.scan_id.clone(),
        harness_id: req.harness_id.clone(),
        session_id: req.session_id.clone(),
        session_ids: req.session_id.iter().cloned().collect(),
        workspace_root: workspace_root.clone(),
        categories: req.categories.clone(),
        mode: match req.mode {
            ScanMode::Wrapper => ScanMode::Wrapper,
            ScanMode::PostHoc => ScanMode::PostHoc,
            ScanMode::BaselineOnly => ScanMode::BaselineOnly,
        },
        window,
        candidates: state.candidates,
        protected_work: state.protected_work,
        notes: state.notes.clone(),
        warnings: state.warnings.clone(),
        stats: ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 },
        created_at: rfc3339_utc(now_ms()),
    };
    report.compute_stats();
    Ok(report)
}

/// Merge reports from several post-hoc sessions of one harness into a single report for
/// preview/apply (multi-session TUI selection and `--session a,b`). Candidates are deduped by
/// id (obvious wins over review, reasons/sources are unioned), protected work is deduped, and
/// the nesting rule is re-applied across sessions.
pub fn merge_reports(
    harness_id: &str,
    scan_id: &str,
    session_ids: Vec<String>,
    categories: Vec<Category>,
    reports: Vec<ScanReport>,
) -> ScanReport {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut protected_work: Vec<ProtectedWorkItem> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for report in &reports {
        for c in &report.candidates {
            if let Some(&i) = index.get(c.id()) {
                merge_candidate(&mut candidates[i], c.clone());
            } else {
                index.insert(c.id().to_string(), candidates.len());
                candidates.push(c.clone());
            }
        }
        for w in &report.protected_work {
            if !protected_work.iter().any(|p| p.kind == w.kind && p.path == w.path) {
                protected_work.push(w.clone());
            }
        }
        for n in &report.notes {
            if !notes.iter().any(|x| x == n) {
                notes.push(n.clone());
            }
        }
        for w in &report.warnings {
            if !warnings.iter().any(|x| x == w) {
                warnings.push(w.clone());
            }
        }
    }
    apply_nesting_rule(&mut candidates);

    let first_root = reports.first().and_then(|r| r.workspace_root.clone());
    let workspace_root = if reports.iter().all(|r| r.workspace_root == first_root) { first_root } else { None };
    let window = if reports.len() == 1 { reports[0].window } else { None };
    let mode = if reports.len() == 1 { reports[0].mode } else { ScanMode::PostHoc };
    let session_id = if session_ids.len() == 1 { Some(session_ids[0].clone()) } else { None };

    let mut merged = ScanReport {
        version: 1,
        scan_id: scan_id.to_string(),
        harness_id: harness_id.to_string(),
        session_id,
        session_ids,
        workspace_root,
        categories,
        mode,
        window,
        candidates,
        protected_work,
        notes,
        warnings,
        stats: ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 },
        created_at: rfc3339_utc(now_ms()),
    };
    merged.compute_stats();
    merged
}

/// Fold a duplicate candidate from another session into the existing one.
fn merge_candidate(existing: &mut Candidate, new: Candidate) {
    let new_obvious = new.confidence() == Confidence::Obvious;
    let old_obvious = existing.confidence() == Confidence::Obvious;
    if new_obvious && !old_obvious {
        let old = existing.clone();
        *existing = new;
        merge_candidate(existing, old);
        return;
    }
    match (existing, new) {
        (Candidate::File(a), Candidate::File(b)) => {
            for r in b.reasons {
                if !a.reasons.contains(&r) {
                    a.reasons.push(r);
                }
            }
            a.reasons.sort();
            a.reasons.dedup();
            for s in b.evidence.sources {
                if !a.evidence.sources.contains(&s) {
                    a.evidence.sources.push(s);
                }
            }
            a.evidence.trace_referenced |= b.evidence.trace_referenced;
            a.evidence.mentioned_in_final |= b.evidence.mentioned_in_final;
            a.evidence.in_window |= b.evidence.in_window;
            a.evidence.baseline_created |= b.evidence.baseline_created;
        }
        (Candidate::Process(a), Candidate::Process(b)) => {
            for r in b.reasons {
                if !a.reasons.contains(&r) {
                    a.reasons.push(r);
                }
            }
            a.reasons.sort();
            a.reasons.dedup();
        }
        _ => {}
    }
}

/// Persist the scan report to `<dataDir>/scans/<scanId>.json` (§7.9).
pub fn persist_scan(data_dir: &Path, report: &ScanReport) -> crate::error::Result<PathBuf> {
    let dir = data_dir.join("scans");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", report.scan_id));
    crate::core::journal::write_json_atomic(&path, report)?;
    Ok(path)
}

fn apply_nesting_rule(candidates: &mut Vec<Candidate>) {
    // Collect candidate dirs first.
    let dirs: Vec<PathBuf> = candidates
        .iter()
        .filter_map(|c| match c {
            Candidate::File(f) if f.kind == CandidateKind::Dir => Some(f.path.clone()),
            _ => None,
        })
        .collect();
    if dirs.is_empty() {
        return;
    }
    candidates.retain(|c| match c {
        Candidate::Process(_) => true,
        Candidate::File(f) => !dirs.iter().any(|d| d != &f.path && fsx::is_inside(d, &f.path)),
    });
}

// ————————————————————————— Project category —————————————————————————

fn scan_project(ctx: &EngineContext, req: &ScanRequest, state: &mut ScanState) -> crate::error::Result<()> {
    let Some(root) = state.workspace_root.clone() else {
        state.notes.push("project-категория пропущена: нет рабочей области (cwd сессии или --cwd)".to_string());
        return Ok(());
    };
    if !root.is_dir() {
        state.warnings.push(format!("workspace-root-missing:{}", display(&root)));
        return Ok(());
    }

    match req.baseline_after {
        Some(after) => {
            scan_project_baseline(req, state, &root, after);
            Ok(())
        }
        None => {
            scan_project_posthoc(ctx, req, state, &root);
            Ok(())
        }
    }
}

/// Wrapper / baseline-only mode: diff before/after snapshots (§7.3).
fn scan_project_baseline(req: &ScanRequest, state: &mut ScanState, root: &Path, after: &Baseline) {
    let Some(before) = req.baseline_before else {
        // BaselineOnly without a "before" snapshot: everything is unknown origin; note it.
        state.notes.push("baseline-only без снимка до запуска — кандидаты не атрибутированы".to_string());
        return;
    };
    let d = diff(before, after);

    // Map of created dirs → whether any created file lives under them.
    let mut created_dirs: HashSet<String> = HashSet::new();
    let mut dir_has_child = HashMap::<String, bool>::new();
    for (rel, entry) in &d.created {
        if entry.kind == 'd' {
            created_dirs.insert(rel.clone());
            dir_has_child.entry(rel.clone()).or_insert(false);
        }
    }
    for (rel, _) in &d.created {
        // Mark ancestor dirs as non-empty.
        let mut acc = String::new();
        for seg in rel.split('/') {
            acc = if acc.is_empty() { seg.to_string() } else { format!("{}/{}", acc, seg) };
            if created_dirs.contains(&acc) {
                *dir_has_child.entry(acc.clone()).or_insert(false) = true;
            }
        }
    }

    for (rel, entry) in &d.created {
        let path = entry_abs(root, rel);
        let is_dir = entry.kind == 'd';
        let is_link = entry.kind == 'l';
        if is_link {
            state.warnings.push(format!("symlink-skipped:{}", display(&path)));
            continue;
        }

        // Heavy directory that appeared after the run → single review candidate (§7.3).
        if is_dir && crate::core::is_heavy_dir(Path::new(rel).file_name().and_then(|s| s.to_str()).unwrap_or("")) {
            let mut ev = session_evidence(state, &path, vec![Source::Baseline], entry.mtime_ms);
            ev.baseline_created = true;
            state.make_candidate(path, ev);
            continue;
        }

        if is_dir && created_dirs.contains(rel) {
            // Container directory (§7.6 rule 5).
            let bn = Path::new(rel).file_name().and_then(|s| s.to_str()).unwrap_or("");
            let (pattern, _) = state.patterns.classify_pattern(bn, true, Some(rel));
            if matches!(pattern, PatternClass::Garbage | PatternClass::Cache | PatternClass::Build | PatternClass::Dep)
            {
                // Whole-folder candidate; children are covered by the nesting rule.
                let mut ev = session_evidence(state, &path, vec![Source::Baseline], entry.mtime_ms);
                ev.baseline_created = true;
                state.make_candidate(path, ev);
            } else if dir_has_child.get(rel).copied().unwrap_or(false) {
                // Expand into file candidates: children are processed individually below.
                continue;
            } else {
                // Empty new directory → review candidate (§7.6 rule 5).
                let mut ev = session_evidence(state, &path, vec![Source::Baseline], entry.mtime_ms);
                ev.baseline_created = true;
                state.make_candidate(path, ev);
            }
            continue;
        }

        if entry.kind == 'f' {
            let mut ev = session_evidence(state, &path, vec![Source::Baseline], entry.mtime_ms);
            ev.baseline_created = true;
            state.make_candidate(path, ev);
        }
    }
}

/// Post-hoc mode without baseline (§7.4).
fn scan_project_posthoc(_ctx: &EngineContext, _req: &ScanRequest, state: &mut ScanState, root: &Path) {
    let git = crate::core::git::status(root);

    if let Some(git_status) = &git {
        // Tracked work → protected (§7.3/§7.4).
        for p in &git_status.tracked_modified {
            state.protected_work.push(ProtectedWorkItem {
                kind: ProtectedKind::TrackedModified,
                path: p.clone(),
                note: None,
            });
        }
        for p in &git_status.tracked_deleted {
            state.protected_work.push(ProtectedWorkItem {
                kind: ProtectedKind::TrackedDeleted,
                path: p.clone(),
                note: None,
            });
        }
        state.warnings.push("post-hoc в git-репозитории: gitignored-файлы видны только через трейс".to_string());

        let untracked_set: HashSet<String> = git_status.untracked.iter().map(|p| fsx::norm_path(p)).collect();

        // Untracked files (§7.4).
        for p in &git_status.untracked {
            let mut ev = Evidence {
                origin: Origin::Unknown,
                sources: vec![Source::GitUntracked],
                trace_referenced: false,
                mentioned_in_final: false,
                pattern: PatternClass::None,
                pattern_detail: None,
                in_window: false,
                baseline_created: false,
            };
            if let Some(t) = state.trace {
                ev.trace_referenced = t.trace_references(p);
                // Relative command paths also count as references.
                if !ev.trace_referenced && state.workspace_root.is_some() {
                    ev.trace_referenced = t.commands_reference(p, state.workspace_root.as_deref());
                }
            }
            let md = match std::fs::symlink_metadata(p) {
                Ok(md) => md,
                Err(_) => continue,
            };
            ev.in_window = state.in_window(mtime_of_md(&md));
            if !ev.trace_referenced && !ev.in_window {
                // Untracked without trace and mtime outside the window → preexisting.
                ev.origin = Origin::Preexisting;
                state.protected_work.push(ProtectedWorkItem {
                    kind: ProtectedKind::PreexistingUntracked,
                    path: p.clone(),
                    note: None,
                });
                continue;
            }
            if !ev.trace_referenced && ev.in_window {
                // In-window but not referenced by the trace: still session-attributed in git mode.
                ev.sources.push(Source::Mtime);
            } else {
                ev.sources.push(Source::Trace);
            }
            ev.origin = Origin::Session;
            state.make_candidate(p.clone(), ev);
        }

        // Trace file_ops under the workspace that are not in git status (gitignored files).
        if let Some(t) = state.trace {
            for op in &t.file_ops {
                if matches!(op.op, FileOpKind::Delete) {
                    continue;
                }
                if !fsx::is_inside_or_same(root, &op.path) {
                    continue;
                }
                let np = fsx::norm_path(&op.path);
                if untracked_set.contains(&np) {
                    continue; // already handled above
                }
                let mut ev = Evidence {
                    origin: Origin::Session,
                    sources: vec![Source::Trace],
                    trace_referenced: true,
                    mentioned_in_final: false,
                    pattern: PatternClass::None,
                    pattern_detail: None,
                    in_window: state.in_window(op.time_ms),
                    baseline_created: false,
                };
                ev.mentioned_in_final = t.mentions_in_final(&op.path, Some(root));
                state.make_candidate(op.path.clone(), ev);
            }
        }
    } else {
        // Non-git folder (§7.4): trace-derived candidates + garbage-pattern mtime-in-window files.
        let mut walked: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
        if state.window.is_some() || state.trace.is_some() {
            let limits = WalkLimits {
                max_entries: state.config.scan.max_walk_entries,
                deadline_ms: now_ms() + state.config.scan.max_walk_ms,
            };
            let (entries, warnings) = walk(root, limits);
            state.warnings.extend(warnings);
            for e in entries {
                if e.kind != EntryKind::File {
                    continue;
                }
                let path = entry_abs(root, &e.rel_path);
                if let Ok(md) = std::fs::symlink_metadata(&path) {
                    walked.push((path, md));
                }
            }
        }

        let mut handled: HashSet<String> = HashSet::new();
        // Trace paths.
        if let Some(t) = state.trace {
            for op in &t.file_ops {
                if matches!(op.op, FileOpKind::Delete) || !fsx::is_inside_or_same(root, &op.path) {
                    continue;
                }
                handled.insert(fsx::norm_path(&op.path));
                let ev = Evidence {
                    origin: Origin::Session,
                    sources: vec![Source::Trace],
                    trace_referenced: true,
                    mentioned_in_final: t.mentions_in_final(&op.path, Some(root)),
                    pattern: PatternClass::None,
                    pattern_detail: None,
                    in_window: state.in_window(op.time_ms),
                    baseline_created: false,
                };
                state.make_candidate(op.path.clone(), ev);
            }
        }
        // Garbage-pattern files with mtime in window; other in-window files → unknown counter.
        for (path, md) in &walked {
            let np = fsx::norm_path(path);
            if handled.contains(&np) {
                continue;
            }
            let in_win = state.in_window(mtime_of_md(md));
            let bn = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let (pattern, detail) = state.patterns.classify_pattern(bn, false, None);
            if in_win && pattern == PatternClass::Garbage {
                let ev = Evidence {
                    origin: Origin::Session,
                    sources: vec![Source::Mtime],
                    trace_referenced: false,
                    mentioned_in_final: state.trace.map(|t| t.mentions_in_final(path, Some(root))).unwrap_or(false),
                    pattern,
                    pattern_detail: detail,
                    in_window: true,
                    baseline_created: false,
                };
                state.make_candidate(path.clone(), ev);
            } else if in_win {
                // Not attributed to the session (§7.4 rule 3).
                let mut ev = Evidence { origin: Origin::Unknown, ..Default::default() };
                ev.pattern = pattern;
                state.unknown_count += 1;
                let _ = &mut ev;
            }
        }
    }
}

fn session_evidence(state: &ScanState, path: &Path, sources: Vec<Source>, mtime_ms: i64) -> Evidence {
    let mut ev = Evidence {
        origin: Origin::Session,
        sources,
        trace_referenced: false,
        mentioned_in_final: false,
        pattern: PatternClass::None,
        pattern_detail: None,
        in_window: state.in_window(mtime_ms),
        baseline_created: false,
    };
    if let Some(t) = state.trace {
        ev.trace_referenced = t.trace_references(path);
        ev.mentioned_in_final = t.mentions_in_final(path, state.workspace_root.as_deref());
    }
    ev
}

// ————————————————————————— Temp category —————————————————————————

fn scan_temp(req: &ScanRequest, state: &mut ScanState) {
    let budget = state.config.temp.max_entries;
    let mut visited = 0usize;

    // Temp roots nested inside the workspace are already covered by the project scan.
    let roots: Vec<PathBuf> = state
        .ctx
        .temp_dirs
        .iter()
        .filter(|t| !state.workspace_root.as_ref().map(|w| fsx::is_inside_or_same(w, t)).unwrap_or(false))
        .cloned()
        .collect();

    // Trace paths under temp roots first (explicit evidence).
    if let Some(t) = req.trace {
        for op in &t.file_ops {
            if matches!(op.op, FileOpKind::Delete) {
                continue;
            }
            if state.temp_owns(&op.path) {
                let mut ev = session_evidence(state, &op.path, vec![Source::Trace], op.time_ms);
                ev.trace_referenced = true;
                state.make_candidate(op.path.clone(), ev);
            }
        }
    }

    // Bounded readdir of temp roots: descend only into directories changed in the window (§7.7).
    let mut stack: Vec<(PathBuf, u32, PathBuf)> = roots.iter().map(|r| (r.clone(), 0u32, r.clone())).collect();
    while let Some((dir, depth, scan_root)) = stack.pop() {
        if visited >= budget {
            state.warnings.push("temp-limit-entries".to_string());
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            if visited >= budget {
                state.warnings.push("temp-limit-entries".to_string());
                break;
            }
            visited += 1;
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else { continue };
            if fsx::is_symlink(&md) {
                state.warnings.push(format!("symlink-skipped:{}", display(&path)));
                continue;
            }
            // Own storage, workspace subtree (project files must not resurface through the temp
            // scan) and nested temp roots (scanned from their own stack entry) are skipped.
            if !state.temp_owns(&path)
                || roots.iter().any(|r| {
                    !fsx::paths_equal(r, &scan_root)
                        && !fsx::is_inside_or_same(r, &scan_root)
                        && fsx::is_inside_or_same(r, &path)
                })
            {
                continue;
            }
            // Deny list for every entry (§Appendix B): never candidates, never descended;
            // trace-mentioned paths were already turned into protected_work by the trace loop.
            if rules::deny_reason(&path, &state.deny).is_some() {
                continue;
            }
            let mtime = mtime_of_md(&md);
            let changed_in_window = state.in_window(mtime);

            if md.is_dir() {
                let bn = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let (pattern, _) = state.patterns.classify_pattern(bn, true, None);
                let trace_ref = req.trace.map(|t| t.trace_references(&path)).unwrap_or(false);
                if matches!(pattern, PatternClass::Garbage) && changed_in_window {
                    // Whole garbage folder in temp.
                    let mut ev = session_evidence(state, &path, vec![Source::Mtime], mtime);
                    if trace_ref {
                        ev.sources.push(Source::Trace);
                        ev.trace_referenced = true;
                    }
                    state.make_candidate(path, ev);
                } else if changed_in_window && depth < 3 {
                    stack.push((path, depth + 1, scan_root.clone()));
                }
                continue;
            }

            // Files: only those created/changed in the window (§7.7).
            if !changed_in_window {
                continue;
            }
            let mut ev = session_evidence(state, &path, vec![Source::Mtime], mtime);
            if trace_ref(req, &path) {
                ev.sources.push(Source::Trace);
                ev.trace_referenced = true;
            }
            state.make_candidate(path, ev);
        }
    }
}

fn trace_ref(req: &ScanRequest, path: &Path) -> bool {
    req.trace.map(|t| t.trace_references(path)).unwrap_or(false)
}

// ————————————————————————— Home category —————————————————————————

/// Home scope: only trace paths under home_dir outside the workspace and deny (§7.7).
fn scan_home(req: &ScanRequest, state: &mut ScanState) {
    let Some(t) = req.trace else { return };
    let mut seen_paths: Vec<PathBuf> =
        t.file_ops.iter().filter(|op| !matches!(op.op, FileOpKind::Delete)).map(|op| op.path.clone()).collect();
    // Absolute path tokens from commands.
    for cmd in &t.commands {
        for tok in command_absolute_tokens(&cmd.command) {
            let p = PathBuf::from(tok);
            if !seen_paths.iter().any(|s| fsx::paths_equal(s, &p)) && p.is_absolute() {
                seen_paths.push(p);
            }
        }
    }
    for path in seen_paths {
        if !fsx::is_inside(&state.ctx.home_dir, &path) {
            continue;
        }
        if let Some(ws) = state.workspace_root.as_ref() {
            if fsx::is_inside_or_same(ws, &path) {
                continue; // project scope handles it
            }
        }
        if !path.exists() && std::fs::symlink_metadata(&path).is_err() {
            continue;
        }
        let md = match std::fs::symlink_metadata(&path) {
            Ok(md) => md,
            Err(_) => continue,
        };
        let mtime = if md.is_file() { mtime_of_md(&md) } else { 0 };
        let mut ev = Evidence {
            origin: Origin::Session,
            sources: vec![Source::Trace],
            trace_referenced: true,
            mentioned_in_final: t.mentions_in_final(&path, state.workspace_root.as_deref()),
            pattern: PatternClass::None,
            pattern_detail: None,
            in_window: md.is_file() && state.in_window(mtime),
            baseline_created: false,
        };
        // Home candidates must not fall into the project/temp scopes handled elsewhere.
        let scope_ok = matches!(state.ctx.allowed_root_for(&path, state.workspace_root.as_deref()), Some(Scope::Home));
        if !scope_ok {
            continue;
        }
        ev.origin = Origin::Session;
        // make_candidate re-checks scope via allowed_root_for → Home.
        let _ = &mut ev;
        state.make_home_candidate(path, ev);
    }
}

impl<'a> ScanState<'a> {
    /// Like `make_candidate` but forces Home scope (allowed_root_for already verified).
    fn make_home_candidate(&mut self, path: PathBuf, mut ev: Evidence) -> Option<()> {
        let md = std::fs::symlink_metadata(&path).ok()?;
        if fsx::is_symlink(&md) {
            return None;
        }
        if rules::deny_reason(&path, &self.deny).is_some()
            && self.trace.map(|t| t.trace_references(&path)).unwrap_or(false)
        {
            self.protected_work.push(ProtectedWorkItem {
                kind: ProtectedKind::ProtectedLocation,
                path: path.clone(),
                note: Some("deny — очистите вручную".to_string()),
            });
            return None;
        }
        let bn = path.file_name()?.to_string_lossy().to_string();
        let (pattern, detail) = self.patterns.classify_pattern(&bn, md.is_dir(), None);
        ev.pattern = pattern;
        ev.pattern_detail = detail;

        let (confidence, mut reasons) = classify::classify_session(Scope::Home, &ev)?;
        reasons.extend(source_reasons(&ev));
        reasons.push("scope:home".to_string());
        reasons.sort();
        reasons.dedup();

        let id = ids::candidate_id("home", &path);
        self.add_candidate(FileCandidate {
            id,
            kind: if md.is_dir() { CandidateKind::Dir } else { CandidateKind::File },
            category: Scope::Home,
            confidence,
            selected_by_default: confidence == Confidence::Obvious,
            display_path: display(&path),
            path: path.clone(),
            size_bytes: if md.is_file() { md.len() } else { dir_size(&path).0 },
            mtime_ms: mtime_of_md(&md),
            evidence: ev,
            reasons,
            dir_snapshot: None,
        });
        Some(())
    }
}

fn command_absolute_tokens(command: &str) -> Vec<String> {
    command
        .split(|c: char| c.is_whitespace() || "'\"".contains(c))
        .map(|t| t.trim_matches(|c: char| ",;()".contains(c)))
        .filter(|t| {
            t.len() > 2
                && (t.starts_with('/') || (t.as_bytes().get(1) == Some(&b':') && t.as_bytes()[0].is_ascii_alphabetic()))
        })
        .map(|t| t.replace('\\', "/"))
        .collect()
}

// ————————————————————————— Processes category —————————————————————————

fn scan_processes(ctx: &EngineContext, req: &ScanRequest, state: &mut ScanState) {
    let procs = crate::core::processes::snapshot();
    let protected = crate::core::processes::protected_pids(&procs);

    if matches!(req.mode, ScanMode::Wrapper | ScanMode::BaselineOnly) && !req.descendants.is_empty() {
        for c in crate::core::processes::wrapper_descendant_candidates(&procs, &protected, &req.descendants) {
            state.add_process_candidate(c);
        }
    }

    if let Some(t) = req.trace {
        if !t.commands.iter().any(|c| {
            c.background
                || c.command.contains('&')
                || c.command.contains("nohup")
                || c.command.contains("Start-Process")
                || c.command.starts_with("start ")
        }) {
            return;
        }
        for c in crate::core::processes::post_hoc_process_candidates(
            &procs,
            &protected,
            state.window.as_ref(),
            &t.commands,
            state.workspace_root.as_deref(),
        ) {
            // Never kill processes whose cwd is a harness storage.
            let _ = ctx;
            state.add_process_candidate(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_ctx(home: &Path) -> EngineContext {
        EngineContext {
            home_dir: home.to_path_buf(),
            temp_dirs: vec![home.join("tmp")],
            data_dir: home.join("data"),
            config_dir: home.join("cfg"),
        }
    }

    #[test]
    fn allowed_root_for_scopes() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = engine_ctx(tmp.path());
        assert_eq!(
            ctx.allowed_root_for(&tmp.path().join("proj/a.txt"), Some(&tmp.path().join("proj"))),
            Some(Scope::Project)
        );
        assert_eq!(
            ctx.allowed_root_for(&tmp.path().join("tmp/x.log"), Some(&tmp.path().join("proj"))),
            Some(Scope::Temp)
        );
        // Under home but outside project/temp → Home scope (needed by the home scan).
        assert_eq!(
            ctx.allowed_root_for(&tmp.path().join("other/x.txt"), Some(&tmp.path().join("proj"))),
            Some(Scope::Home)
        );
        // Outside everything.
        let other_tmp = tempfile::tempdir().unwrap();
        assert_eq!(ctx.allowed_root_for(&other_tmp.path().join("x.txt"), Some(&tmp.path().join("proj"))), None);
    }

    #[test]
    fn nesting_rule_drops_children_of_candidate_dirs() {
        let mut cands = vec![
            Candidate::File(FileCandidate {
                id: "d".into(),
                kind: CandidateKind::Dir,
                category: Scope::Project,
                confidence: Confidence::Obvious,
                selected_by_default: true,
                path: "/p/scratch".into(),
                display_path: "scratch".into(),
                size_bytes: 10,
                mtime_ms: 0,
                evidence: dummy_ev(),
                reasons: vec![],
                dir_snapshot: None,
            }),
            Candidate::File(FileCandidate {
                id: "f1".into(),
                kind: CandidateKind::File,
                category: Scope::Project,
                confidence: Confidence::Review,
                selected_by_default: false,
                path: "/p/scratch/a.txt".into(),
                display_path: String::new(),
                size_bytes: 5,
                mtime_ms: 0,
                evidence: dummy_ev(),
                reasons: vec![],
                dir_snapshot: None,
            }),
            Candidate::File(FileCandidate {
                id: "f2".into(),
                kind: CandidateKind::File,
                category: Scope::Project,
                confidence: Confidence::Review,
                selected_by_default: false,
                path: "/p/other/b.txt".into(),
                display_path: String::new(),
                size_bytes: 5,
                mtime_ms: 0,
                evidence: dummy_ev(),
                reasons: vec![],
                dir_snapshot: None,
            }),
        ];
        apply_nesting_rule(&mut cands);
        assert_eq!(cands.len(), 2); // scratch + other/b.txt; a.txt dropped
    }

    fn dummy_ev() -> Evidence {
        Evidence {
            origin: Origin::Session,
            sources: vec![Source::Trace],
            trace_referenced: false,
            mentioned_in_final: false,
            pattern: PatternClass::None,
            pattern_detail: None,
            in_window: true,
            baseline_created: false,
        }
    }

    fn scan_req<'a>(
        ws: &Path,
        cats: Vec<Category>,
        trace: Option<&'a SessionTrace>,
        before: Option<&'a Baseline>,
        after: Option<&'a Baseline>,
    ) -> ScanRequest<'a> {
        ScanRequest {
            harness_id: "none".into(),
            session_id: None,
            trace,
            workspace_root: Some(ws.to_path_buf()),
            categories: cats,
            mode: if before.is_some() { ScanMode::BaselineOnly } else { ScanMode::PostHoc },
            baseline_before: before,
            baseline_after: after,
            descendants: Vec::new(),
            scan_id: "scan_test".into(),
        }
    }

    fn trace_now(ops: Vec<FileOp>) -> SessionTrace {
        let now = now_ms();
        SessionTrace {
            summary: SessionSummary {
                harness_id: "none".into(),
                session_id: "ses_test".into(),
                title: None,
                cwd: None,
                created_at_ms: now - 60_000,
                updated_at_ms: now,
                storage_ref: String::new(),
                parent_session_id: None,
                message_count: None,
                archived: false,
            },
            window: TimeWindow { start_ms: now - 60_000, end_ms: now + 60_000 },
            file_ops: ops,
            commands: Vec::new(),
            final_text: String::new(),
            message_count: 0,
            tool_call_count: 0,
            warnings: Vec::new(),
        }
    }

    fn candidate_paths(report: &ScanReport) -> Vec<PathBuf> {
        report
            .candidates
            .iter()
            .filter_map(|c| match c {
                Candidate::File(f) => Some(f.path.clone()),
                Candidate::Process(_) => None,
            })
            .collect()
    }

    #[test]
    fn temp_root_containing_workspace_does_not_resurface_project_files() {
        let base = tempfile::tempdir().unwrap();
        let home = base.path();
        let temp_root = home.join("tmp");
        let ws = temp_root.join("ws");
        std::fs::create_dir_all(ws.join("scratch")).unwrap();
        let ctx = EngineContext {
            home_dir: home.to_path_buf(),
            temp_dirs: vec![temp_root.clone()],
            data_dir: home.join("data"),
            config_dir: home.join("cfg"),
        };
        std::fs::write(ws.join("notes.txt"), b"project").unwrap();
        std::fs::write(ws.join("scratch").join("a.tmp"), b"project scratch").unwrap();
        std::fs::write(temp_root.join("junk.tmp"), b"temp junk").unwrap();
        let trace = trace_now(Vec::new());
        let req = scan_req(&ws, vec![Category::Temp], Some(&trace), None, None);
        let report = run_scan(&ctx, &req, &Config::default()).unwrap();
        assert_eq!(candidate_paths(&report), vec![temp_root.join("junk.tmp")]);
        assert!(report.candidates.iter().all(|c| match c {
            Candidate::File(f) => f.category == Scope::Temp,
            Candidate::Process(_) => true,
        }));
    }

    #[test]
    fn outer_temp_scan_skips_nested_root_and_own_data_entries() {
        let base = tempfile::tempdir().unwrap();
        let home = base.path();
        let temp_root = home.join("tmp");
        let nested = temp_root.join("nested");
        let ws = home.join("ws");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let ctx = EngineContext {
            home_dir: home.to_path_buf(),
            temp_dirs: vec![temp_root.clone(), nested.clone()],
            data_dir: temp_root.join("data"),
            config_dir: temp_root.join("cfg"),
        };
        std::fs::create_dir_all(&ctx.data_dir).unwrap();
        std::fs::create_dir_all(&ctx.config_dir).unwrap();
        std::fs::write(temp_root.join("outer.tmp"), b"o").unwrap();
        std::fs::write(nested.join("inner.tmp"), b"i").unwrap();
        std::fs::write(ctx.data_dir.join("own.tmp"), b"d").unwrap();
        std::fs::write(ctx.config_dir.join("own.tmp"), b"c").unwrap();
        let trace = trace_now(Vec::new());
        let req = scan_req(&ws, vec![Category::Temp], Some(&trace), None, None);
        let report = run_scan(&ctx, &req, &Config::default()).unwrap();
        let mut files = candidate_paths(&report);
        files.sort();
        let mut expected = vec![temp_root.join("outer.tmp"), nested.join("inner.tmp")];
        expected.sort();
        assert_eq!(files, expected);
    }

    #[test]
    fn merge_reports_dedups_candidates_and_reapplies_nesting() {
        fn file(id: &str, path: &str, kind: CandidateKind, conf: Confidence, reasons: &[&str]) -> Candidate {
            Candidate::File(FileCandidate {
                id: id.into(),
                kind,
                category: Scope::Project,
                confidence: conf,
                selected_by_default: conf == Confidence::Obvious,
                path: PathBuf::from(path),
                display_path: path.into(),
                size_bytes: 5,
                mtime_ms: 0,
                evidence: dummy_ev(),
                reasons: reasons.iter().map(|s| s.to_string()).collect(),
                dir_snapshot: None,
            })
        }
        fn report(session: &str, candidates: Vec<Candidate>, protected: Vec<ProtectedWorkItem>) -> ScanReport {
            ScanReport {
                version: 1,
                scan_id: "shadowed".into(),
                harness_id: "h".into(),
                session_id: Some(session.into()),
                session_ids: vec![session.into()],
                workspace_root: Some(PathBuf::from("/p")),
                categories: vec![Category::Project],
                mode: ScanMode::PostHoc,
                window: None,
                candidates,
                protected_work: protected,
                notes: vec![],
                warnings: vec![],
                stats: ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 },
                created_at: String::new(),
            }
        }
        let prot = |path: &str| ProtectedWorkItem {
            kind: ProtectedKind::TrackedModified,
            path: PathBuf::from(path),
            note: None,
        };
        let r1 = report(
            "s1",
            vec![
                file("dir", "/p/scratch", CandidateKind::Dir, Confidence::Obvious, &[]),
                file("debug", "/p/debug.log", CandidateKind::File, Confidence::Review, &["r1"]),
            ],
            vec![prot("/p/keep.txt")],
        );
        let r2 = report(
            "s2",
            vec![
                file("inside", "/p/scratch/a.txt", CandidateKind::File, Confidence::Review, &[]),
                file("debug", "/p/debug.log", CandidateKind::File, Confidence::Obvious, &["r2"]),
            ],
            vec![prot("/p/keep.txt")],
        );
        let merged =
            merge_reports("h", "scan_merge", vec!["s1".into(), "s2".into()], vec![Category::Project], vec![r1, r2]);
        assert_eq!(merged.scan_id, "scan_merge");
        assert_eq!(merged.session_id, None);
        assert_eq!(merged.session_ids, vec!["s1".to_string(), "s2".to_string()]);
        assert_eq!(merged.protected_work.len(), 1);
        assert_eq!(merged.candidates.len(), 2, "nested file must be dropped: {:?}", merged.candidates);
        let debug = merged
            .candidates
            .iter()
            .find_map(|c| match c {
                Candidate::File(f) if f.id == "debug" => Some(f),
                _ => None,
            })
            .expect("debug candidate");
        assert_eq!(debug.confidence, Confidence::Obvious);
        assert!(debug.reasons.contains(&"r1".to_string()) && debug.reasons.contains(&"r2".to_string()));
        assert_eq!(merged.stats.obvious, 2);
        assert_eq!(merged.stats.review, 0);
    }

    #[test]
    fn merge_reports_unions_duplicate_obvious_evidence_and_metadata() {
        fn cand(id: &str, size: u64, source: Source, reason: &str, mentioned: bool, in_window: bool) -> Candidate {
            let mut ev = dummy_ev();
            ev.sources = vec![source];
            ev.trace_referenced = source == Source::Trace;
            ev.mentioned_in_final = mentioned;
            ev.in_window = in_window;
            Candidate::File(FileCandidate {
                id: id.into(),
                kind: CandidateKind::File,
                category: Scope::Project,
                confidence: Confidence::Obvious,
                selected_by_default: true,
                path: PathBuf::from("/p/dup.log"),
                display_path: "dup.log".into(),
                size_bytes: size,
                mtime_ms: 0,
                evidence: ev,
                reasons: vec![reason.into()],
                dir_snapshot: None,
            })
        }
        let report = |session: &str, c: Candidate| ScanReport {
            version: 1,
            scan_id: "shadowed".into(),
            harness_id: "h".into(),
            session_id: Some(session.into()),
            session_ids: vec![session.into()],
            workspace_root: Some(PathBuf::from("/p")),
            categories: vec![Category::Project],
            mode: ScanMode::PostHoc,
            window: None,
            candidates: vec![c],
            protected_work: vec![ProtectedWorkItem {
                kind: ProtectedKind::TrackedModified,
                path: PathBuf::from("/p/keep.txt"),
                note: None,
            }],
            notes: vec!["note".into()],
            warnings: vec!["warn".into()],
            stats: ScanStats { obvious: 1, review: 0, processes: 0, bytes: 5 },
            created_at: String::new(),
        };
        let r1 = report("s1", cand("dup", 5, Source::Trace, "r1", false, true));
        let mut r2 = report("s2", cand("dup", 5, Source::CommandRef, "r2", true, false));
        r2.protected_work[0].note = Some("detail".into());
        let merged =
            merge_reports("h", "scan_union", vec!["s1".into(), "s2".into()], vec![Category::Project], vec![r1, r2]);
        assert_eq!(merged.workspace_root, Some(PathBuf::from("/p")));
        assert_eq!(merged.session_id, None);
        assert_eq!(merged.session_ids, vec!["s1".to_string(), "s2".to_string()]);
        assert_eq!(merged.protected_work.len(), 1);
        assert_eq!(merged.notes, vec!["note".to_string()]);
        assert_eq!(merged.warnings, vec!["warn".to_string()]);
        assert_eq!(merged.candidates.len(), 1);
        match &merged.candidates[0] {
            Candidate::File(f) => {
                assert_eq!(f.confidence, Confidence::Obvious);
                assert_eq!(f.reasons, vec!["r1".to_string(), "r2".to_string()]);
                assert_eq!(f.evidence.sources, vec![Source::Trace, Source::CommandRef]);
                assert!(f.evidence.mentioned_in_final);
                assert!(f.evidence.in_window);
                assert!(f.evidence.trace_referenced);
            }
            other => panic!("unexpected candidate: {other:?}"),
        }
        assert_eq!(merged.stats.obvious, 1);
        assert_eq!(merged.stats.bytes, 5);
    }

    #[test]
    fn merge_reports_dedups_processes_and_clears_differing_workspace_root() {
        fn process(reason: &str) -> Candidate {
            Candidate::Process(ProcessCandidate {
                id: "proc:42:1000".into(),
                kind: CandidateKind::Process,
                confidence: Confidence::Review,
                selected_by_default: false,
                pid: 42,
                start_time_ms: 1000,
                name: "node".into(),
                cmdline: "node server.js".into(),
                cwd: None,
                reasons: vec![reason.into()],
            })
        }
        let report = |session: &str, root: &str, c: Candidate| ScanReport {
            version: 1,
            scan_id: "shadowed".into(),
            harness_id: "h".into(),
            session_id: Some(session.into()),
            session_ids: vec![session.into()],
            workspace_root: Some(PathBuf::from(root)),
            categories: vec![Category::Project, Category::Processes],
            mode: ScanMode::PostHoc,
            window: None,
            candidates: vec![c],
            protected_work: vec![],
            notes: vec![],
            warnings: vec![],
            stats: ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 },
            created_at: String::new(),
        };
        let merged = merge_reports(
            "h",
            "scan_proc",
            vec!["s1".into(), "s2".into()],
            vec![Category::Project, Category::Processes],
            vec![report("s1", "/proj1", process("p1")), report("s2", "/proj2", process("p2"))],
        );
        assert_eq!(merged.workspace_root, None);
        assert_eq!(merged.candidates.len(), 1);
        match &merged.candidates[0] {
            Candidate::Process(p) => {
                assert_eq!(p.reasons, vec!["p1".to_string(), "p2".to_string()]);
                assert_eq!(p.confidence, Confidence::Review);
            }
            other => panic!("unexpected candidate: {other:?}"),
        }
        assert_eq!(merged.stats.processes, 1);
        assert_eq!(merged.stats.review, 1);
    }

    #[test]
    fn run_scan_records_session_ids_for_single_session() {
        let base = tempfile::tempdir().unwrap();
        let ctx = engine_ctx(base.path());
        let mut req = scan_req(base.path(), vec![], None, None, None);
        req.session_id = Some("ses_one".into());
        let report = run_scan(&ctx, &req, &Config::default()).unwrap();
        assert_eq!(report.session_id.as_deref(), Some("ses_one"));
        assert_eq!(report.session_ids, vec!["ses_one".to_string()]);
    }

    #[test]
    fn baseline_only_without_after_snapshot_skips_temp_and_home() {
        let base = tempfile::tempdir().unwrap();
        let home = base.path();
        let temp_root = home.join("tmp");
        let ws = home.join("ws");
        std::fs::create_dir_all(&temp_root).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        // On macOS the system temp dir lives under /var/folders; real runs always include it
        // as a temp root (and are exempt from the /var deny root).
        let mut temp_dirs = vec![temp_root.clone()];
        let sys_tmp = std::env::temp_dir();
        if !temp_dirs.iter().any(|t| fsx::paths_equal(t, &sys_tmp)) {
            temp_dirs.push(sys_tmp);
        }
        let ctx = EngineContext {
            home_dir: home.to_path_buf(),
            temp_dirs,
            data_dir: home.join("data"),
            config_dir: home.join("cfg"),
        };
        let p_proj = ws.join("note.txt");
        let p_temp = temp_root.join("t.tmp");
        let p_home = home.join("h.tmp");
        for p in [&p_proj, &p_temp, &p_home] {
            std::fs::write(p, b"x").unwrap();
        }
        let ops = [&p_proj, &p_temp, &p_home]
            .iter()
            .map(|p| FileOp {
                path: (*p).clone(),
                op: FileOpKind::Write,
                time_ms: now_ms(),
                tool: "test".into(),
                confidence: OpConfidence::Explicit,
            })
            .collect();
        let trace = trace_now(ops);
        let before = Baseline::capture(&ws, WalkLimits { max_entries: 1000, deadline_ms: now_ms() + 5000 }, None);
        let req =
            scan_req(&ws, vec![Category::Project, Category::Temp, Category::Home], Some(&trace), Some(&before), None);
        let report = run_scan(&ctx, &req, &Config::default()).unwrap();
        let paths = candidate_paths(&report);
        assert!(paths.contains(&p_proj), "{paths:?}");
        assert!(!paths.contains(&p_temp), "{paths:?}");
        assert!(!paths.contains(&p_home), "{paths:?}");
    }
}
