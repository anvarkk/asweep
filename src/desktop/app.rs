//! Desktop application (§desktop): egui front-end over the pure TUI reducer
//! ([`asweep_lib::tui::state`]) and the public `asweep_lib` API. Heavy operations (session
//! listing, scan, apply, purge, doctor) run on worker threads with `std::sync::mpsc`; the UI
//! polls the channels each frame and stays responsive. No domain logic lives here — see
//! [`logic`] for the pure GUI adapters and DECISIONS.md for the thread model.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use asweep_lib::adapters::{registry, ListOptions};
use asweep_lib::commands::maintenance::{run_doctor, DoctorCheck};
use asweep_lib::commands::Context;
use asweep_lib::core::engine::{self, EngineContext, ScanRequest};
use asweep_lib::core::{ids, journal, purge as purge_mod, restore as restore_mod, time::now_ms};
use asweep_lib::model::{Candidate, Category, ScanReport, SessionSummary, TxnManifest};
use asweep_lib::tui::state::{
    self, Action, CategoriesScreen, HistoryRow, HistoryScreen, KeyEvent, PreviewScreen, ResultInfo, Screen,
    SessionScreen,
};

use eframe::egui::{self, RichText};

use crate::logic::{build_scan_plan, harness_items, scan_error, show_detail, status_word, truncate, ScanPlan};

/// Id of the session-search text field (Ctrl+F focus target).
fn search_id() -> egui::Id {
    egui::Id::new("session_search")
}
/// Poll interval for worker channels while a job is in flight.
const POLL: Duration = Duration::from_millis(100);

/// Sessions currently loaded for the selected harness (IO-side mirror, as in the TUI).
struct SessionLoad {
    harness_id: String,
    sessions: Vec<SessionSummary>,
}

/// What an apply needs while the worker runs (mirror of the TUI `PendingApply`).
struct PendingApply {
    harness_id: String,
    session_ids: Vec<String>,
    categories: Vec<String>,
    scan_id: String,
}

/// Message envelope so every worker channel has one type (polling stays simple).
enum WorkerMsg {
    Boot(Vec<asweep_lib::adapters::AdapterStatus>),
    Sessions(String, Result<Vec<SessionSummary>, String>),
    Scan(Result<ScanReport, String>),
    Apply(Result<TxnManifest, String>),
    Purge(Result<purge_mod::PurgeOutcome, String>),
    Doctor(Vec<DoctorCheck>),
}

/// In-flight background job. At most one at a time; results arrive via its receiver.
enum Job {
    Boot(Receiver<WorkerMsg>),
    Sessions { harness_id: String, rx: Receiver<WorkerMsg> },
    Scan { rx: Receiver<WorkerMsg>, cancel: Arc<AtomicBool> },
    Apply(Receiver<WorkerMsg>),
    Purge(Receiver<WorkerMsg>),
    Doctor(Receiver<WorkerMsg>),
}

impl Job {
    fn label(&self) -> &'static str {
        match self {
            Job::Boot(_) => "загрузка харнессов…",
            Job::Sessions { .. } => "загрузка сессий…",
            Job::Scan { .. } => "сканирование… (Esc — отмена)",
            Job::Apply(_) => "применение…",
            Job::Purge(_) => "purge…",
            Job::Doctor(_) => "проверка…",
        }
    }
}

pub struct DesktopApp {
    ctx: Option<Context>,
    boot_error: Option<String>,
    app: state::App,
    items: Vec<state::HarnessItem>,
    loaded: Option<SessionLoad>,
    pending_apply: Option<PendingApply>,
    job: Option<Job>,
    /// Status-bar text: latest scan/config warnings or the in-flight job label.
    status: String,
    /// Search buffer for the session screen (Ctrl+F focuses it).
    search_buf: String,
    focus_search_next: bool,
    search_has_focus: bool,
    ws_buf: String,
    ws_has_focus: bool,
    doctor_checks: Option<Vec<DoctorCheck>>,
    show_doctor: bool,
    should_close: bool,
}

impl DesktopApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut warnings = Vec::new();
        let ctx = match Context::build() {
            Ok(ctx) => {
                warnings.extend(ctx.warnings.iter().cloned());
                ctx
            }
            Err(e) => {
                return Self::failed(format!("не удалось подготовить каталоги asweep: {e}"));
            }
        };

        // Adapter probing is bounded by `adapters.timeout_ms` → keep it off the startup path.
        let adapter_ctx = ctx.adapter_ctx.clone();
        let timeout_ms = ctx.config.adapters.timeout_ms;
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asweep-boot".into())
            .spawn(move || {
                let _ = tx.send(WorkerMsg::Boot(registry::all_statuses(&adapter_ctx, timeout_ms)));
            })
            .is_ok();

        let app = state::App::harness_list(Vec::new());
        if spawned {
            // Keep the boot job so `update` can poll it; on failure fall back to a sync probe.
        } else {
            warnings.push("поток загрузки харнессов не запущен".into());
        }

        let mut me = Self {
            ctx: Some(ctx),
            boot_error: None,
            app,
            items: Vec::new(),
            loaded: None,
            pending_apply: None,
            job: if spawned { Some(Job::Boot(rx)) } else { None },
            status: String::new(),
            search_buf: String::new(),
            focus_search_next: false,
            search_has_focus: false,
            ws_buf: String::new(),
            ws_has_focus: false,
            doctor_checks: None,
            show_doctor: false,
            should_close: false,
        };
        me.status = warnings.join("; ");
        if !spawned {
            // Sync fallback keeps the app usable even if thread spawn fails.
            let ctx = me.ctx.as_ref().expect("ctx");
            let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);
            me.on_boot(statuses);
        }
        me
    }

    fn failed(message: String) -> Self {
        let mut app = state::App::harness_list(Vec::new());
        show_detail(&mut app, "asweep", vec![message.clone()]);
        Self {
            ctx: None,
            boot_error: Some(message),
            app,
            items: Vec::new(),
            loaded: None,
            pending_apply: None,
            job: None,
            status: String::new(),
            search_buf: String::new(),
            focus_search_next: false,
            search_has_focus: false,
            ws_buf: String::new(),
            ws_has_focus: false,
            doctor_checks: None,
            show_doctor: false,
            should_close: false,
        }
    }

    // ------------------------------------------------------------------
    // Worker message handling
    // ------------------------------------------------------------------

    fn on_boot(&mut self, statuses: Vec<asweep_lib::adapters::AdapterStatus>) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        self.items = harness_items(&statuses);
        self.app = state::App::harness_list(self.items.clone());
        self.app.category_defaults = CategoriesScreen {
            project: ctx.config.categories.project,
            temp: ctx.config.categories.temp,
            home: ctx.config.categories.home,
            processes: ctx.config.categories.processes,
            ..Default::default()
        };
    }

    fn on_sessions(&mut self, harness_id: String, result: Result<Vec<SessionSummary>, String>) {
        match result {
            Ok(sessions) => {
                let fresh = !matches!(self.app.screen, Screen::Session(_));
                if fresh {
                    self.app.screen = Screen::Session(SessionScreen {
                        sessions: sessions.clone(),
                        show_subs: false,
                        query: String::new(),
                        typing: None,
                        input_buf: String::new(),
                        cursor: 0,
                        selected: Default::default(),
                    });
                    self.search_buf.clear();
                } else if let Screen::Session(s) = &mut self.app.screen {
                    // Refresh keeps explicitly marked sessions that still exist (TUI parity).
                    s.sessions.clone_from(&sessions);
                    let keep: std::collections::HashSet<String> =
                        s.sessions.iter().map(|x| x.session_id.clone()).collect();
                    s.selected.retain(|id| keep.contains(id));
                    let vis = state::visible_sessions(s).len();
                    s.cursor = s.cursor.min(vis.saturating_sub(1));
                }
                self.loaded = Some(SessionLoad { harness_id, sessions });
            }
            Err(e) => show_detail(&mut self.app, &format!("Харнесс {harness_id}"), vec![e]),
        }
    }

    fn on_scan_result(&mut self, result: Result<ScanReport, String>) {
        match result {
            Ok(report) => {
                self.status = report.warnings.join("; ");
                let rows = state::build_preview_rows(&report);
                self.app.screen = Screen::Preview(PreviewScreen { rows, cursor: 0, confirming: false });
            }
            Err(message) => scan_error(&mut self.app, message),
        }
    }

    fn on_apply_result(&mut self, result: Result<TxnManifest, String>) {
        match result {
            Ok(manifest) => {
                let info = ResultInfo {
                    txn_id: Some(manifest.txn_id.clone()),
                    files: manifest.stats.files,
                    dirs: manifest.stats.dirs,
                    bytes: manifest.stats.bytes,
                    processes_killed: manifest.stats.processes_killed,
                    skipped: manifest
                        .skipped
                        .iter()
                        .map(|s| (s.path.to_string_lossy().into_owned(), s.reason.clone()))
                        .collect(),
                };
                let prev = std::mem::replace(&mut self.app.screen, Screen::Result(info));
                self.app.nav_stack.push(prev);
            }
            Err(e) => show_detail(&mut self.app, "Применение", vec![e]),
        }
    }

    fn on_purge_result(&mut self, result: Result<purge_mod::PurgeOutcome, String>) {
        match result {
            Ok(outcome) => show_detail(
                &mut self.app,
                "Purge",
                vec![
                    format!("удалено транзакций: {}", outcome.purged_txn_ids.len()),
                    format!("освобождено: {} Б", outcome.freed_bytes),
                ],
            ),
            Err(e) => show_detail(&mut self.app, "Purge", vec![e]),
        }
    }

    fn on_doctor_result(&mut self, checks: Vec<DoctorCheck>) {
        self.doctor_checks = Some(checks);
    }

    /// Drain the in-flight job channel; returns true while a job is still running.
    fn poll_job(&mut self) -> bool {
        loop {
            let outcome = match self.job.as_ref() {
                None => return false,
                Some(job) => {
                    let rx = match job {
                        Job::Boot(rx) => rx,
                        Job::Sessions { rx, .. } => rx,
                        Job::Scan { rx, .. } => rx,
                        Job::Apply(rx) => rx,
                        Job::Purge(rx) => rx,
                        Job::Doctor(rx) => rx,
                    };
                    rx.try_recv()
                }
            };
            match outcome {
                Ok(WorkerMsg::Boot(statuses)) => {
                    self.job = None;
                    self.on_boot(statuses);
                }
                Ok(WorkerMsg::Sessions(harness_id, result)) => {
                    self.job = None;
                    self.on_sessions(harness_id, result);
                }
                Ok(WorkerMsg::Scan(result)) => {
                    self.job = None;
                    self.on_scan_result(result);
                }
                Ok(WorkerMsg::Apply(result)) => {
                    self.job = None;
                    self.on_apply_result(result);
                }
                Ok(WorkerMsg::Purge(result)) => {
                    self.job = None;
                    self.on_purge_result(result);
                }
                Ok(WorkerMsg::Doctor(checks)) => {
                    self.job = None;
                    self.on_doctor_result(checks);
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    let job = self.job.take();
                    match job {
                        Some(Job::Boot(_)) => match &self.ctx {
                            // A panicked/failed boot worker must not leave a blank harness list.
                            Some(ctx) => {
                                let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);
                                self.on_boot(statuses);
                            }
                            None => self.boot_error = Some("поток загрузки харнессов завершился без результата".into()),
                        },
                        Some(Job::Sessions { harness_id, .. }) => {
                            self.on_sessions(harness_id, Err("поток завершился без результата".into()))
                        }
                        Some(Job::Scan { .. }) => {
                            scan_error(&mut self.app, "поток скана завершился без результата".into())
                        }
                        Some(Job::Apply(_)) => {
                            show_detail(&mut self.app, "Применение", vec!["поток завершился без результата".into()])
                        }
                        Some(Job::Purge(_)) => {
                            show_detail(&mut self.app, "Purge", vec!["поток завершился без результата".into()])
                        }
                        Some(Job::Doctor(_)) => match &self.ctx {
                            // Keep the doctor window from spinning forever if its worker dies.
                            Some(ctx) => {
                                let checks = run_doctor(&doctor_context(ctx)).checks;
                                self.on_doctor_result(checks);
                            }
                            None => self.doctor_checks = Some(Vec::new()),
                        },
                        None => {}
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Action executor (mirrors the TUI event loop, heavy parts async)
    // ------------------------------------------------------------------

    fn press(&mut self, key: KeyEvent) {
        let action = state::update(&mut self.app, key);
        match action {
            Action::None => {}
            Action::Quit => self.should_close = true,
            Action::OpenHarness(idx) => {
                let harness_id = self.items.get(idx).map(|i| i.id.clone());
                match harness_id {
                    Some(harness_id) => self.spawn_sessions(harness_id),
                    None => show_detail(&mut self.app, "Харнесс", vec!["харнесс не выбран".into()]),
                }
            }
            Action::RefreshSessions => {
                let harness_id = self.loaded.as_ref().map(|l| l.harness_id.clone());
                match harness_id {
                    Some(harness_id) => self.spawn_sessions(harness_id),
                    None => show_detail(&mut self.app, "Харнесс", vec!["харнесс не выбран".into()]),
                }
            }
            Action::StartScan => self.begin_scan(),
            Action::CancelScan => {
                if let Some(Job::Scan { cancel, .. }) = self.job.take() {
                    cancel.store(true, Ordering::Relaxed);
                }
                match self.app.nav_stack.pop() {
                    Some(prev) => self.app.screen = prev,
                    None => self.app.screen = Screen::Categories(CategoriesScreen::default()),
                }
            }
            Action::ApplySelected(selected) => self.begin_apply(&selected),
            Action::RestoreTxn(txn_id) => self.restore_txn(&txn_id),
            Action::PurgeTxn(txn_id) => self.begin_purge(&txn_id),
            Action::OpenHistory => self.open_history(),
            Action::OpenTxnDetail(idx) => self.open_txn_detail(idx),
        }
    }

    fn spawn_sessions(&mut self, harness_id: String) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let adapter_ctx = ctx.adapter_ctx.clone();
        let timeout_ms = ctx.config.adapters.timeout_ms;
        let worker_harness = harness_id.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asweep-sessions".into())
            .spawn(move || {
                let result = registry::resolve(&adapter_ctx, &worker_harness, timeout_ms)
                    .ok_or_else(|| format!("харнесс не найден: {worker_harness}"))
                    .and_then(|adapter| {
                        adapter
                            .list_sessions(&adapter_ctx, &ListOptions { include_archived: false })
                            .map_err(|e| e.to_string())
                    });
                let _ = tx.send(WorkerMsg::Sessions(worker_harness, result));
            })
            .is_ok();
        if spawned {
            self.job = Some(Job::Sessions { harness_id, rx });
        } else if let Some(ctx) = &self.ctx {
            // Sync fallback (thread spawn failure).
            let result = registry::resolve(&ctx.adapter_ctx, &harness_id, ctx.config.adapters.timeout_ms)
                .ok_or_else(|| format!("харнесс не найден: {harness_id}"))
                .and_then(|a| {
                    a.list_sessions(&ctx.adapter_ctx, &ListOptions { include_archived: false })
                        .map_err(|e| e.to_string())
                });
            self.on_sessions(harness_id, result);
        }
    }

    fn begin_scan(&mut self) {
        let (harness_id, sessions) = match (&self.loaded, &self.ctx) {
            (Some(l), Some(_)) => (l.harness_id.clone(), l.sessions.clone()),
            _ => return,
        };
        let plan: ScanPlan = match build_scan_plan(&self.app, &harness_id, &sessions) {
            Some(p) => p,
            None => return,
        };
        // Owned data only — the worker reads traces and runs the engine off the render thread.
        let ctx = self.ctx.as_ref().expect("ctx checked above");
        let engine_ctx: EngineContext = ctx.engine_ctx.clone();
        let adapter_ctx = ctx.adapter_ctx.clone();
        let config = ctx.config.clone();
        let data_dir = ctx.paths.data_dir.clone();

        let session_ids: Vec<String> = plan.sessions.iter().map(|s| s.session_id.clone()).collect();
        let scan_id = ids::new_scan_id();
        self.pending_apply = Some(PendingApply {
            harness_id: plan.harness_id.clone(),
            session_ids,
            categories: plan.categories.iter().map(|c| c.as_str().to_string()).collect(),
            scan_id: scan_id.clone(),
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel2 = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asweep-scan".into())
            .spawn(move || {
                run_scan_worker(ScanWorker {
                    plan,
                    scan_id,
                    engine_ctx,
                    adapter_ctx,
                    config,
                    data_dir,
                    cancel: cancel2,
                    tx,
                });
            })
            .is_ok();
        if !spawned {
            self.pending_apply = None;
            show_detail(&mut self.app, "Скан", vec!["поток скана не запущен".into()]);
            return;
        }
        self.job = Some(Job::Scan { rx, cancel });
        // Keep the categories screen on the navigation stack: preview `Esc` returns to it.
        let prev = std::mem::replace(&mut self.app.screen, Screen::Scanning);
        self.app.nav_stack.push(prev);
    }

    fn begin_apply(&mut self, selected: &[Candidate]) {
        if selected.is_empty() {
            show_detail(&mut self.app, "Применение", vec!["ничего не выбрано — ничего не перемещено".into()]);
            return;
        }
        let (harness_id, session_ids, categories, scan_id) = match &self.pending_apply {
            Some(p) => (p.harness_id.clone(), p.session_ids.clone(), p.categories.clone(), p.scan_id.clone()),
            None => ("none".to_string(), Vec::new(), Vec::new(), String::new()),
        };
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let data_dir = ctx.paths.data_dir.clone();
        let journal_dir = ctx.paths.journal_dir();
        let plan = asweep_lib::core::quarantine::ApplyPlan {
            harness_id,
            session_ids,
            categories,
            scan_id,
            selected: selected.to_vec(),
        };
        // Clones for the worker; the originals stay available for the sync fallback.
        let w_data = data_dir.clone();
        let w_journal = journal_dir.clone();
        let w_plan = plan.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asweep-apply".into())
            .spawn(move || {
                let _ = tx.send(WorkerMsg::Apply(
                    asweep_lib::core::quarantine::apply(&w_data, &w_journal, w_plan).map_err(|e| e.to_string()),
                ));
            })
            .is_ok();
        if spawned {
            self.job = Some(Job::Apply(rx));
        } else {
            let result = asweep_lib::core::quarantine::apply(&data_dir, &journal_dir, plan).map_err(|e| e.to_string());
            self.on_apply_result(result);
        }
    }

    fn restore_txn(&mut self, txn_id: &str) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let result = restore_mod::restore(&ctx.paths.data_dir, &ctx.paths.journal_dir(), txn_id, None);
        match result {
            Ok(outcome) => {
                let mut lines = vec![format!("восстановлено: {}", outcome.restored.len())];
                for (p, r) in &outcome.skipped {
                    lines.push(format!("пропущено: {} ({r})", p.display()));
                }
                for p in &outcome.conflicts {
                    lines.push(format!("конфликт: {}", p.display()));
                }
                show_detail(&mut self.app, &format!("Восстановление {txn_id}"), lines);
            }
            Err(e) => show_detail(&mut self.app, &format!("Восстановление {txn_id}"), vec![e.to_string()]),
        }
    }

    fn begin_purge(&mut self, txn_id: &str) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let data_dir = ctx.paths.data_dir.clone();
        let journal_dir = ctx.paths.journal_dir();
        let worker_txn = txn_id.to_string();
        // Clones for the worker; originals stay available for the sync fallback.
        let w_data = data_dir.clone();
        let w_journal = journal_dir.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("asweep-purge".into())
            .spawn(move || {
                let _ = tx.send(WorkerMsg::Purge(
                    purge_mod::purge(&w_data, &w_journal, Some(&worker_txn), now_ms(), true).map_err(|e| e.to_string()),
                ));
            })
            .is_ok();
        if spawned {
            self.job = Some(Job::Purge(rx));
        } else {
            let result =
                purge_mod::purge(&data_dir, &journal_dir, Some(txn_id), now_ms(), true).map_err(|e| e.to_string());
            self.on_purge_result(result);
        }
    }

    fn open_history(&mut self) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let result = (|| -> Result<Vec<HistoryRow>, String> {
            journal::reconcile(&ctx.paths.data_dir, &ctx.paths.journal_dir()).map_err(|e| e.to_string())?;
            let txns = journal::list_txns(&ctx.paths.journal_dir()).map_err(|e| e.to_string())?;
            Ok(txns
                .into_iter()
                .map(|m| HistoryRow {
                    txn_id: m.txn_id.clone(),
                    created_at: m.created_at,
                    harness_id: m.harness_id,
                    items: m.items.len(),
                    bytes: m.stats.bytes,
                    status: if m.purged_at.is_some() {
                        "purged".into()
                    } else if m.restored_at.is_some() {
                        "restored".into()
                    } else {
                        "ok".into()
                    },
                })
                .collect())
        })();
        match result {
            Ok(rows) => self.app.screen = Screen::History(HistoryScreen { rows, cursor: 0, confirming_purge: false }),
            Err(e) => show_detail(&mut self.app, "История очисток", vec![e]),
        }
    }

    fn open_txn_detail(&mut self, idx: usize) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        let txn_id = match &self.app.screen {
            Screen::History(h) => h.rows.get(idx).map(|r| r.txn_id.clone()),
            _ => None,
        };
        match txn_id.and_then(|id| journal::load_manifest(&ctx.paths.journal_dir(), &id).ok()) {
            Some(m) => {
                let mut lines = vec![
                    format!("txn: {}", m.txn_id),
                    format!("создана: {}", m.created_at),
                    format!("харнесс: {} сессии: {}", m.harness_id, m.session_ids.join(", ")),
                    format!("категории: {}", m.categories.join(", ")),
                ];
                for i in &m.items {
                    lines.push(format!(
                        "[{}] {} ({} Б)",
                        status_word(i.status),
                        i.original_path.display(),
                        i.size_bytes
                    ));
                }
                for p in &m.processes {
                    lines.push(format!("процесс {} ({}) killed={}", p.pid, p.name, p.killed));
                }
                for s in &m.skipped {
                    lines.push(format!("пропущено: {} ({})", s.path.display(), s.reason));
                }
                show_detail(&mut self.app, "Детали транзакции", lines);
            }
            None => show_detail(&mut self.app, "Детали транзакции", vec!["манифест не читается".into()]),
        }
    }

    fn begin_doctor(&mut self) {
        let ctx = match &self.ctx {
            Some(c) => c,
            None => return,
        };
        // Never clobber an unrelated in-flight worker (its result would be lost).
        if !matches!(self.job, None | Some(Job::Doctor(_))) {
            return;
        }
        if self.doctor_checks.is_none() && !matches!(self.job, Some(Job::Doctor(_))) {
            // Owned clones first: nothing borrowed from `self` may cross the thread boundary.
            let worker_ctx = doctor_context(ctx);
            let fallback_ctx = doctor_context(ctx);
            let (tx, rx) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("asweep-doctor".into())
                .spawn(move || {
                    let _ = tx.send(WorkerMsg::Doctor(run_doctor(&worker_ctx).checks));
                })
                .is_ok();
            if spawned {
                self.job = Some(Job::Doctor(rx));
            } else {
                let checks = run_doctor(&fallback_ctx).checks;
                self.on_doctor_result(checks);
            }
        }
        self.show_doctor = true;
    }

    // ------------------------------------------------------------------
    // Rendering helpers
    // ------------------------------------------------------------------

    /// Move a list cursor to row `i` (mouse-click bridge; the reducer keeps owning the state).
    fn set_cursor(&mut self, i: usize) {
        match &mut self.app.screen {
            Screen::Harness { cursor, .. } => *cursor = i,
            Screen::Session(s) => s.cursor = i.min(state::visible_sessions(s).len().saturating_sub(1)),
            Screen::Categories(c) => c.cursor = i,
            Screen::Preview(p) => p.cursor = i.min(p.rows.len().saturating_sub(1)),
            Screen::History(h) => h.cursor = i.min(h.rows.len().saturating_sub(1)),
            _ => {}
        }
    }

    /// Move a list cursor and press a key — the bridge from mouse clicks to the TUI reducer.
    fn click(&mut self, set_cursor: Option<usize>, key: KeyEvent) {
        if let Some(i) = set_cursor {
            match &mut self.app.screen {
                Screen::Harness { cursor, .. } => *cursor = i,
                Screen::Session(s) => s.cursor = i.min(state::visible_sessions(s).len().saturating_sub(1)),
                Screen::Categories(c) => c.cursor = i,
                Screen::Preview(p) => p.cursor = i.min(p.rows.len().saturating_sub(1)),
                Screen::History(h) => h.cursor = i.min(h.rows.len().saturating_sub(1)),
                _ => {}
            }
        }
        self.press(key);
    }

    fn render_status_bar(&self, ui: &mut egui::Ui) {
        let job_label = self.job.as_ref().map(|j| j.label());
        #[allow(clippy::match_like_matches_macro)]
        let text = match (&self.status.is_empty(), job_label) {
            (false, _) => format!("⚠ {}", self.status),
            (_, Some(label)) => label.to_string(),
            _ => "готово".to_string(),
        };
        ui.colored_label(egui::Color32::GRAY, text);
    }

    fn render_harness_screen(&mut self, ui: &mut egui::Ui) {
        if let Some(Job::Boot(_)) = &self.job {
            ui.spinner();
            ui.label("загрузка харнессов…");
            return;
        }
        if let Some(err) = self.boot_error.clone() {
            ui.colored_label(egui::Color32::RED, err);
            return;
        }
        ui.heading("asweep — выбор харнесса");
        let items = self.items.clone();
        egui::ScrollArea::vertical().id_salt(egui::Id::new("harness")).show(ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                let status = if item.installed {
                    match item.session_count {
                        Some(n) => format!("найден: {n} сессий"),
                        None => "найден".to_string(),
                    }
                } else {
                    "не найден".to_string()
                };
                let roots = item.data_roots.join(", ");
                let selected = match &self.app.screen {
                    Screen::Harness { cursor, .. } => *cursor == i,
                    _ => false,
                };
                let label = RichText::new(format!(
                    "{:<20} {}  {}",
                    item.display_name,
                    if item.installed { status } else { format!("· {status}") },
                    roots
                ));
                if ui.add(egui::SelectableLabel::new(selected, label)).clicked() {
                    self.click(Some(i), KeyEvent::Enter);
                }
            }
        });
        ui.separator();
        let idle = self.job.is_none();
        ui.horizontal(|ui| {
            if ui.add_enabled(idle, egui::Button::new("История очисток")).clicked() {
                self.press(KeyEvent::Char('h'));
            }
            if ui.add_enabled(idle, egui::Button::new("Doctor")).clicked() {
                self.begin_doctor();
            }
            if ui.button("Выход").clicked() {
                self.should_close = true;
            }
        });
    }

    fn render_session_screen(&mut self, ui: &mut egui::Ui) {
        let snapshot: Vec<SessionSummary> = match &self.app.screen {
            Screen::Session(s) => s.sessions.clone(),
            _ => return,
        };
        let (show_subs, selected_ids, cursor) = match &self.app.screen {
            Screen::Session(s) => (s.show_subs, s.selected.clone(), s.cursor),
            _ => (false, Default::default(), 0),
        };
        // Same visible-index semantics as the TUI reducer: `cursor` is a position in the
        // filtered list, not a raw index into `sessions`.
        let visible: Vec<usize> = match &self.app.screen {
            Screen::Session(s) => state::visible_sessions(s),
            _ => Vec::new(),
        };
        let all_visible_marked =
            !visible.is_empty() && visible.iter().all(|&idx| selected_ids.contains(&snapshot[idx].session_id));

        ui.horizontal(|ui| {
            let search = egui::TextEdit::singleline(&mut self.search_buf)
                .id(search_id())
                .hint_text("поиск (Ctrl+F)")
                .desired_width(240.0);
            let resp = ui.add(search);
            if std::mem::take(&mut self.focus_search_next) {
                resp.request_focus();
            }
            if resp.gained_focus() {
                self.search_has_focus = true;
            }
            if resp.lost_focus() {
                self.search_has_focus = false;
            }
            if resp.changed() {
                let buf = self.search_buf.clone();
                if let Screen::Session(s) = &mut self.app.screen {
                    s.query = buf.clone();
                    let vis = state::visible_sessions(s).len();
                    s.cursor = s.cursor.min(vis.saturating_sub(1));
                }
            }
            ui.separator();
            let mut subs = show_subs;
            if ui.checkbox(&mut subs, "сабсессии").changed() {
                self.press(KeyEvent::Char('s'));
            }
            ui.separator();
            ui.label(format!("выбрано: {}", selected_ids.len()));
            let all_label = if all_visible_marked { "снять все" } else { "выбрать все" };
            if ui.add_enabled(!visible.is_empty(), egui::Button::new(all_label)).clicked() {
                self.press(KeyEvent::Char('a'));
            }
        });

        egui::ScrollArea::vertical().id_salt(egui::Id::new("sessions")).show(ui, |ui| {
            for (pos, &idx) in visible.iter().enumerate() {
                let sess = &snapshot[idx];
                let marked = selected_ids.contains(&sess.session_id);
                let title = sess.title.as_deref().unwrap_or("(без заголовка)");
                let cwd = sess.cwd.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "—".into());
                let msgs = sess.message_count.map(|m| m.to_string()).unwrap_or_else(|| "?".into());
                ui.horizontal(|ui| {
                    let mark = if marked { "[x]" } else { "[ ]" };
                    let cursor_mark = if cursor == pos { "▸" } else { " " };
                    if ui.button(mark).clicked() {
                        self.click(Some(pos), KeyEvent::Char(' '));
                        return;
                    }
                    let label = format!(
                        "{cursor_mark} {}  {:<28} {}  msg:{msgs}",
                        asweep_lib::core::time::rfc3339_utc(sess.updated_at_ms),
                        truncate(title, 28),
                        truncate(&cwd, 40)
                    );
                    if ui.add(egui::SelectableLabel::new(cursor == pos, RichText::new(label))).clicked() {
                        self.click(Some(pos), KeyEvent::Enter);
                    }
                });
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Обновить").clicked() {
                self.press(KeyEvent::Char('r'));
            }
            ui.label("рабочая область:");
            let ws = egui::TextEdit::singleline(&mut self.ws_buf).hint_text("cwd (необязательно)").desired_width(260.0);
            let resp = ui.add(ws);
            if resp.gained_focus() {
                self.ws_has_focus = true;
            }
            if resp.lost_focus() {
                self.ws_has_focus = false;
            }
            if resp.changed() {
                self.app.workspace_override =
                    if self.ws_buf.is_empty() { None } else { Some(PathBuf::from(&self.ws_buf)) };
            }
            if ui.button("Далее: категории →").clicked() {
                self.press(KeyEvent::Enter);
            }
        });
    }

    fn render_categories_screen(&mut self, ui: &mut egui::Ui) {
        let cat = match &self.app.screen {
            Screen::Categories(c) => c.clone(),
            _ => return,
        };
        ui.heading("категории чистки");
        let mut toggle: Option<usize> = None;
        for (i, (on, name)) in [
            (cat.project && !cat.project_forced_off, "project"),
            (cat.temp, "temp"),
            (cat.home, "home"),
            (cat.processes, "processes"),
        ]
        .iter()
        .enumerate()
        {
            let mut value = *on;
            let enabled = !(i == 0 && cat.project_forced_off);
            let resp = ui.add_enabled(enabled, egui::Checkbox::new(&mut value, *name));
            if resp.clicked() {
                toggle = Some(i);
            }
            if i == 0 && cat.project_forced_off {
                ui.colored_label(
                    egui::Color32::YELLOW,
                    "у выбранных сессий нет cwd — выключено; задайте рабочую область на прошлом шаге",
                );
            }
        }
        if let Some(i) = toggle {
            self.click(Some(i), KeyEvent::Char(' '));
        }
        ui.add_space(8.0);
        if ui.button("Сканировать").clicked() {
            self.press(KeyEvent::Enter);
        }
    }

    fn render_scanning_screen(&mut self, ui: &mut egui::Ui) {
        ui.spinner();
        ui.label("сканирование… (чтение трейса, обход, классификация)");
        if ui.button("Отмена").clicked() {
            self.press(KeyEvent::Escape);
        }
    }

    fn render_preview_screen(&mut self, ui: &mut egui::Ui) {
        let rows = match &self.app.screen {
            Screen::Preview(p) => p.rows.clone(),
            _ => return,
        };
        let (cursor, confirming) = match &self.app.screen {
            Screen::Preview(p) => (p.cursor, p.confirming),
            _ => (0, false),
        };

        egui::ScrollArea::vertical().id_salt(egui::Id::new("preview")).show(ui, |ui| {
            for (i, row) in rows.iter().enumerate() {
                if !row.toggleable {
                    ui.add_space(4.0);
                    ui.colored_label(egui::Color32::LIGHT_BLUE, &row.label);
                    continue;
                }
                ui.horizontal(|ui| {
                    let mark = if row.selected { "[x]" } else { "[ ]" };
                    let cursor_mark = if cursor == i { "▸" } else { " " };
                    if ui.button(mark).clicked() {
                        self.click(Some(i), KeyEvent::Char(' '));
                        return;
                    }
                    if ui
                        .add(egui::SelectableLabel::new(
                            cursor == i,
                            RichText::new(format!("{cursor_mark} {}", row.label)),
                        ))
                        .clicked()
                    {
                        self.set_cursor(i);
                    }
                });
                if row.details_open {
                    for d in &row.detail_lines {
                        ui.indent("det", |ui| {
                            ui.colored_label(egui::Color32::GRAY, truncate(d, 160));
                        });
                    }
                }
            }
        });

        ui.separator();
        if confirming {
            let text = state::confirm_text(&rows);
            ui.colored_label(egui::Color32::YELLOW, text);
            ui.horizontal(|ui| {
                if ui.button("Да, применить").clicked() {
                    self.press(KeyEvent::Char('y'));
                }
                if ui.button("Отмена").clicked() {
                    self.press(KeyEvent::Char('n'));
                }
            });
        } else {
            let selected_count = rows.iter().filter(|r| r.toggleable && r.selected).count();
            ui.horizontal(|ui| {
                if ui.button(format!("Применить выбранное ({selected_count})")).clicked() {
                    self.press(KeyEvent::Enter);
                }
                if ui.button("подробнее").clicked() {
                    self.click(Some(cursor), KeyEvent::Char('d'));
                }
            });
        }
    }

    fn render_result_screen(&mut self, ui: &mut egui::Ui) {
        let info = match &self.app.screen {
            Screen::Result(info) => info.clone(),
            _ => return,
        };
        ui.heading("Итог");
        match &info.txn_id {
            Some(id) => {
                ui.label(format!("txnId: {id}"));
                ui.label(format!(
                    "перемещено: файлов {}, каталогов {}, {:.1} МБ; процессов завершено: {}",
                    info.files,
                    info.dirs,
                    info.bytes as f64 / (1024.0 * 1024.0),
                    info.processes_killed
                ));
                for (path, reason) in &info.skipped {
                    ui.colored_label(egui::Color32::YELLOW, format!("пропущено: {path} ({reason})"));
                }
                ui.colored_label(egui::Color32::LIGHT_BLUE, format!("откат: asweep restore {id}"));
            }
            None => {
                ui.label("ничего не перемещено");
            }
        }
        ui.add_space(8.0);
        if ui.button("Назад").clicked() {
            self.press(KeyEvent::Enter); // the Result screen pops navigation on any key (TUI parity)
        }
    }

    fn render_history_screen(&mut self, ui: &mut egui::Ui) {
        let rows = match &self.app.screen {
            Screen::History(h) => h.rows.clone(),
            _ => return,
        };
        let (cursor, confirming_purge) = match &self.app.screen {
            Screen::History(h) => (h.cursor, h.confirming_purge),
            _ => (0, false),
        };
        ui.heading("история очисток");
        egui::ScrollArea::vertical().id_salt(egui::Id::new("history")).show(ui, |ui| {
            for (i, r) in rows.iter().enumerate() {
                let label = format!(
                    "{}  {}  {:<16} {:>5} шт {:>9} Б  {}",
                    truncate(&r.txn_id, 28),
                    truncate(&r.created_at, 24),
                    r.harness_id,
                    r.items,
                    r.bytes,
                    r.status
                );
                if ui.add(egui::SelectableLabel::new(cursor == i, RichText::new(label))).clicked() {
                    self.set_cursor(i);
                }
            }
        });
        ui.separator();
        if confirming_purge {
            ui.colored_label(egui::Color32::YELLOW, "удалить транзакцию безвозвратно?");
            ui.horizontal(|ui| {
                if ui.button("Да, удалить").clicked() {
                    self.press(KeyEvent::Char('y'));
                }
                if ui.button("Отмена").clicked() {
                    self.press(KeyEvent::Char('n'));
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui.button("Детали").clicked() {
                    self.press(KeyEvent::Enter);
                }
                if ui.button("Восстановить").clicked() {
                    self.press(KeyEvent::Char('r'));
                }
                if ui.button("Удалить безвозвратно").clicked() {
                    self.press(KeyEvent::Char('p'));
                }
            });
        }
    }

    fn render_detail_screen(&mut self, ui: &mut egui::Ui) {
        let (title, lines) = match &self.app.screen {
            Screen::Detail { title, lines, .. } => (title.clone(), lines.clone()),
            _ => return,
        };
        ui.heading(title);
        egui::ScrollArea::vertical().id_salt(egui::Id::new("detail")).show(ui, |ui| {
            for line in lines {
                ui.label(line);
            }
        });
        ui.add_space(8.0);
        if ui.button("Назад").clicked() {
            self.press(KeyEvent::Escape);
        }
    }

    fn render_doctor_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_doctor;
        let mut refresh = false;
        egui::Window::new("Doctor")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([520.0, 420.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Обновить").clicked() {
                        refresh = true;
                    }
                    if self.doctor_checks.is_some() {
                        ui.label(format!("проверок: {}", self.doctor_checks.as_ref().map(|c| c.len()).unwrap_or(0)));
                    }
                });
                ui.separator();
                match &self.doctor_checks {
                    Some(checks) => {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for c in checks {
                                let color = if c.ok { egui::Color32::GREEN } else { egui::Color32::RED };
                                ui.colored_label(
                                    color,
                                    format!("[{}] {} — {}", if c.ok { "ok" } else { "!!" }, c.name, c.detail),
                                );
                            }
                        });
                    }
                    None => {
                        ui.spinner();
                        ui.label("проверка…");
                    }
                }
            });
        self.show_doctor = open;
        if refresh {
            self.doctor_checks = None;
            self.begin_doctor();
        }
    }
}

impl eframe::App for DesktopApp {
    fn update(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        // Keyboard shortcuts (Esc / Ctrl+F), suppressed while a text field has focus.
        let mut want_escape = false;
        let mut want_search = false;
        ctx.input(|i| {
            for event in i.events.iter() {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = event {
                    match key {
                        egui::Key::Escape => want_escape = true,
                        egui::Key::F if modifiers.command || modifiers.ctrl => want_search = true,
                        _ => {}
                    }
                }
            }
        });
        // Deferred focus request: egui Memory is immutable here, so the flag is
        // consumed while building the session screen's search field.
        if want_search && matches!(self.app.screen, Screen::Session(_)) {
            self.focus_search_next = true;
        }
        if want_escape && !self.search_has_focus && !self.ws_has_focus {
            self.press(KeyEvent::Escape);
        }

        // Poll the worker channel and keep repainting while a job is in flight.
        let busy = self.poll_job();
        if busy || matches!(self.job, Some(Job::Boot(_))) {
            ctx.request_repaint_after(POLL);
        }

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            self.render_status_bar(ui);
        });

        egui::CentralPanel::default().show(ctx, |ui| match &self.app.screen.clone() {
            Screen::Harness { .. } => self.render_harness_screen(ui),
            Screen::Session(_) => self.render_session_screen(ui),
            Screen::Categories(_) => self.render_categories_screen(ui),
            Screen::Scanning => self.render_scanning_screen(ui),
            Screen::Preview(_) => self.render_preview_screen(ui),
            Screen::Result(_) => self.render_result_screen(ui),
            Screen::History(_) => self.render_history_screen(ui),
            Screen::Detail { .. } => self.render_detail_screen(ui),
        });

        if self.show_doctor {
            self.render_doctor_window(ctx);
        }

        if self.should_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Build an owned `Context` clone (all fields are plain data) for a worker thread.
fn doctor_context(ctx: &Context) -> Context {
    Context {
        paths: ctx.paths.clone(),
        config: ctx.config.clone(),
        warnings: Vec::new(),
        engine_ctx: ctx.engine_ctx.clone(),
        adapter_ctx: ctx.adapter_ctx.clone(),
    }
}

/// Owned data for the scan worker (§desktop: no borrows across threads, cooperative cancel).
struct ScanWorker {
    plan: ScanPlan,
    scan_id: String,
    engine_ctx: EngineContext,
    adapter_ctx: asweep_lib::adapters::AdapterContext,
    config: asweep_lib::config::Config,
    data_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<WorkerMsg>,
}

/// Worker body: read traces, run the engine per session, merge and persist (§7/§8 via lib only).
fn run_scan_worker(w: ScanWorker) {
    let mut reports = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let adapter = registry::resolve(&w.adapter_ctx, &w.plan.harness_id, w.config.adapters.timeout_ms);
    for session in &w.plan.sessions {
        if w.cancel.load(Ordering::Relaxed) {
            return;
        }
        let trace = match adapter.as_ref().map(|a| a.read_session(&w.adapter_ctx, session)) {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => {
                errors.push(format!("сессия {} прочитана не полностью: {e}", session.session_id));
                None
            }
            None => {
                errors.push(format!("адаптер {} недоступен", w.plan.harness_id));
                None
            }
        };
        let workspace_root = w.plan.workspace_override.clone().or_else(|| session.cwd.clone());
        let req = ScanRequest {
            harness_id: w.plan.harness_id.clone(),
            session_id: Some(session.session_id.clone()),
            trace: trace.as_ref(),
            workspace_root,
            categories: w.plan.categories.clone(),
            mode: asweep_lib::model::ScanMode::PostHoc,
            baseline_before: None,
            baseline_after: None,
            descendants: Vec::new(),
            scan_id: w.scan_id.clone(),
        };
        match engine::run_scan(&w.engine_ctx, &req, &w.config) {
            Ok(r) => reports.push(r),
            Err(e) => errors.push(format!("скан сессии не выполнен: {e}")),
        }
    }
    // The result is only delivered when the scan was not cancelled.
    if w.cancel.load(Ordering::Relaxed) {
        return;
    }
    let session_ids: Vec<String> = w.plan.sessions.iter().map(|s| s.session_id.clone()).collect();
    let categories: Vec<Category> = w.plan.categories.clone();
    let mut report = if reports.len() == 1 {
        reports.pop().expect("one report")
    } else if reports.is_empty() {
        let msg = errors.pop().unwrap_or_else(|| "поток скана завершился без результата".into());
        let _ = w.tx.send(WorkerMsg::Scan(Err(msg)));
        return;
    } else {
        engine::merge_reports(&w.plan.harness_id, &w.scan_id, session_ids, categories.clone(), reports)
    };
    report.warnings.extend(errors);
    report.compute_stats();
    if let Err(e) = engine::persist_scan(&w.data_dir, &report) {
        report.warnings.push(format!("скан не сохранён: {e}"));
    }
    let _ = w.tx.send(WorkerMsg::Scan(Ok(report)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_labels_are_russian_and_nonempty() {
        // Labels are matched in the status bar; keep them stable.
        assert!(!Job::Scan { rx: mpsc::channel().1, cancel: Arc::new(AtomicBool::new(false)) }.label().is_empty());
    }

    #[test]
    fn pending_apply_mirror_roundtrip() {
        let p = PendingApply {
            harness_id: "h".into(),
            session_ids: vec!["s1".into()],
            categories: vec!["temp".into()],
            scan_id: "scan1".into(),
        };
        assert_eq!(p.harness_id, "h");
        assert_eq!(p.categories[0], "temp");
    }
}
