//! TUI (§6): thin rendering layer over the pure reducer in [`state`]. Modules here are only
//! initialized when the interactive mode runs — CLI commands never touch ratatui/crossterm.

pub mod state;

use std::io::{Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::ExecutableCommand;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::Terminal;

use crate::adapters::{registry, ListOptions};
use crate::commands::Context;
use crate::core::engine::{self, EngineContext, ScanRequest};
use crate::core::{ids, journal, quarantine, restore as restore_mod, time::now_ms};
use crate::error::Result;
use crate::model::{Candidate, Category, SessionSummary};

use state::{
    Action, App, CategoriesScreen, HistoryRow, HistoryScreen, KeyEvent, PreviewScreen, ResultInfo, Screen,
    SessionScreen, TypingMode,
};

/// Glyph/style configuration (§6): ASCII-only mode and NO_COLOR support.
struct Ui {
    ascii: bool,
    color: bool,
}

impl Ui {
    fn new(ascii: bool) -> Self {
        let color = std::env::var_os("NO_COLOR").is_none();
        Self { ascii, color }
    }
    fn marker(&self, on: bool) -> &'static str {
        match (on, self.ascii) {
            (true, true) => "[x]",
            (true, false) => "●",
            (false, true) => "[ ]",
            (false, false) => "○",
        }
    }
    fn highlight(&self) -> &'static str {
        if self.ascii {
            ">"
        } else {
            "▸"
        }
    }
    fn style(&self, color: Color) -> Style {
        if self.color {
            Style::default().fg(color)
        } else {
            Style::default()
        }
    }
}

/// In-flight scan worker (§6.1 screen 4). Cancellation is cooperative (DECISIONS): the engine
/// walk is bounded by `scan.max_walk_ms`, and a cancelled result is simply discarded.
struct ScanJob {
    rx: Receiver<std::result::Result<crate::model::ScanReport, String>>,
    cancel: Arc<AtomicBool>,
}

enum JobState {
    Idle,
    Running(ScanJob),
}

/// What the interactive mode needs while a scan/apply is in flight (the reducer is pure).
struct PendingApply {
    harness_id: String,
    session_ids: Vec<String>,
    categories: Vec<String>,
    scan_id: String,
}

/// Interactive TUI entry point (§5.1 `asweep` / `asweep tui`). Returns the process exit code.
pub fn run(ascii_flag: bool) -> i32 {
    let ctx = match Context::build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let ui = Ui::new(ascii_flag || ctx.config.ui.ascii);

    // Screen 1 data (§6.1): built-in + external adapters with statuses.
    let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);
    let items: Vec<state::HarnessItem> = statuses
        .iter()
        .map(|s| state::HarnessItem {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            installed: s.installed,
            session_count: s.session_count,
            data_roots: s.data_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        })
        .collect();

    let mut app = App::harness_list(items.clone());
    app.category_defaults = CategoriesScreen {
        project: ctx.config.categories.project,
        temp: ctx.config.categories.temp,
        home: ctx.config.categories.home,
        processes: ctx.config.categories.processes,
        ..Default::default()
    };

    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: терминал недоступен: {e}");
            return 1;
        }
    };
    if crossterm::terminal::enable_raw_mode().is_err() || terminal.backend_mut().execute(EnterAlternateScreen).is_err()
    {
        let _ = crossterm::terminal::disable_raw_mode();
        eprintln!("error: не удалось включить терминальный режим");
        return 1;
    }

    let code = event_loop(&mut terminal, &ctx, &ui, &mut app, &items);

    // Restore the terminal on every exit path (§6.2 Ctrl+C safety).
    restore_terminal(&mut terminal);
    code
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) {
    let _ = crossterm::cursor::Show;
    let _ = std::io::stdout().flush();
    let _ = terminal.backend_mut().execute(LeaveAlternateScreen);
    let _ = crossterm::terminal::disable_raw_mode();
}

/// Sessions currently loaded for the selected harness (IO-side mirror of the Session screen).
struct SessionLoad {
    harness_id: String,
    sessions: Vec<SessionSummary>,
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    ctx: &Context,
    ui: &Ui,
    app: &mut App,
    items: &[state::HarnessItem],
) -> i32 {
    let mut job = JobState::Idle;
    let mut loaded: Option<SessionLoad> = None;
    let mut pending_apply: Option<PendingApply> = None;

    loop {
        // Poll the scan worker (§6.1 screen 4 → preview or error).
        if let JobState::Running(ref j) = job {
            match j.rx.try_recv() {
                Ok(Ok(report)) => {
                    job = JobState::Idle;
                    if let Err(e) = engine::persist_scan(&ctx.paths.data_dir, &report) {
                        eprintln!("warning: скан не сохранён: {e}");
                    }
                    let rows = state::build_preview_rows(&report);
                    app.screen = Screen::Preview(PreviewScreen { rows, cursor: 0, confirming: false });
                }
                Ok(Err(message)) => {
                    job = JobState::Idle;
                    scan_error_detail(app, message);
                }
                Err(TryRecvError::Disconnected) => {
                    job = JobState::Idle;
                    scan_error_detail(app, "поток скана завершился без результата".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        if terminal.draw(|f| render(f, app, ui)).is_err() {
            return 0; // stdout closed — nothing else to do.
        }

        let key = match wait_key() {
            Some(k) => k,
            None => continue, // poll timeout: re-check the worker and redraw.
        };

        let action = state::update(app, key);
        match action {
            Action::None => {}
            Action::Quit => return 0,
            Action::OpenHarness(idx) => {
                let harness_id = items.get(idx).map(|i| i.id.clone()).unwrap_or_default();
                match load_sessions(ctx, &harness_id) {
                    Ok(sessions) => {
                        app.screen = Screen::Session(SessionScreen {
                            sessions: sessions.clone(),
                            show_subs: false,
                            query: String::new(),
                            typing: None,
                            input_buf: String::new(),
                            cursor: 0,
                            selected: Default::default(),
                        });
                        loaded = Some(SessionLoad { harness_id, sessions });
                    }
                    Err(e) => push_detail(app, &format!("Харнесс {harness_id}"), vec![e.to_string()], "Esc — назад"),
                }
            }
            Action::RefreshSessions => {
                if let Some(l) = &loaded {
                    match load_sessions(ctx, &l.harness_id) {
                        Ok(sessions) => {
                            if let Screen::Session(s) = &mut app.screen {
                                s.sessions.clone_from(&sessions);
                                let keep: std::collections::HashSet<String> =
                                    s.sessions.iter().map(|x| x.session_id.clone()).collect();
                                s.selected.retain(|id| keep.contains(id));
                                let vis = state::visible_sessions(s).len();
                                s.cursor = s.cursor.min(vis.saturating_sub(1));
                            }
                            if let Some(l) = &mut loaded {
                                l.sessions = sessions;
                            }
                        }
                        Err(e) => push_detail(app, "Обновление сессий", vec![e.to_string()], "Esc — назад"),
                    }
                }
            }
            Action::StartScan => match begin_scan(ctx, app, &loaded, &mut pending_apply) {
                BeginResult::Started(j) => job = JobState::Running(j),
                BeginResult::NotStarted => {}
            },
            Action::CancelScan => {
                if let JobState::Running(ref j) = job {
                    j.cancel.store(true, Ordering::Relaxed);
                }
                // Discard whatever the worker returns and go back to categories (§6.1 screen 4).
                job = JobState::Idle;
                match app.nav_stack.pop() {
                    Some(prev) => app.screen = prev,
                    None => app.screen = Screen::Categories(CategoriesScreen::default()),
                }
            }
            Action::ApplySelected(selected) => {
                job = JobState::Idle;
                apply_selected(ctx, app, &selected, pending_apply.as_ref());
            }
            Action::RestoreTxn(txn_id) => {
                match restore_mod::restore(&ctx.paths.data_dir, &ctx.paths.journal_dir(), &txn_id, None) {
                    Ok(outcome) => {
                        let mut lines = vec![format!("восстановлено: {}", outcome.restored.len())];
                        for (p, r) in &outcome.skipped {
                            lines.push(format!("пропущено: {} ({r})", p.display()));
                        }
                        for p in &outcome.conflicts {
                            lines.push(format!("конфликт: {}", p.display()));
                        }
                        push_detail(app, &format!("Восстановление {txn_id}"), lines, "Esc — назад");
                    }
                    Err(e) => push_detail(app, &format!("Восстановление {txn_id}"), vec![e.to_string()], "Esc — назад"),
                }
            }
            Action::PurgeTxn(txn_id) => match crate::core::purge::purge(
                &ctx.paths.data_dir,
                &ctx.paths.journal_dir(),
                Some(&txn_id),
                now_ms(),
                true,
            ) {
                Ok(outcome) => push_detail(
                    app,
                    "Purge",
                    vec![
                        format!("удалено транзакций: {}", outcome.purged_txn_ids.len()),
                        format!("освобождено: {} Б", outcome.freed_bytes),
                    ],
                    "Esc — назад",
                ),
                Err(e) => push_detail(app, "Purge", vec![e.to_string()], "Esc — назад"),
            },
            Action::OpenHistory => match history_rows(ctx) {
                Ok(rows) => app.screen = Screen::History(HistoryScreen { rows, cursor: 0, confirming_purge: false }),
                Err(e) => push_detail(app, "История очисток", vec![e.to_string()], "Esc — назад"),
            },
            Action::OpenTxnDetail(idx) => {
                let txn_id = match &app.screen {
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
                                status_word(&i.status),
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
                        push_detail(app, "Детали транзакции", lines, "Esc — назад");
                    }
                    None => push_detail(app, "Детали транзакции", vec!["манифест не читается".into()], "Esc — назад"),
                }
            }
        }
    }
}

fn status_word(s: &crate::model::transaction::ItemStatus) -> &'static str {
    match s {
        crate::model::transaction::ItemStatus::Pending => "ожидает",
        crate::model::transaction::ItemStatus::Quarantined => "в корзине",
        crate::model::transaction::ItemStatus::Restored => "восстановлен",
        crate::model::transaction::ItemStatus::Purged => "удалён",
        crate::model::transaction::ItemStatus::Failed => "ошибка",
    }
}

fn scan_error_detail(app: &mut App, message: String) {
    // Drop the transient Scanning screen and let the detail screen sit on top of Categories.
    app.screen = app.nav_stack.pop().unwrap_or_else(|| Screen::Categories(CategoriesScreen::default()));
    push_detail(app, "Скан", vec![message], "Esc — назад");
}

fn push_detail(app: &mut App, title: &str, lines: Vec<String>, back_hint: &str) {
    let prev = std::mem::replace(
        &mut app.screen,
        Screen::Detail { title: title.to_string(), lines, back_hint: back_hint.to_string() },
    );
    app.nav_stack.push(prev);
}

fn load_sessions(ctx: &Context, harness_id: &str) -> Result<Vec<SessionSummary>> {
    let adapter = registry::resolve(&ctx.adapter_ctx, harness_id, ctx.config.adapters.timeout_ms)
        .ok_or_else(|| crate::error::AsweepError::HarnessNotFound(harness_id.to_string()))?;
    adapter
        .list_sessions(&ctx.adapter_ctx, &ListOptions { include_archived: false })
        .map_err(|e| crate::error::AsweepError::Adapter { id: harness_id.to_string(), message: e.to_string() })
}

enum BeginResult {
    Started(ScanJob),
    NotStarted,
}

/// Spawn the scan worker for the chosen session(s) + categories (§6.1 screens 3→4).
fn begin_scan(
    ctx: &Context,
    app: &mut App,
    loaded: &Option<SessionLoad>,
    pending: &mut Option<PendingApply>,
) -> BeginResult {
    let (harness_id, sessions) = match loaded.as_ref() {
        Some(l) => (l.harness_id.clone(), l.sessions.clone()),
        None => return BeginResult::NotStarted,
    };
    let chosen: Vec<SessionSummary> = app.selected_sessions.iter().filter_map(|&i| sessions.get(i).cloned()).collect();
    if chosen.is_empty() {
        return BeginResult::NotStarted;
    }

    // Categories from the current screen (§6.1 screen 3).
    let mut categories: Vec<Category> = Vec::new();
    if let Screen::Categories(c) = &app.screen {
        if c.project && !c.project_forced_off {
            categories.push(Category::Project);
        }
        if c.temp {
            categories.push(Category::Temp);
        }
        if c.home {
            categories.push(Category::Home);
        }
        if c.processes {
            categories.push(Category::Processes);
        }
    }

    // Read traces on this thread (bounded by the adapter timeout), then move owned data in.
    let adapter = registry::resolve(&ctx.adapter_ctx, &harness_id, ctx.config.adapters.timeout_ms);
    let mut warnings: Vec<String> = Vec::new();
    let scan_id = ids::new_scan_id();
    let session_ids: Vec<String> = chosen.iter().map(|s| s.session_id.clone()).collect();
    let mut jobs: Vec<ScanData> = Vec::with_capacity(chosen.len());
    for session in &chosen {
        let trace = match adapter.as_ref().map(|a| a.read_session(&ctx.adapter_ctx, session)) {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => {
                warnings.push(format!("сессия {} прочитана не полностью: {e}", session.session_id));
                None
            }
            None => {
                warnings.push(format!("адаптер {harness_id} недоступен"));
                None
            }
        };
        let workspace_root = app.workspace_override.clone().or_else(|| session.cwd.clone());
        jobs.push(ScanData {
            harness_id: harness_id.clone(),
            session_id: session.session_id.clone(),
            trace,
            workspace_root,
            categories: categories.clone(),
            scan_id: scan_id.clone(),
        });
    }
    *pending = Some(PendingApply {
        harness_id: harness_id.clone(),
        session_ids: session_ids.clone(),
        categories: categories.iter().map(|c| c.as_str().to_string()).collect(),
        scan_id: scan_id.clone(),
    });

    let engine_ctx: EngineContext = ctx.engine_ctx.clone();
    let config = ctx.config.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = Arc::clone(&cancel);
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("asweep-scan".into())
        .spawn(move || {
            let mut reports = Vec::new();
            let mut errors = warnings;
            for data in jobs {
                if cancel2.load(Ordering::Relaxed) {
                    return;
                }
                let ScanData { harness_id, session_id, trace, workspace_root, categories, scan_id } = data;
                let req = ScanRequest {
                    harness_id,
                    session_id: Some(session_id),
                    trace: trace.as_ref(),
                    workspace_root,
                    categories,
                    mode: crate::model::ScanMode::PostHoc,
                    baseline_before: None,
                    baseline_after: None,
                    descendants: Vec::new(),
                    scan_id,
                };
                match engine::run_scan(&engine_ctx, &req, &config) {
                    Ok(r) => reports.push(r),
                    Err(e) => errors.push(format!("скан сессии не выполнен: {e}")),
                }
            }
            // The result is only delivered when the scan was not cancelled (§6.1 screen 4).
            if cancel2.load(Ordering::Relaxed) {
                return;
            }
            if reports.is_empty() {
                let msg = errors.pop().unwrap_or_else(|| "поток скана завершился без результата".into());
                let _ = tx.send(Err(msg));
                return;
            }
            let mut report = if reports.len() == 1 {
                reports.pop().expect("one report")
            } else {
                engine::merge_reports(&harness_id, &scan_id, session_ids, categories, reports)
            };
            report.warnings.extend(errors);
            report.compute_stats();
            let _ = tx.send(Ok(report));
        })
        .is_ok();
    if !spawned {
        return BeginResult::NotStarted;
    }

    // Keep the categories screen on the navigation stack: preview `Esc` returns to it (§6.1).
    let prev = std::mem::replace(&mut app.screen, Screen::Scanning);
    app.nav_stack.push(prev);
    BeginResult::Started(ScanJob { rx, cancel })
}

/// Owned scan request data moved into the worker thread (§12: no borrows across threads).
struct ScanData {
    harness_id: String,
    session_id: String,
    trace: Option<crate::model::SessionTrace>,
    workspace_root: Option<std::path::PathBuf>,
    categories: Vec<Category>,
    scan_id: String,
}

fn apply_selected(ctx: &Context, app: &mut App, selected: &[Candidate], pending: Option<&PendingApply>) {
    if selected.is_empty() {
        push_detail(app, "Применение", vec!["ничего не выбрано — ничего не перемещено".into()], "Esc — назад");
        return;
    }
    let (harness_id, session_ids, categories, scan_id) = match pending {
        Some(p) => (p.harness_id.clone(), p.session_ids.clone(), p.categories.clone(), p.scan_id.clone()),
        None => ("none".to_string(), Vec::new(), Vec::new(), String::new()),
    };
    let plan = quarantine::ApplyPlan { harness_id, session_ids, categories, scan_id, selected: selected.to_vec() };
    match quarantine::apply(&ctx.paths.data_dir, &ctx.paths.journal_dir(), plan) {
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
            let prev = std::mem::replace(&mut app.screen, Screen::Result(info));
            app.nav_stack.push(prev);
        }
        Err(e) => push_detail(app, "Применение", vec![e.to_string()], "Esc — назад"),
    }
}

fn history_rows(ctx: &Context) -> Result<Vec<HistoryRow>> {
    journal::reconcile(&ctx.paths.data_dir, &ctx.paths.journal_dir())?;
    let txns = journal::list_txns(&ctx.paths.journal_dir())?;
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
}

fn wait_key() -> Option<KeyEvent> {
    if !event::poll(std::time::Duration::from_millis(100)).unwrap_or(false) {
        return None;
    }
    match event::read() {
        Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => map_key(k.code, k.modifiers),
        _ => None,
    }
}

fn map_key(code: KeyCode, modifiers: KeyModifiers) -> Option<KeyEvent> {
    match code {
        KeyCode::Up => Some(KeyEvent::MoveUp),
        KeyCode::Down => Some(KeyEvent::MoveDown),
        KeyCode::Enter => Some(KeyEvent::Enter),
        KeyCode::Esc => Some(KeyEvent::Escape),
        KeyCode::Backspace => Some(KeyEvent::Backspace),
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => Some(KeyEvent::Quit), // Ctrl+C (§6.2).
        KeyCode::Char(c) => Some(KeyEvent::Char(c)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// confirm_apply (§6.2): preview + y/N prompt used by `asweep run` interactive mode.
// ---------------------------------------------------------------------------

/// Show the scan preview and ask for confirmation. `Some(selected)` when confirmed, `None`
/// when declined (Esc/q/n) — the caller decides what to do with an empty selection.
pub fn confirm_apply(report: &crate::model::ScanReport, ascii: bool) -> Option<Vec<Candidate>> {
    let ui = Ui::new(ascii);
    let rows = state::build_preview_rows(report);
    if !rows.iter().any(|r| r.toggleable) {
        return None; // nothing to apply.
    }
    let mut app = App::harness_list(Vec::new());
    app.screen = Screen::Preview(PreviewScreen { rows, cursor: 0, confirming: false });

    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend).ok()?;
    if crossterm::terminal::enable_raw_mode().is_err() || terminal.backend_mut().execute(EnterAlternateScreen).is_err()
    {
        let _ = crossterm::terminal::disable_raw_mode();
        return None;
    }

    let outcome = loop {
        if terminal.draw(|f| render(f, &app, &ui)).is_err() {
            break None;
        }
        if let Some(key) = wait_key() {
            match state::update(&mut app, key) {
                Action::ApplySelected(v) => break Some(v),
                Action::Quit => break None,
                _ => {}
            }
        }
    };

    restore_terminal(&mut terminal);
    outcome
}

// ---------------------------------------------------------------------------
// Rendering (§6.1): thin, reads state only.
// ---------------------------------------------------------------------------

fn render(f: &mut ratatui::Frame<'_>, app: &App, ui: &Ui) {
    let area = f.area();
    match &app.screen {
        Screen::Harness { items, cursor } => {
            let mut list_items: Vec<ListItem> = items
                .iter()
                .map(|h| {
                    let status = if h.installed {
                        match h.session_count {
                            Some(n) => format!("найден: {} сессий", n),
                            None => "найден".to_string(),
                        }
                    } else {
                        "не найден".to_string()
                    };
                    let roots = h.data_roots.join(", ");
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{:<18}", h.display_name)),
                        Span::styled(status, ui.style(if h.installed { Color::Green } else { Color::DarkGray })),
                        Span::styled(format!("  {roots}"), ui.style(Color::DarkGray)),
                    ]))
                })
                .collect();
            list_items.push(ListItem::new(Line::from(Span::styled("История очисток", ui.style(Color::Cyan)))));
            list_items.push(ListItem::new(Line::from(Span::styled("Выход", ui.style(Color::DarkGray)))));
            render_list(
                f,
                area,
                "asweep — выбор харнесса (↑/↓ Enter, h — история, q/Esc — выход)",
                &list_items,
                *cursor,
                ui,
            );
        }
        Screen::Session(s) => {
            let vis = state::visible_sessions(s);
            let rows: Vec<ListItem> = vis
                .iter()
                .map(|&i| {
                    let sess = &s.sessions[i];
                    let marked = s.selected.contains(&sess.session_id);
                    let title = sess.title.as_deref().unwrap_or("(без заголовка)");
                    let cwd = sess.cwd.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "—".into());
                    let msgs = sess.message_count.map(|m| m.to_string()).unwrap_or_else(|| "?".into());
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("{} ", ui.marker(marked)),
                            if marked { ui.style(Color::Green) } else { ui.style(Color::DarkGray) },
                        ),
                        Span::raw(format!("{}  ", crate::core::time::rfc3339_utc(sess.updated_at_ms))),
                        Span::raw(format!("{:<28}", truncate(title, 28))),
                        Span::styled(truncate(&cwd, 40), ui.style(Color::DarkGray)),
                        Span::raw(format!("  msg:{msgs}")),
                    ]))
                })
                .collect();
            let marked = s.selected.len();
            let title = if s.query.is_empty() {
                format!(
                    "сессии — выбрано {marked} (Space — отметить, a — все, Enter — скан, / — поиск, s — сабсессии, o — рабочая область, r — обновить)"
                )
            } else {
                format!("сессии — поиск «{}», выбрано {marked} (Space — отметить, a — все, Enter — скан)", s.query)
            };
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(2)])
                .split(area);
            render_list(f, chunks[0], &title, &rows, s.cursor.min(rows.len().saturating_sub(1)), ui);
            let input = match s.typing {
                Some(TypingMode::Search) => format!("/{}", s.input_buf),
                Some(TypingMode::Workspace) => format!("o: {}", s.input_buf),
                None => String::new(),
            };
            f.render_widget(Paragraph::new(input), chunks[1]);
        }
        Screen::Categories(c) => {
            let rows = [
                (c.project && !c.project_forced_off, "project"),
                (c.temp, "temp"),
                (c.home, "home"),
                (c.processes, "processes"),
            ];
            let items: Vec<ListItem> = rows
                .iter()
                .enumerate()
                .map(|(i, (on, name))| {
                    let mut spans = vec![Span::raw(format!("{} {}", ui.marker(*on), name))];
                    if i == 0 && c.project_forced_off {
                        spans.push(Span::styled(
                            "  (у выбранных сессий нет cwd — выключено; o — задать рабочую область)",
                            ui.style(Color::Yellow),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            render_list(
                f,
                area,
                "категории чистки (Space — переключить, Enter — скан, Esc — назад)",
                &items,
                c.cursor.min(items.len().saturating_sub(1)),
                ui,
            );
        }
        Screen::Scanning => {
            let text = vec![
                Line::from("Сканирование… (чтение трейса, обход, классификация)"),
                Line::from(""),
                Line::from(Span::styled("Esc — отмена", ui.style(Color::Yellow))),
            ];
            f.render_widget(Paragraph::new(text).block(Block::default().borders(Borders::ALL).title(" скан ")), area);
        }
        Screen::Preview(p) => {
            let show_details = p.confirming || row_has_details(p);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(if show_details { 6 } else { 2 })])
                .split(area);
            render_preview_list(f, chunks[0], p, ui);
            let mut bottom: Vec<Line> = Vec::new();
            if p.confirming {
                bottom.push(Line::from(Span::styled(state::confirm_text(&p.rows), ui.style(Color::Yellow))));
            } else if let Some(row) = p.rows.get(p.cursor.min(p.rows.len().saturating_sub(1))) {
                for d in row.detail_lines.iter().take(3) {
                    bottom.push(Line::from(Span::styled(
                        truncate(d, area.width.saturating_sub(2) as usize),
                        ui.style(Color::DarkGray),
                    )));
                }
            }
            if bottom.is_empty() {
                bottom.push(Line::from(""));
            }
            f.render_widget(Paragraph::new(bottom), chunks[1]);
        }
        Screen::Result(info) => {
            let mut lines = vec![Line::from(Span::styled("Итог", ui.style(Color::Green)))];
            match &info.txn_id {
                Some(id) => {
                    lines.push(Line::from(format!("txnId: {id}")));
                    lines.push(Line::from(format!(
                        "перемещено: файлов {}, каталогов {}, {:.1} МБ; процессов завершено: {}",
                        info.files,
                        info.dirs,
                        info.bytes as f64 / (1024.0 * 1024.0),
                        info.processes_killed
                    )));
                    for (path, reason) in &info.skipped {
                        lines.push(Line::from(Span::styled(
                            format!("пропущено: {path} ({reason})"),
                            ui.style(Color::Yellow),
                        )));
                    }
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(format!("откат: asweep restore {id}"), ui.style(Color::Cyan))));
                }
                None => lines.push(Line::from("ничего не перемещено")),
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled("любая клавиша — назад", ui.style(Color::DarkGray))));
            f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" итог ")), area);
        }
        Screen::History(h) => {
            let items: Vec<ListItem> = h
                .rows
                .iter()
                .map(|r| {
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("{:<28} ", r.txn_id)),
                        Span::raw(format!("{}  ", truncate(&r.created_at, 24))),
                        Span::raw(format!("{:<16} ", r.harness_id)),
                        Span::raw(format!("{:>5} шт  {:>9} Б  ", r.items, r.bytes)),
                        Span::styled(r.status.clone(), ui.style(Color::Green)),
                    ]))
                })
                .collect();
            let title = if h.confirming_purge {
                "удалить транзакцию безвозвратно? [y/N]".to_string()
            } else {
                "история очисток (Enter — детали, r — восстановить, p — purge, Esc — назад)".to_string()
            };
            render_list(f, area, &title, &items, h.cursor.min(items.len().saturating_sub(1)), ui);
        }
        Screen::Detail { title, lines, back_hint } => {
            let mut paras: Vec<Line> = lines.iter().map(|l| Line::from(l.clone())).collect();
            paras.push(Line::from(""));
            paras.push(Line::from(Span::styled(back_hint.to_string(), ui.style(Color::DarkGray))));
            f.render_widget(
                Paragraph::new(paras).block(Block::default().borders(Borders::ALL).title(format!(" {title} "))),
                area,
            );
        }
    }
}

fn row_has_details(p: &PreviewScreen) -> bool {
    p.rows
        .get(p.cursor.min(p.rows.len().saturating_sub(1)))
        .map(|r| r.details_open && !r.detail_lines.is_empty())
        .unwrap_or(false)
}

fn render_list(
    f: &mut ratatui::Frame<'_>,
    area: ratatui::layout::Rect,
    title: &str,
    items: &[ListItem<'_>],
    cursor: usize,
    ui: &Ui,
) {
    let mut state = ListState::default();
    if !items.is_empty() {
        state.select(Some(cursor.min(items.len() - 1)));
    }
    let list = List::new(items.to_vec())
        .block(Block::default().borders(Borders::ALL).title(format!(" {title} ")))
        .highlight_symbol(ui.highlight())
        .highlight_style(Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED));
    f.render_stateful_widget(list, area, &mut state);
}

fn render_preview_list(f: &mut ratatui::Frame<'_>, area: ratatui::layout::Rect, p: &PreviewScreen, ui: &Ui) {
    let items: Vec<ListItem> = p
        .rows
        .iter()
        .map(|r| {
            if !r.toggleable {
                return ListItem::new(Line::from(Span::styled(r.label.clone(), ui.style(Color::Cyan))));
            }
            let marker = if r.selected { ui.marker(true) } else { ui.marker(false) };
            ListItem::new(Line::from(format!("{marker} {}", r.label)))
        })
        .collect();
    render_list(
        f,
        area,
        "предпросмотр (Space — выбрать, a — секция, d — детали, Enter — применить, Esc/q)",
        &items,
        p.cursor.min(items.len().saturating_sub(1)),
        ui,
    );
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ratatui::backend::TestBackend;

    use super::*;

    fn render_lines(app: &App, ui: &Ui, width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app, ui)).unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "))
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn session(id: &str, title: &str, cwd: Option<&str>) -> SessionSummary {
        SessionSummary {
            harness_id: "h".into(),
            session_id: id.into(),
            title: Some(title.into()),
            cwd: cwd.map(std::path::PathBuf::from),
            created_at_ms: 0,
            updated_at_ms: 1_700_000_000_000,
            storage_ref: String::new(),
            parent_session_id: None,
            message_count: Some(2),
            archived: false,
        }
    }

    fn session_app(sessions: Vec<SessionSummary>, selected: &[&str], query: &str, cursor: usize) -> App {
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Session(SessionScreen {
            sessions,
            show_subs: false,
            query: query.into(),
            typing: None,
            input_buf: String::new(),
            cursor,
            selected: selected.iter().map(|s| s.to_string()).collect::<HashSet<_>>(),
        });
        app
    }

    #[test]
    fn render_session_screen_shows_marks_cursor_and_selected_counter() {
        let ui = Ui { ascii: true, color: false };
        let app = session_app(
            vec![
                session("s1", "title s1", Some("/p1")),
                session("s2", "title s2", Some("/p2")),
                session("s3", "title s3", None),
            ],
            &["s1", "s2"],
            "",
            1,
        );
        let lines = render_lines(&app, &ui, 180, 12);
        let all = lines.join("\n");
        assert!(all.contains("выбрано 2"), "{all}");
        let row1 = lines.iter().find(|l| l.contains("title s1")).expect("row s1");
        let row2 = lines.iter().find(|l| l.contains("title s2")).expect("row s2");
        let row3 = lines.iter().find(|l| l.contains("title s3")).expect("row s3");
        assert!(row1.contains("[x]"), "{row1}");
        assert!(row2.contains("[x]"), "{row2}");
        assert!(row3.contains("[ ]"), "{row3}");
        assert!(row2.contains('>'), "cursor row must be highlighted: {row2}");
        assert!(!row1.contains('>'), "non-cursor row must not be highlighted: {row1}");
    }

    #[test]
    fn render_session_screen_search_title_keeps_selected_counter() {
        let ui = Ui { ascii: true, color: false };
        let app = session_app(
            vec![session("s1", "title alpha", Some("/p1")), session("s2", "title beta", Some("/p2"))],
            &["s1"],
            "beta",
            0,
        );
        let all = render_lines(&app, &ui, 180, 12).join("\n");
        assert!(all.contains("поиск «beta», выбрано 1"), "{all}");
        assert!(all.contains("title beta"), "{all}");
        assert!(!all.contains("title alpha"), "filtered-out row rendered: {all}");
    }

    #[test]
    fn render_categories_explains_forced_off_project() {
        let ui = Ui { ascii: true, color: false };
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Categories(CategoriesScreen {
            project: false,
            project_forced_off: true,
            temp: true,
            home: false,
            processes: true,
            cursor: 0,
        });
        let all = render_lines(&app, &ui, 140, 10).join("\n");
        assert!(all.contains("[ ] project"), "{all}");
        assert!(all.contains("[x] temp"), "{all}");
        assert!(all.contains("у выбранных сессий нет cwd"), "{all}");
    }

    #[test]
    fn render_preview_marks_selected_and_review_candidates() {
        let ui = Ui { ascii: true, color: false };
        let row = |toggleable: bool, selected: bool, label: &str, details: &[&str]| state::PreviewRow {
            toggleable,
            selected,
            details_open: false,
            label: label.into(),
            detail_lines: details.iter().map(|s| s.to_string()).collect(),
            candidate: None,
        };
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Preview(PreviewScreen {
            rows: vec![
                row(false, false, "Очевидный мусор (1) — будет перемещено в корзину", &[]),
                row(true, true, "debug.log  (1.0 КБ)", &["/p/debug.log"]),
                row(false, false, "На усмотрение (1) — не выбрано", &[]),
                row(true, false, "notes.txt  (2.0 КБ)", &["/p/notes.txt"]),
            ],
            cursor: 1,
            confirming: false,
        });
        let all = render_lines(&app, &ui, 140, 14).join("\n");
        assert!(all.contains("[x] debug.log"), "{all}");
        assert!(all.contains("[ ] notes.txt"), "{all}");
        assert!(all.contains("/p/debug.log"), "selected row details missing: {all}");
    }
}
