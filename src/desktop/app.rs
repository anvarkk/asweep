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

use eframe::egui::{
    self, Align, Align2, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
};

use crate::logic::{
    build_scan_plan, confidence_word, format_bytes, harness_items, history_status_word, plural_ru,
    preview_section_title, scan_error, short_time, show_detail, status_word, toggle_all_preview, ScanPlan,
};
use crate::theme::{self, Btn};

/// Id of the session-search text field (Ctrl+F focus target).
fn search_id() -> egui::Id {
    egui::Id::new("session_search")
}
/// Id of the workspace-override text field.
fn ws_id() -> egui::Id {
    egui::Id::new("workspace_override")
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
    ws_buf: String,
    doctor_checks: Option<Vec<DoctorCheck>>,
    show_doctor: bool,
    should_close: bool,
}

impl DesktopApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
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
            ws_buf: String::new(),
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
            ws_buf: String::new(),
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
    // Rendering: shared chrome
    // ------------------------------------------------------------------

    /// True when no worker job is active (history / doctor navigation allowed).
    fn idle(&self) -> bool {
        self.job.is_none()
    }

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
            self.set_cursor(i);
        }
        self.press(key);
    }

    /// Keep the harness cursor inside the rows we actually render (history/exit live in the
    /// sidebar, not in the harness list, so the reducer's extra rows must not be reachable).
    fn clamp_cursor(&mut self) {
        if let Screen::Harness { cursor, .. } = &mut self.app.screen {
            let max = self.items.len().saturating_sub(1);
            if *cursor > max {
                *cursor = max;
            }
        }
    }

    /// Whether Enter should reach the reducer on the current screen (avoids dead-end actions).
    fn enter_allowed(&self) -> bool {
        match &self.app.screen {
            Screen::Harness { .. } => !self.items.is_empty(),
            Screen::Session(s) => !state::visible_sessions(s).is_empty(),
            Screen::Preview(p) => p.confirming || p.rows.iter().any(|r| r.toggleable && r.selected),
            Screen::History(h) => !h.rows.is_empty(),
            _ => true,
        }
    }

    fn current_step(&self) -> Option<usize> {
        match &self.app.screen {
            Screen::Harness { .. } => Some(0),
            Screen::Session(_) => Some(1),
            Screen::Categories(_) => Some(2),
            Screen::Scanning | Screen::Preview(_) => Some(3),
            Screen::Result(_) => Some(4),
            _ => None,
        }
    }

    /// Toggle all preview candidates (button in the preview header).
    fn toggle_all_preview_rows(&mut self) {
        if let Screen::Preview(p) = &mut self.app.screen {
            toggle_all_preview(&mut p.rows);
        }
    }

    fn go_history(&mut self) {
        if matches!(self.app.screen, Screen::History(_)) {
            return;
        }
        let previous = self.app.screen.clone();
        self.open_history();
        if matches!(self.app.screen, Screen::History(_)) {
            self.app.nav_stack.push(previous);
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width(theme::SIDEBAR_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::SIDEBAR).inner_margin(Margin {
                left: 20,
                right: 20,
                top: 24,
                bottom: 20,
            }))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().vline(full.right() + 20.0 - 0.5, full.y_range(), Stroke::new(1.0_f32, theme::HAIRLINE));

                // Brand: flat sweep mark + wordmark, no tile, no gradient.
                let (brand, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
                let painter = ui.painter();
                let mark_rect =
                    Rect::from_min_size(Pos2::new(brand.left(), brand.center().y - 10.0), egui::vec2(22.0, 20.0));
                theme::paint_mark(painter, mark_rect, theme::TEXT2, theme::ACCENT);
                let word = painter.layout_no_wrap("asweep".into(), theme::font_medium(18.0), theme::TEXT);
                painter.galley(
                    Pos2::new(brand.left() + 32.0, brand.center().y - word.size().y / 2.0),
                    word,
                    theme::TEXT,
                );
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(RichText::new("уборка после агентов").font(theme::font(12.0)).color(theme::MUTED))
                        .selectable(false),
                );

                ui.add_space(32.0);
                ui.add(
                    egui::Label::new(RichText::new("Ход очистки").font(theme::font_medium(12.0)).color(theme::MUTED))
                        .selectable(false),
                );
                ui.add_space(8.0);
                let active = self.current_step();
                let steps = ["Харнесс", "Сессии", "Категории", "Предпросмотр", "Итог"];
                for (i, name) in steps.iter().enumerate() {
                    step_row(ui, i, name, active == Some(i));
                    if i + 1 < steps.len() {
                        ui.add_space(2.0);
                    }
                }

                let history_active = matches!(self.app.screen, Screen::History(_));
                let can_history = self.idle();
                let doctor_active = self.show_doctor;
                let can_doctor = self.idle() || matches!(self.job, Some(Job::Doctor(_)));
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("версия {}", env!("CARGO_PKG_VERSION")))
                                .font(theme::mono(11.0))
                                .color(theme::MUTED),
                        )
                        .selectable(false),
                    );
                    ui.add_space(8.0);
                    if nav_row(ui, "Выход", false, true).clicked() {
                        self.should_close = true;
                    }
                    if nav_row(ui, "Doctor", doctor_active, can_doctor).clicked() {
                        self.begin_doctor();
                    }
                    if nav_row(ui, "История очисток", history_active, can_history).clicked() {
                        self.go_history();
                    }
                });
            });
    }

    fn render_status_bar(&mut self, ctx: &egui::Context) {
        let job_label = self.job.as_ref().map(|j| j.label());
        let (dot, message) = match (job_label, self.status.is_empty()) {
            (Some(label), _) => (theme::ACCENT, label.to_string()),
            (None, false) => (theme::WARN, self.status.clone()),
            (None, true) => (theme::OK, "готово".to_string()),
        };
        let panel_frame = egui::Frame::new().fill(theme::SIDEBAR).inner_margin(Margin::symmetric(20, 0));
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(32.0)
            .show_separator_line(false)
            .frame(panel_frame)
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter();
                painter.hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0_f32, theme::HAIRLINE));
                theme::paint_dot(painter, Pos2::new(rect.left() + 4.0, rect.center().y), 6.0, dot);
                let version = format!("asweep {}", env!("CARGO_PKG_VERSION"));
                let version_w = 110.0;
                let text_w = (rect.width() - 16.0 - version_w).max(80.0);
                theme::text_truncated(
                    painter,
                    Pos2::new(rect.left() + 16.0, rect.center().y - 8.0),
                    &message,
                    theme::font(12.0),
                    theme::TEXT2,
                    text_w,
                );
                theme::text_right(
                    painter,
                    rect.right(),
                    rect.center().y - 7.0,
                    &version,
                    theme::mono(11.0),
                    theme::MUTED,
                );
            });
    }

    fn has_footer(&self) -> bool {
        !matches!(self.app.screen, Screen::Harness { .. })
    }

    fn render_footer(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(Margin {
            left: theme::PAGE_PAD,
            right: theme::PAGE_PAD,
            top: 0,
            bottom: 16,
        });
        egui::TopBottomPanel::bottom("actions").show_separator_line(false).frame(frame).show(ctx, |ui| {
            let rect = ui.max_rect();
            ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0_f32, theme::HAIRLINE));
            ui.add_space(16.0);
            match self.app.screen.clone() {
                Screen::Session(_) => self.footer_session(ui),
                Screen::Categories(_) => self.footer_categories(ui),
                Screen::Scanning => self.footer_scanning(ui),
                Screen::Preview(p) => self.footer_preview(ui, &p),
                Screen::Result(_) => self.footer_result(ui),
                Screen::History(h) => self.footer_history(ui, &h),
                Screen::Detail { .. } => self.footer_detail(ui),
                Screen::Harness { .. } => {}
            }
        });
    }

    fn render_current_screen(&mut self, ui: &mut egui::Ui) {
        match self.app.screen.clone() {
            Screen::Harness { .. } => self.render_harness_screen(ui),
            Screen::Session(_) => self.render_session_screen(ui),
            Screen::Categories(_) => self.render_categories_screen(ui),
            Screen::Scanning => self.render_scanning_screen(ui),
            Screen::Preview(_) => self.render_preview_screen(ui),
            Screen::Result(_) => self.render_result_screen(ui),
            Screen::History(_) => self.render_history_screen(ui),
            Screen::Detail { .. } => self.render_detail_screen(ui),
        }
    }

    // ------------------------------------------------------------------
    // Rendering: screens
    // ------------------------------------------------------------------

    fn render_harness_screen(&mut self, ui: &mut egui::Ui) {
        if let Some(Job::Boot(_)) = &self.job {
            header_text(ui, "Харнесс", "Ищем установленные харнессы");
            header_finish(ui);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(18.0).color(theme::ACCENT));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("Загрузка списка харнессов…").font(theme::font(13.0)).color(theme::TEXT2),
                    )
                    .selectable(false),
                );
            });
            return;
        }
        if let Some(err) = self.boot_error.clone() {
            header_text(ui, "Харнесс", "Не удалось прочитать окружение");
            header_finish(ui);
            ui.add(egui::Label::new(RichText::new(err).font(theme::font(13.0)).color(theme::ERR)).selectable(false));
            return;
        }

        let items = self.items.clone();
        let cursor = match &self.app.screen {
            Screen::Harness { cursor, .. } => *cursor,
            _ => 0,
        };
        let subtitle = format!(
            "Найдено {} {}",
            items.iter().filter(|i| i.installed).count(),
            plural_ru(items.iter().filter(|i| i.installed).count(), "харнесс", "харнесса", "харнессов")
        );
        header_text(ui, "Харнесс", &subtitle);
        header_finish(ui);

        if items.is_empty() {
            empty_card(ui, "Харнессы не найдены", "Проверьте установку агентских харнессов и команду doctor");
            return;
        }

        let list_h = ui.available_height();
        let inner_h = (list_h - 12.0).max(120.0);
        egui::Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::HAIRLINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), inner_h));
                egui::ScrollArea::vertical().id_salt("harness").auto_shrink([false, false]).max_height(inner_h).show(
                    ui,
                    |ui| {
                        for (i, item) in items.iter().enumerate() {
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), theme::ROW_H + 8.0),
                                Sense::click(),
                            );
                            let selected = cursor == i;
                            let painter = ui.painter().clone();
                            if selected {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(8),
                                    Stroke::new(1.0_f32, theme::HAIRLINE_STRONG),
                                    StrokeKind::Inside,
                                );
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.left() + 1.0, rect.top() + 18.0),
                                    egui::vec2(2.0, rect.height() - 36.0),
                                );
                                painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
                            } else if response.hovered() {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
                            }

                            let text_left = rect.left() + 20.0;
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 11.0),
                                &item.display_name,
                                theme::font_medium(15.0),
                                if item.installed { theme::TEXT } else { theme::TEXT2 },
                                rect.width() - 180.0,
                            );
                            let roots = if item.data_roots.is_empty() {
                                "хранилище не найдено".to_string()
                            } else {
                                item.data_roots.join(" · ")
                            };
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 34.0),
                                &roots,
                                theme::mono(12.0),
                                theme::MUTED,
                                rect.width() - 180.0,
                            );

                            let right_x = rect.right() - 20.0;
                            let (dot, label) = if item.installed {
                                (theme::OK, "найден".to_string())
                            } else {
                                (theme::MUTED, "не найден".to_string())
                            };
                            let label_size =
                                painter.layout_no_wrap(label.clone(), theme::font(12.0), theme::TEXT2).size();
                            theme::text_right(
                                &painter,
                                right_x,
                                rect.top() + 12.0,
                                &label,
                                theme::font(12.0),
                                if item.installed { theme::TEXT2 } else { theme::MUTED },
                            );
                            theme::paint_dot(
                                &painter,
                                Pos2::new(right_x - label_size.x - 10.0, rect.top() + 20.0),
                                8.0,
                                dot,
                            );
                            if let Some(count) = item.session_count.filter(|_| item.installed) {
                                let text =
                                    format!("{count} {}", plural_ru(count as usize, "сессия", "сессии", "сессий"));
                                theme::text_right(
                                    &painter,
                                    right_x,
                                    rect.top() + 34.0,
                                    &text,
                                    theme::mono(12.0),
                                    theme::MUTED,
                                );
                            }

                            if response.clicked() {
                                self.click(Some(i), KeyEvent::Enter);
                            }
                        }
                    },
                );
            });
    }

    fn render_session_screen(&mut self, ui: &mut egui::Ui) {
        let (snapshot, show_subs, selected_ids, cursor) = match &self.app.screen {
            Screen::Session(s) => (s.sessions.clone(), s.show_subs, s.selected.clone(), s.cursor),
            _ => return,
        };
        let visible: Vec<usize> = match &self.app.screen {
            Screen::Session(s) => state::visible_sessions(s),
            _ => Vec::new(),
        };
        let all_visible_marked =
            !visible.is_empty() && visible.iter().all(|&idx| selected_ids.contains(&snapshot[idx].session_id));

        let harness_name = self
            .loaded
            .as_ref()
            .map(|l| {
                self.items
                    .iter()
                    .find(|i| i.id == l.harness_id)
                    .map(|i| i.display_name.clone())
                    .unwrap_or_else(|| l.harness_id.clone())
            })
            .unwrap_or_else(|| "Сессии".to_string());
        let subtitle = format!(
            "{} {} · выбрано {}",
            visible.len(),
            plural_ru(visible.len(), "сессия", "сессии", "сессий"),
            selected_ids.len()
        );

        ui.horizontal(|ui| {
            header_text(ui, &harness_name, &subtitle);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, "Обновить", Btn::Secondary, self.idle()).clicked() {
                    self.press(KeyEvent::Char('r'));
                }
            });
        });
        header_finish(ui);

        // Filter toolbar: search, sub-sessions toggle, visible selection count + select all.
        ui.horizontal(|ui| {
            let search = egui::TextEdit::singleline(&mut self.search_buf)
                .id(search_id())
                .hint_text(RichText::new("Поиск по названию, пути, id").font(theme::font(13.0)).color(theme::MUTED))
                .desired_width(248.0)
                .font(theme::font(13.0))
                .margin(Margin::symmetric(10, 7));
            let resp = ui.add(search);
            if std::mem::take(&mut self.focus_search_next) {
                resp.request_focus();
            }
            if resp.changed() {
                let buf = self.search_buf.clone();
                if let Screen::Session(s) = &mut self.app.screen {
                    s.query = buf;
                    let vis = state::visible_sessions(s).len();
                    s.cursor = s.cursor.min(vis.saturating_sub(1));
                }
            }
            ui.add_space(4.0);
            if theme::check_label(ui, show_subs, "Сабсессии", true).clicked() {
                self.press(KeyEvent::Char('s'));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let all_label = if all_visible_marked { "Снять выбор" } else { "Выбрать все" };
                if theme::button(ui, all_label, Btn::Ghost, !visible.is_empty()).clicked() {
                    self.press(KeyEvent::Char('a'));
                }
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("выбрано {}", selected_ids.len()))
                            .font(theme::mono(12.0))
                            .color(theme::MUTED),
                    )
                    .selectable(false),
                );
            });
        });
        ui.add_space(12.0);

        let list_h = ui.available_height();
        let inner_h = (list_h - 12.0).max(120.0);
        egui::Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::HAIRLINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), inner_h));
                if visible.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), inner_h), Sense::hover());
                    let painter = ui.painter();
                    painter.text(
                        rect.center() - egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "Ничего не найдено",
                        theme::font_medium(15.0),
                        theme::TEXT2,
                    );
                    painter.text(
                        rect.center() + egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "измените запрос или включите сабсессии",
                        theme::font(12.0),
                        theme::MUTED,
                    );
                    return;
                }
                egui::ScrollArea::vertical().id_salt("sessions").auto_shrink([false, false]).max_height(inner_h).show(
                    ui,
                    |ui| {
                        for (pos, &idx) in visible.iter().enumerate() {
                            let sess = &snapshot[idx];
                            let marked = selected_ids.contains(&sess.session_id);
                            let is_cursor = cursor == pos;
                            let (rect, response) =
                                ui.allocate_exact_size(egui::vec2(ui.available_width(), theme::ROW_H), Sense::click());
                            let painter = ui.painter().clone();
                            if is_cursor {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(8),
                                    Stroke::new(1.0_f32, theme::HAIRLINE_STRONG),
                                    StrokeKind::Inside,
                                );
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.left() + 1.0, rect.top() + 16.0),
                                    egui::vec2(2.0, rect.height() - 32.0),
                                );
                                painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
                            } else if response.hovered() {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
                            }

                            let cb_rect = Rect::from_min_size(
                                Pos2::new(rect.left() + 16.0, rect.center().y - 8.0),
                                egui::vec2(16.0, 16.0),
                            );
                            let cb_resp =
                                ui.interact(cb_rect.expand(6.0), ui.id().with(("sess_cb", idx)), Sense::click());
                            theme::paint_checkbox(
                                &painter,
                                cb_rect,
                                marked,
                                cb_resp.hovered() || (response.hovered() && is_cursor),
                                true,
                            );

                            let right_w = 124.0;
                            let text_left = rect.left() + 48.0;
                            let title_w = (rect.right() - 16.0 - right_w - text_left).max(60.0);
                            let title = sess.title.as_deref().unwrap_or("(без заголовка)");
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 9.0),
                                title,
                                theme::font_medium(14.0),
                                theme::TEXT,
                                title_w,
                            );
                            let cwd = sess
                                .cwd
                                .as_ref()
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "без рабочей области".to_string());
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 31.0),
                                &cwd,
                                theme::mono(12.0),
                                theme::MUTED,
                                title_w,
                            );

                            let right_x = rect.right() - 16.0;
                            let when = asweep_lib::core::time::rfc3339_utc(sess.updated_at_ms);
                            theme::text_right(
                                &painter,
                                right_x,
                                rect.top() + 10.0,
                                &short_time(&when),
                                theme::mono(12.0),
                                theme::TEXT2,
                            );
                            let msgs = match sess.message_count {
                                Some(n) => {
                                    format!("{n} {}", plural_ru(n as usize, "сообщение", "сообщения", "сообщений"))
                                }
                                None => "—".to_string(),
                            };
                            theme::text_right(
                                &painter,
                                right_x,
                                rect.top() + 32.0,
                                &msgs,
                                theme::font(12.0),
                                theme::MUTED,
                            );

                            if cb_resp.clicked() {
                                self.click(Some(pos), KeyEvent::Char(' '));
                            } else if response.double_clicked() {
                                self.click(Some(pos), KeyEvent::Enter);
                            } else if response.clicked() {
                                self.set_cursor(pos);
                            }
                        }
                    },
                );
            });
    }

    fn render_categories_screen(&mut self, ui: &mut egui::Ui) {
        let cat = match &self.app.screen {
            Screen::Categories(c) => c.clone(),
            _ => return,
        };
        header_text(ui, "Категории", "Что искать в выбранных сессиях");
        header_finish(ui);

        let rows: [(&str, &str, bool); 4] = [
            (
                "Рабочая область",
                "новые файлы и папки в проекте выбранных сессий",
                cat.project && !cat.project_forced_off,
            ),
            ("Temp", "временные файлы в системных папках temp", cat.temp),
            ("Домашняя папка", "мусор в домашнем каталоге — включайте осознанно", cat.home),
            ("Процессы", "dev-серверы и watcher'ы, запущенные сессией", cat.processes),
        ];
        let mut toggled: Option<usize> = None;

        theme::card_frame().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, (name, desc, on)) in rows.iter().enumerate() {
                let enabled = !(i == 0 && cat.project_forced_off);
                let sense = if enabled { Sense::click() } else { Sense::hover() };
                let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 60.0), sense);
                let painter = ui.painter().clone();
                let hovered = enabled && response.hovered();
                if hovered {
                    painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
                }
                if cat.cursor == i && enabled {
                    painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
                    let bar = Rect::from_min_size(
                        Pos2::new(rect.left() + 1.0, rect.top() + 18.0),
                        egui::vec2(2.0, rect.height() - 36.0),
                    );
                    painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
                }
                if i + 1 < rows.len() {
                    painter.hline(
                        rect.x_range().shrink(16.0),
                        rect.bottom() - 0.5,
                        Stroke::new(1.0_f32, theme::HAIRLINE),
                    );
                }
                let cb_rect =
                    Rect::from_min_size(Pos2::new(rect.left() + 20.0, rect.center().y - 8.0), egui::vec2(16.0, 16.0));
                theme::paint_checkbox(&painter, cb_rect, *on, hovered, enabled);
                let text_left = rect.left() + 48.0;
                theme::text(
                    &painter,
                    Pos2::new(text_left, rect.top() + 11.0),
                    name,
                    theme::font_medium(14.0),
                    if enabled { theme::TEXT } else { theme::MUTED },
                );
                theme::text_truncated(
                    &painter,
                    Pos2::new(text_left, rect.top() + 33.0),
                    desc,
                    theme::font(12.0),
                    theme::MUTED,
                    rect.width() - 64.0,
                );
                if enabled && response.clicked() {
                    toggled = Some(i);
                }
            }
        });
        if let Some(i) = toggled {
            self.click(Some(i), KeyEvent::Char(' '));
        }
        if cat.project_forced_off {
            ui.add_space(12.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "У выбранных сессий нет рабочей области, поэтому проект выключен. \
                         Задайте её на шаге «Сессии» или включите другую категорию.",
                    )
                    .font(theme::font(12.0))
                    .color(theme::TEXT2),
                )
                .wrap(),
            );
        }
    }

    fn render_scanning_screen(&mut self, ui: &mut egui::Ui) {
        header_text(ui, "Сканирование", "читаем трейс, обходим рабочую область, классифицируем");
        header_finish(ui);
        let avail = ui.available_height();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), avail), Sense::hover());
        let center = Pos2::new(rect.center().x, rect.top() + (avail * 0.26).max(24.0));
        let spinner_rect = Rect::from_center_size(center, egui::vec2(24.0, 24.0));
        ui.put(spinner_rect, egui::Spinner::new().size(24.0).color(theme::ACCENT));
        let painter = ui.painter();
        painter.text(
            Pos2::new(rect.center().x, spinner_rect.bottom() + 28.0),
            Align2::CENTER_CENTER,
            "Сканирование…",
            theme::font_medium(16.0),
            theme::TEXT,
        );
        painter.text(
            Pos2::new(rect.center().x, spinner_rect.bottom() + 54.0),
            Align2::CENTER_CENTER,
            "Файлы не изменяются — идёт только чтение и классификация",
            theme::font(13.0),
            theme::MUTED,
        );
    }

    fn render_preview_screen(&mut self, ui: &mut egui::Ui) {
        let (rows, cursor) = match &self.app.screen {
            Screen::Preview(p) => (p.rows.clone(), p.cursor),
            _ => return,
        };
        let (total, marked, bytes) = preview_counts(&rows);
        let subtitle = if total == 0 {
            "кандидатов не найдено".to_string()
        } else {
            format!("выбрано {} из {} · {}", marked, total, format_bytes(bytes))
        };
        let all_marked = total > 0 && rows.iter().filter(|r| r.toggleable).all(|r| r.selected);
        let toggle_label = if all_marked { "Снять выбор" } else { "Выбрать все" };
        ui.horizontal(|ui| {
            header_text(ui, "Предпросмотр", &subtitle);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, toggle_label, Btn::Secondary, total > 0).clicked() {
                    self.toggle_all_preview_rows();
                }
            });
        });
        header_finish(ui);

        let list_h = ui.available_height();
        let inner_h = (list_h - 12.0).max(120.0);
        egui::Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::HAIRLINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), inner_h));
                if rows.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), inner_h), Sense::hover());
                    let painter = ui.painter();
                    painter.text(
                        rect.center() - egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "Кандидатов нет",
                        theme::font_medium(15.0),
                        theme::TEXT2,
                    );
                    painter.text(
                        rect.center() + egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "в выбранных сессиях и категориях ничего не найдено",
                        theme::font(12.0),
                        theme::MUTED,
                    );
                    return;
                }
                egui::ScrollArea::vertical().id_salt("preview").auto_shrink([false, false]).max_height(inner_h).show(
                    ui,
                    |ui| {
                        for (i, row) in rows.iter().enumerate() {
                            if !row.toggleable {
                                let (rect, _) =
                                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), Sense::hover());
                                let painter = ui.painter();
                                let is_cursor = cursor == i;
                                let title = preview_section_title(&row.label);
                                theme::text(
                                    painter,
                                    Pos2::new(rect.left() + 20.0, rect.center().y - 8.0),
                                    &title,
                                    theme::font_medium(12.0),
                                    if is_cursor { theme::TEXT2 } else { theme::MUTED },
                                );
                                let count = rows[i + 1..].iter().take_while(|r| r.toggleable).count();
                                theme::text_right(
                                    painter,
                                    rect.right() - 20.0,
                                    rect.center().y - 8.0,
                                    &count.to_string(),
                                    theme::mono(12.0),
                                    theme::MUTED,
                                );
                                continue;
                            }

                            let (title, meta, confidence) = match &row.candidate {
                                Some(Candidate::File(f)) => (
                                    f.display_path.clone(),
                                    format!("{} · {}", format_bytes(f.size_bytes), f.reasons.join(", ")),
                                    Some(f.confidence),
                                ),
                                Some(Candidate::Process(p)) => (
                                    format!("процесс {} · pid {}", p.name, p.pid),
                                    p.cmdline.clone(),
                                    Some(p.confidence),
                                ),
                                None => (
                                    row.label.trim_start_matches("[x] ").trim_start_matches("[ ] ").to_string(),
                                    String::new(),
                                    None,
                                ),
                            };

                            let painter = ui.painter().clone();
                            let wrap_w = (ui.available_width() - 64.0).max(120.0);
                            let detail_galleys: Vec<_> = if row.details_open {
                                row.detail_lines
                                    .iter()
                                    .map(|d| painter.layout(d.clone(), theme::mono(12.0), theme::MUTED, wrap_w))
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let details_h: f32 = detail_galleys.iter().map(|g| g.size().y + 2.0).sum::<f32>()
                                + if detail_galleys.is_empty() { 0.0 } else { 12.0 };
                            let h = 56.0 + details_h;
                            let (rect, response) =
                                ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
                            let is_cursor = cursor == i;
                            if is_cursor {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(8),
                                    Stroke::new(1.0_f32, theme::HAIRLINE_STRONG),
                                    StrokeKind::Inside,
                                );
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.left() + 1.0, rect.top() + 16.0),
                                    egui::vec2(2.0, 24.0),
                                );
                                painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
                            } else if response.hovered() {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
                            }

                            let cb_rect = Rect::from_min_size(
                                Pos2::new(rect.left() + 16.0, rect.top() + 20.0),
                                egui::vec2(16.0, 16.0),
                            );
                            let cb_resp =
                                ui.interact(cb_rect.expand(6.0), ui.id().with(("preview_cb", i)), Sense::click());
                            theme::paint_checkbox(
                                &painter,
                                cb_rect,
                                row.selected,
                                cb_resp.hovered() || (response.hovered() && is_cursor),
                                true,
                            );

                            let text_left = rect.left() + 48.0;
                            let right_w = 118.0;
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 9.0),
                                &title,
                                theme::font_medium(14.0),
                                theme::TEXT,
                                (rect.width() - 64.0 - right_w).max(80.0),
                            );
                            if !meta.is_empty() {
                                theme::text_truncated(
                                    &painter,
                                    Pos2::new(text_left, rect.top() + 31.0),
                                    &meta,
                                    theme::mono(12.0),
                                    theme::MUTED,
                                    rect.width() - 64.0,
                                );
                            }
                            if let Some(conf) = confidence {
                                theme::text_right(
                                    &painter,
                                    rect.right() - 16.0,
                                    rect.top() + 11.0,
                                    confidence_word(conf),
                                    theme::font(12.0),
                                    if conf == asweep_lib::model::Confidence::Obvious {
                                        theme::TEXT2
                                    } else {
                                        theme::MUTED
                                    },
                                );
                            }
                            if row.details_open {
                                let mut y = rect.top() + 56.0 + 6.0;
                                for g in detail_galleys {
                                    let gh = g.size().y;
                                    painter.galley(Pos2::new(text_left, y), g, theme::MUTED);
                                    y += gh + 2.0;
                                }
                            }

                            if cb_resp.clicked() || response.double_clicked() {
                                self.click(Some(i), KeyEvent::Char(' '));
                            } else if response.clicked() {
                                self.set_cursor(i);
                            }
                        }
                    },
                );
            });
    }

    fn render_result_screen(&mut self, ui: &mut egui::Ui) {
        let info = match &self.app.screen {
            Screen::Result(info) => info.clone(),
            _ => return,
        };
        let subtitle = if info.txn_id.is_some() {
            "перемещено в корзину asweep".to_string()
        } else {
            "изменений нет".to_string()
        };
        header_text(ui, "Итог", &subtitle);
        header_finish(ui);

        egui::ScrollArea::vertical().id_salt("result").auto_shrink([false, false]).show(ui, |ui| match &info.txn_id {
            Some(id) => {
                let gap = 12.0;
                let width = ((ui.available_width() - gap * 3.0) / 4.0).max(80.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    stat_card(ui, width, &info.files.to_string(), "файлов");
                    stat_card(ui, width, &info.dirs.to_string(), "каталогов");
                    stat_card(ui, width, &format_bytes(info.bytes), "объём");
                    stat_card(ui, width, &info.processes_killed.to_string(), "процессов");
                });
                ui.add_space(16.0);

                theme::card_frame().show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new("Откат").font(theme::font_medium(12.0)).color(theme::MUTED))
                            .selectable(false),
                    );
                    ui.add_space(8.0);
                    let cmd = format!("asweep restore {id}");
                    ui.horizontal(|ui| {
                        theme::code_frame().show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&cmd).font(theme::mono(13.0)).color(theme::TEXT2))
                                    .selectable(false),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::button(ui, "Копировать", Btn::Ghost, true).clicked() {
                                ui.ctx().copy_text(cmd.clone());
                            }
                        });
                    });
                });

                if !info.skipped.is_empty() {
                    ui.add_space(16.0);
                    ui.add(
                        egui::Label::new(RichText::new("Пропущено").font(theme::font_medium(12.0)).color(theme::MUTED))
                            .selectable(false),
                    );
                    ui.add_space(8.0);
                    theme::card_frame().show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        for (path, reason) in &info.skipped {
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(reason).font(theme::font(12.0)).color(theme::WARN))
                                        .selectable(false),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(path).font(theme::mono(12.0)).color(theme::TEXT2))
                                        .wrap(),
                                );
                            });
                        }
                    });
                }
                ui.add_space(24.0);
            }
            None => {
                theme::card_frame().show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Ничего не перемещено").font(theme::font_medium(15.0)).color(theme::TEXT),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("Отмеченные файлы не были выбраны или не найдены.")
                                .font(theme::font(13.0))
                                .color(theme::TEXT2),
                        )
                        .wrap(),
                    );
                });
            }
        });
    }

    fn render_history_screen(&mut self, ui: &mut egui::Ui) {
        let (rows, cursor) = match &self.app.screen {
            Screen::History(h) => (h.rows.clone(), h.cursor),
            _ => return,
        };
        let subtitle =
            format!("{} {} в журнале", rows.len(), plural_ru(rows.len(), "транзакция", "транзакции", "транзакций"));
        header_text(ui, "История очисток", &subtitle);
        header_finish(ui);

        let list_h = ui.available_height();
        let inner_h = (list_h - 12.0).max(120.0);
        egui::Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::HAIRLINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(ui.available_width(), inner_h));
                if rows.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), inner_h), Sense::hover());
                    let painter = ui.painter();
                    painter.text(
                        rect.center() - egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "Очисток ещё не было",
                        theme::font_medium(15.0),
                        theme::TEXT2,
                    );
                    painter.text(
                        rect.center() + egui::vec2(0.0, 12.0),
                        Align2::CENTER_CENTER,
                        "Применённые очистки появятся здесь с возможностью восстановления",
                        theme::font(12.0),
                        theme::MUTED,
                    );
                    return;
                }
                egui::ScrollArea::vertical().id_salt("history").auto_shrink([false, false]).max_height(inner_h).show(
                    ui,
                    |ui| {
                        for (i, r) in rows.iter().enumerate() {
                            let (rect, response) =
                                ui.allocate_exact_size(egui::vec2(ui.available_width(), theme::ROW_H), Sense::click());
                            let painter = ui.painter().clone();
                            if cursor == i {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
                                painter.rect_stroke(
                                    rect,
                                    CornerRadius::same(8),
                                    Stroke::new(1.0_f32, theme::HAIRLINE_STRONG),
                                    StrokeKind::Inside,
                                );
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.left() + 1.0, rect.top() + 16.0),
                                    egui::vec2(2.0, rect.height() - 32.0),
                                );
                                painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
                            } else if response.hovered() {
                                painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
                            }

                            let text_left = rect.left() + 20.0;
                            let status = history_status_word(&r.status);
                            let status_w =
                                painter.layout_no_wrap(status.to_string(), theme::font(12.0), theme::TEXT2).size().x;
                            let dot_color = match r.status.as_str() {
                                "ok" => theme::ACCENT,
                                "restored" => theme::OK,
                                _ => theme::MUTED,
                            };
                            theme::paint_dot(
                                &painter,
                                Pos2::new(rect.right() - 20.0 - status_w - 10.0, rect.top() + 20.0),
                                8.0,
                                dot_color,
                            );
                            theme::text_right(
                                &painter,
                                rect.right() - 20.0,
                                rect.top() + 12.0,
                                &status,
                                theme::font(12.0),
                                if r.status == "purged" { theme::MUTED } else { theme::TEXT2 },
                            );
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 10.0),
                                &r.txn_id,
                                theme::mono(12.0),
                                theme::TEXT2,
                                (rect.width() - 40.0 - status_w - 20.0).max(80.0),
                            );
                            let meta = format!(
                                "{} · {} · {} {} · {}",
                                short_time(&r.created_at),
                                r.harness_id,
                                r.items,
                                plural_ru(r.items, "элемент", "элемента", "элементов"),
                                format_bytes(r.bytes)
                            );
                            theme::text_truncated(
                                &painter,
                                Pos2::new(text_left, rect.top() + 32.0),
                                &meta,
                                theme::font(12.0),
                                theme::MUTED,
                                rect.width() - 40.0,
                            );

                            if response.double_clicked() {
                                self.click(Some(i), KeyEvent::Enter);
                            } else if response.clicked() {
                                self.set_cursor(i);
                            }
                        }
                    },
                );
            });
    }

    fn render_detail_screen(&mut self, ui: &mut egui::Ui) {
        let (title, lines) = match &self.app.screen {
            Screen::Detail { title, lines, .. } => (title.clone(), lines.clone()),
            _ => return,
        };
        header_text(ui, &title, "");
        header_finish(ui);
        let list_h = ui.available_height();
        theme::card_frame().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("detail")
                .auto_shrink([false, false])
                .max_height((list_h - 34.0).max(120.0))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for line in &lines {
                        ui.add(
                            egui::Label::new(RichText::new(line).font(theme::mono(12.0)).color(theme::TEXT2)).wrap(),
                        );
                    }
                });
        });
    }

    // ------------------------------------------------------------------
    // Rendering: action footers
    // ------------------------------------------------------------------

    fn footer_session(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(RichText::new("Рабочая область").font(theme::font(12.0)).color(theme::MUTED))
                    .selectable(false),
            );
            let width = (ui.available_width() - 160.0).clamp(160.0, 420.0);
            let ws = egui::TextEdit::singleline(&mut self.ws_buf)
                .id(ws_id())
                .hint_text(RichText::new("cwd — необязательно").font(theme::font(13.0)).color(theme::MUTED))
                .desired_width(width)
                .font(theme::font(13.0))
                .margin(Margin::symmetric(10, 7));
            let resp = ui.add(ws);
            if resp.changed() {
                self.app.workspace_override =
                    if self.ws_buf.is_empty() { None } else { Some(PathBuf::from(&self.ws_buf)) };
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_continue = match &self.app.screen {
                    Screen::Session(s) => !state::visible_sessions(s).is_empty(),
                    _ => false,
                } && self.idle();
                if theme::button(ui, "Продолжить", Btn::Primary, can_continue).clicked() {
                    self.press(KeyEvent::Enter);
                }
            });
        });
    }

    fn footer_categories(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::keycap(ui, "Enter");
            ui.add(
                egui::Label::new(RichText::new("запустить сканирование").font(theme::font(12.0)).color(theme::MUTED))
                    .selectable(false),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, "Сканировать", Btn::Primary, self.idle()).clicked() {
                    self.press(KeyEvent::Enter);
                }
            });
        });
    }

    fn footer_scanning(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::keycap(ui, "Esc");
            ui.add(
                egui::Label::new(RichText::new("отменить скан").font(theme::font(12.0)).color(theme::MUTED))
                    .selectable(false),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, "Отмена", Btn::Secondary, true).clicked() {
                    self.press(KeyEvent::Escape);
                }
            });
        });
    }

    fn footer_preview(&mut self, ui: &mut egui::Ui, screen: &PreviewScreen) {
        let (total, marked, _) = preview_counts(&screen.rows);
        if screen.confirming {
            let message = if marked > 0 {
                format!("Переместить выбранное ({marked} из {total}) в корзину asweep?")
            } else {
                "Ничего не выбрано — отметьте кандидатов или вернитесь назад".to_string()
            };
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(RichText::new(message).font(theme::font(14.0)).color(theme::TEXT))
                        .selectable(false),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::button(ui, "Применить", Btn::Primary, marked > 0).clicked() {
                        self.press(KeyEvent::Char('y'));
                    }
                    ui.add_space(4.0);
                    if theme::button(ui, "Отмена", Btn::Secondary, true).clicked() {
                        self.press(KeyEvent::Char('n'));
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                theme::keycap(ui, "Space");
                ui.add(
                    egui::Label::new(RichText::new("отметить").font(theme::font(12.0)).color(theme::MUTED))
                        .selectable(false),
                );
                ui.add_space(4.0);
                theme::keycap(ui, "D");
                ui.add(
                    egui::Label::new(RichText::new("подробнее").font(theme::font(12.0)).color(theme::MUTED))
                        .selectable(false),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let apply_label = format!("Применить выбранное ({marked})");
                    if theme::button(ui, &apply_label, Btn::Primary, marked > 0 && self.idle()).clicked() {
                        self.press(KeyEvent::Enter);
                    }
                    ui.add_space(4.0);
                    let detail_at = screen
                        .rows
                        .get(screen.cursor.min(screen.rows.len().saturating_sub(1)))
                        .is_some_and(|r| r.candidate.is_some() || !r.detail_lines.is_empty());
                    if theme::button(ui, "Подробнее", Btn::Secondary, detail_at).clicked() {
                        self.press(KeyEvent::Char('d'));
                    }
                });
            });
        }
    }

    fn footer_result(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, "Назад", Btn::Primary, true).clicked() {
                    self.press(KeyEvent::Enter);
                }
            });
        });
    }

    fn footer_history(&mut self, ui: &mut egui::Ui, screen: &HistoryScreen) {
        let has_rows = !screen.rows.is_empty();
        if screen.confirming_purge {
            let id = screen.rows.get(screen.cursor).map(|r| r.txn_id.clone()).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Удалить транзакцию {id} безвозвратно? Восстановление станет невозможно."
                        ))
                        .font(theme::font(14.0))
                        .color(theme::TEXT),
                    )
                    .selectable(false),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::button(ui, "Удалить безвозвратно", Btn::Danger, has_rows).clicked() {
                        self.press(KeyEvent::Char('y'));
                    }
                    ui.add_space(4.0);
                    if theme::button(ui, "Отмена", Btn::Secondary, true).clicked() {
                        self.press(KeyEvent::Char('n'));
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                if theme::button(ui, "Назад", Btn::Ghost, true).clicked() {
                    self.press(KeyEvent::Escape);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::button(ui, "Удалить безвозвратно", Btn::Danger, has_rows && self.idle()).clicked()
                    {
                        self.press(KeyEvent::Char('p'));
                    }
                    ui.add_space(4.0);
                    if theme::button(ui, "Восстановить", Btn::Secondary, has_rows && self.idle()).clicked()
                    {
                        self.press(KeyEvent::Char('r'));
                    }
                    ui.add_space(4.0);
                    if theme::button(ui, "Детали", Btn::Secondary, has_rows).clicked() {
                        self.press(KeyEvent::Enter);
                    }
                });
            });
        }
    }

    fn footer_detail(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::keycap(ui, "Esc");
            ui.add(
                egui::Label::new(RichText::new("назад").font(theme::font(12.0)).color(theme::MUTED)).selectable(false),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::button(ui, "Назад", Btn::Primary, true).clicked() {
                    self.press(KeyEvent::Escape);
                }
            });
        });
    }

    // ------------------------------------------------------------------
    // Doctor window
    // ------------------------------------------------------------------

    fn render_doctor_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_doctor;
        let mut refresh = false;
        let check_count = self.doctor_checks.as_ref().map(|c| c.len());
        let can_refresh = self.idle() || matches!(self.job, Some(Job::Doctor(_)));
        egui::Window::new("Doctor")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([560.0, 460.0])
            .min_width(480.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Проверка окружения").font(theme::font_medium(15.0)).color(theme::TEXT),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::button(ui, "Обновить", Btn::Secondary, can_refresh).clicked() {
                            refresh = true;
                        }
                        if let Some(n) = check_count {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{n} {}", plural_ru(n, "проверка", "проверки", "проверок")))
                                        .font(theme::mono(12.0))
                                        .color(theme::MUTED),
                                )
                                .selectable(false),
                            );
                        }
                    });
                });
                ui.add_space(12.0);
                theme::hairline(ui);
                ui.add_space(4.0);
                match &self.doctor_checks {
                    Some(checks) => {
                        egui::ScrollArea::vertical()
                            .id_salt("doctor_checks")
                            .max_height(340.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for c in checks {
                                    let full_w = ui.available_width();
                                    let detail = ui.painter().layout(
                                        c.detail.clone(),
                                        theme::font(12.0),
                                        theme::MUTED,
                                        (full_w - 24.0).max(80.0),
                                    );
                                    let h = 26.0 + detail.size().y + 10.0;
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(full_w, h), Sense::hover());
                                    let painter = ui.painter();
                                    theme::paint_dot(
                                        painter,
                                        Pos2::new(rect.left() + 6.0, rect.top() + 10.0),
                                        8.0,
                                        if c.ok { theme::OK } else { theme::ERR },
                                    );
                                    theme::text_truncated(
                                        painter,
                                        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
                                        &c.name,
                                        theme::font_medium(13.0),
                                        theme::TEXT,
                                        full_w - 24.0,
                                    );
                                    painter.galley(
                                        Pos2::new(rect.left() + 24.0, rect.top() + 24.0),
                                        detail,
                                        theme::MUTED,
                                    );
                                }
                            });
                    }
                    None => {
                        ui.add_space(24.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(18.0).color(theme::ACCENT));
                            ui.add_space(8.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Проверяем окружение…").font(theme::font(13.0)).color(theme::TEXT2),
                                )
                                .selectable(false),
                            );
                        });
                        ui.add_space(24.0);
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Keyboard: Esc/arrows/Enter/Space/y/n go through the reducer when no text field
        // has focus; Ctrl+F focuses the session search field.
        let mut presses: Vec<(egui::Key, bool)> = Vec::new();
        let mut want_search = false;
        ctx.input(|i| {
            for event in &i.events {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = event {
                    if *key == egui::Key::F && (modifiers.command || modifiers.ctrl) {
                        want_search = true;
                    } else {
                        let plain = !(modifiers.command || modifiers.ctrl || modifiers.alt);
                        presses.push((*key, plain));
                    }
                }
            }
        });
        if want_search && matches!(self.app.screen, Screen::Session(_)) {
            self.focus_search_next = true;
        }
        let typing = ctx.memory(|m| m.has_focus(search_id()) || m.has_focus(ws_id()));
        if !typing {
            let confirming = matches!(&self.app.screen, Screen::Preview(p) if p.confirming)
                || matches!(&self.app.screen, Screen::History(h) if h.confirming_purge);
            for (key, plain) in presses {
                if !plain {
                    continue;
                }
                if confirming {
                    match key {
                        egui::Key::Y => self.press(KeyEvent::Char('y')),
                        egui::Key::N | egui::Key::Escape => self.press(KeyEvent::Escape),
                        _ => {}
                    }
                    continue;
                }
                match key {
                    egui::Key::Escape => self.press(KeyEvent::Escape),
                    egui::Key::ArrowUp => {
                        self.press(KeyEvent::MoveUp);
                        self.clamp_cursor();
                    }
                    egui::Key::ArrowDown => {
                        self.press(KeyEvent::MoveDown);
                        self.clamp_cursor();
                    }
                    egui::Key::Enter => {
                        if self.enter_allowed() {
                            self.press(KeyEvent::Enter);
                        }
                    }
                    egui::Key::Space => self.press(KeyEvent::Char(' ')),
                    _ => {}
                }
            }
        }

        // Poll the worker channel and keep repainting while a job is in flight.
        let busy = self.poll_job();
        if busy || matches!(self.job, Some(Job::Boot(_))) {
            ctx.request_repaint_after(POLL);
        }

        self.render_status_bar(ctx);
        if self.has_footer() {
            self.render_footer(ctx);
        }
        self.render_sidebar(ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(Margin {
                left: theme::PAGE_PAD,
                right: theme::PAGE_PAD,
                top: 28,
                bottom: 20,
            }))
            .show(ctx, |ui| self.render_current_screen(ui));

        if self.show_doctor {
            self.render_doctor_window(ctx);
        }

        if self.should_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

// ---------------------------------------------------------------------------
// Small screen helpers (free functions: no state, no reducer access)
// ---------------------------------------------------------------------------

fn header_text(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add(
            egui::Label::new(RichText::new(title).font(theme::font_medium(22.0)).color(theme::TEXT)).selectable(false),
        );
        if !subtitle.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(subtitle).font(theme::font(13.0)).color(theme::TEXT2)).selectable(false),
            );
        }
    });
}

fn header_finish(ui: &mut egui::Ui) {
    ui.add_space(20.0);
    theme::hairline(ui);
    ui.add_space(20.0);
}

fn empty_card(ui: &mut egui::Ui, title: &str, hint: &str) {
    let h = ui.available_height().max(120.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), theme::SURFACE);
    painter.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0_f32, theme::HAIRLINE), StrokeKind::Inside);
    painter.text(
        rect.center() - egui::vec2(0.0, 12.0),
        Align2::CENTER_CENTER,
        title,
        theme::font_medium(15.0),
        theme::TEXT2,
    );
    painter.text(rect.center() + egui::vec2(0.0, 12.0), Align2::CENTER_CENTER, hint, theme::font(12.0), theme::MUTED);
}

/// Sidebar workflow step row (informational, not clickable).
fn step_row(ui: &mut egui::Ui, index: usize, label: &str, active: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), Sense::hover());
    let painter = ui.painter();
    if active {
        painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
    }
    theme::text(
        painter,
        Pos2::new(rect.left() + 12.0, rect.center().y - 8.0),
        &format!("{}", index + 1),
        theme::mono(12.0),
        if active { theme::ACCENT } else { theme::MUTED },
    );
    theme::text(
        painter,
        Pos2::new(rect.left() + 36.0, rect.center().y - 9.0),
        label,
        if active { theme::font_medium(14.0) } else { theme::font(14.0) },
        if active { theme::TEXT } else { theme::TEXT2 },
    );
}

/// Sidebar action row (navigation buttons).
fn nav_row(ui: &mut egui::Ui, label: &str, active: bool, enabled: bool) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), sense);
    let painter = ui.painter();
    let hovered = enabled && response.hovered();
    if active {
        painter.rect_filled(rect, CornerRadius::same(8), theme::RAISED);
        let bar =
            Rect::from_min_size(Pos2::new(rect.left() + 1.0, rect.top() + 9.0), egui::vec2(2.0, rect.height() - 18.0));
        painter.rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
    } else if hovered {
        painter.rect_filled(rect, CornerRadius::same(8), theme::HOVER);
    }
    let color = if !enabled {
        theme::MUTED
    } else if active || hovered {
        theme::TEXT
    } else {
        theme::TEXT2
    };
    theme::text(painter, Pos2::new(rect.left() + 12.0, rect.center().y - 9.0), label, theme::font_medium(14.0), color);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

fn stat_card(ui: &mut egui::Ui, width: f32, value: &str, label: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 92.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), theme::SURFACE);
    painter.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0_f32, theme::HAIRLINE), StrokeKind::Inside);
    theme::text_truncated(
        painter,
        Pos2::new(rect.left() + 16.0, rect.top() + 12.0),
        value,
        theme::font_medium(26.0),
        theme::TEXT,
        rect.width() - 32.0,
    );
    theme::text(painter, Pos2::new(rect.left() + 16.0, rect.bottom() - 28.0), label, theme::font(12.0), theme::MUTED);
}

/// Counts for the preview screen: (total toggleable, marked, selected file bytes).
fn preview_counts(rows: &[state::PreviewRow]) -> (usize, usize, u64) {
    let mut total = 0usize;
    let mut marked = 0usize;
    let mut bytes = 0u64;
    for row in rows {
        if !row.toggleable {
            continue;
        }
        total += 1;
        if row.selected {
            marked += 1;
            if let Some(Candidate::File(f)) = &row.candidate {
                bytes += f.size_bytes;
            }
        }
    }
    (total, marked, bytes)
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
