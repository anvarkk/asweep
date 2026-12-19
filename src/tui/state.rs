//! Pure TUI state machine (§6.2): screens, navigation and toggles without any IO, so the logic
//! is unit-testable; rendering lives in `crate::tui` (mod.rs) as a thin layer.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::model::{Candidate, Confidence, ScanReport};

/// One harness row on screen 1.
#[derive(Debug, Clone)]
pub struct HarnessItem {
    pub id: String,
    pub display_name: String,
    pub installed: bool,
    pub session_count: Option<u32>,
    pub data_roots: Vec<String>,
}

/// One row of the preview list (screen 5).
#[derive(Debug, Clone)]
pub struct PreviewRow {
    /// `false` for section headers and informational "agent work" rows.
    pub toggleable: bool,
    pub selected: bool,
    pub details_open: bool,
    pub label: String,
    pub detail_lines: Vec<String>,
    /// Candidate payload for apply (files/processes only).
    pub candidate: Option<Candidate>,
}

#[derive(Debug, Clone)]
pub struct ResultInfo {
    pub txn_id: Option<String>,
    pub files: u32,
    pub dirs: u32,
    pub bytes: u64,
    pub processes_killed: u32,
    pub skipped: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct HistoryRow {
    pub txn_id: String,
    pub created_at: String,
    pub harness_id: String,
    pub items: usize,
    pub bytes: u64,
    pub status: String,
}

/// Category checkboxes (screen 3). Defaults follow `config.categories` (§10/§16).
#[derive(Debug, Clone)]
pub struct CategoriesScreen {
    pub project: bool,
    pub temp: bool,
    pub home: bool,
    pub processes: bool,
    /// Session has no cwd and `o` was not used → project forced off (§6.1 screen 3).
    pub project_forced_off: bool,
    pub cursor: usize,
}

impl Default for CategoriesScreen {
    fn default() -> Self {
        Self { project: true, temp: true, home: false, processes: true, project_forced_off: false, cursor: 0 }
    }
}

#[derive(Debug, Clone)]
pub struct SessionScreen {
    pub sessions: Vec<crate::model::SessionSummary>,
    pub show_subs: bool,
    pub query: String,
    /// Raw text being typed for `/` search or `o` workspace input.
    pub typing: Option<TypingMode>,
    pub input_buf: String,
    /// Cursor position within the *visible* (filtered) session list.
    pub cursor: usize,
    /// Explicitly marked session ids (Space on the session screen). Empty means "use the cursor".
    pub selected: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingMode {
    Search,
    Workspace,
}

#[derive(Debug, Clone)]
pub struct PreviewScreen {
    pub rows: Vec<PreviewRow>,
    pub cursor: usize,
    /// Confirmation prompt visible (screen 5 confirm step).
    pub confirming: bool,
}

#[derive(Debug, Clone)]
pub struct HistoryScreen {
    pub rows: Vec<HistoryRow>,
    pub cursor: usize,
    pub confirming_purge: bool,
}

#[derive(Debug, Clone)]
pub enum Screen {
    Harness {
        items: Vec<HarnessItem>,
        cursor: usize,
    },
    Session(SessionScreen),
    Categories(CategoriesScreen),
    Scanning,
    Preview(PreviewScreen),
    Result(ResultInfo),
    History(HistoryScreen),
    /// Informational text list (history details / errors).
    Detail {
        title: String,
        lines: Vec<String>,
        back_hint: String,
    },
}

/// Full application state.
#[derive(Debug)]
pub struct App {
    pub screen: Screen,
    /// Workspace override set via `o` on the session screen (§6.1).
    pub workspace_override: Option<PathBuf>,
    /// Index of the harness selected on screen 1 (used when returning to it).
    pub selected_harness: usize,
    /// Category defaults from config; used when opening a session (§6.1 screen 3).
    pub category_defaults: CategoriesScreen,
    /// Session indices chosen on the session screen (filled by Enter there): all explicitly
    /// marked sessions, or just the cursor row when nothing was marked.
    pub selected_sessions: Vec<usize>,
    /// Back-navigation stack (§6.1 `Esc` returns to the previous screen).
    pub nav_stack: Vec<Screen>,
}

impl App {
    pub fn harness_list(items: Vec<HarnessItem>) -> Self {
        Self {
            screen: Screen::Harness { items, cursor: 0 },
            workspace_override: None,
            selected_harness: 0,
            category_defaults: CategoriesScreen::default(),
            selected_sessions: Vec::new(),
            nav_stack: Vec::new(),
        }
    }
}

/// Side effects requested by the reducer; executed by the IO layer (mod.rs).
#[derive(Debug)]
pub enum Action {
    None,
    /// Enter on a harness row → load its sessions.
    OpenHarness(usize),
    /// `r` on the session screen → reload sessions of the selected harness.
    RefreshSessions,
    /// Enter on categories → run the scan (worker thread).
    StartScan,
    /// Esc during the scan → cancel and return to categories.
    CancelScan,
    /// Confirmed preview selection → quarantine apply.
    ApplySelected(Vec<Candidate>),
    RestoreTxn(String),
    PurgeTxn(String),
    /// «История очисток» / `h` → load transactions.
    OpenHistory,
    /// Enter on a history row → show manifest details.
    OpenTxnDetail(usize),
    Quit,
}

fn clamp(cursor: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        cursor.min(len - 1)
    }
}

fn move_cursor(cursor: &mut usize, delta: isize, len: usize) {
    let n = *cursor as isize + delta;
    *cursor = clamp(n.max(0) as usize, len);
}

/// Visible session indices after `s` (subsessions) and `/` (query) filters.
pub fn visible_sessions(screen: &SessionScreen) -> Vec<usize> {
    screen
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| screen.show_subs || s.parent_session_id.is_none())
        .filter(|(_, s)| {
            if screen.query.is_empty() {
                return true;
            }
            let q = screen.query.to_lowercase();
            let title = s.title.as_deref().unwrap_or("").to_lowercase();
            let cwd = s.cwd.as_ref().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
            title.contains(&q) || cwd.contains(&q) || s.session_id.to_lowercase().contains(&q)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Build preview rows from a scan report (§6.1 screen 5).
pub fn build_preview_rows(report: &ScanReport) -> Vec<PreviewRow> {
    let mut rows = Vec::new();
    let mut push_section = |title: &str, cands: &[&Candidate]| {
        if !cands.is_empty() {
            rows.push(PreviewRow {
                toggleable: false,
                selected: false,
                details_open: false,
                label: format!("── {title} ──"),
                detail_lines: Vec::new(),
                candidate: None,
            });
        }
        for c in cands {
            let (label, detail, cand) = match c {
                Candidate::File(f) => (
                    format!(
                        "{} {} [{}]",
                        if f.selected_by_default { "[x]" } else { "[ ]" },
                        f.display_path,
                        f.confidence.as_str()
                    ),
                    vec![
                        format!("path: {}", f.path.to_string_lossy()),
                        format!("size: {} bytes", f.size_bytes),
                        format!("reasons: {}", f.reasons.join(", ")),
                    ],
                    Some((*c).clone()),
                ),
                Candidate::Process(p) => (
                    format!(
                        "{} процесс {} pid={} [{}]",
                        if p.selected_by_default { "[x]" } else { "[ ]" },
                        p.name,
                        p.pid,
                        p.confidence.as_str()
                    ),
                    vec![format!("cmdline: {}", p.cmdline), format!("id: {}", p.id)],
                    Some((*c).clone()),
                ),
            };
            rows.push(PreviewRow {
                toggleable: true,
                selected: c.selected_by_default(),
                details_open: false,
                label,
                detail_lines: detail,
                candidate: cand,
            });
        }
    };

    let obvious: Vec<&Candidate> = report
        .candidates
        .iter()
        .filter(|c| !matches!(c, Candidate::Process(_)) && c.confidence() == Confidence::Obvious)
        .collect();
    let review: Vec<&Candidate> = report
        .candidates
        .iter()
        .filter(|c| !matches!(c, Candidate::Process(_)) && c.confidence() == Confidence::Review)
        .collect();
    let processes: Vec<&Candidate> = report.candidates.iter().filter(|c| matches!(c, Candidate::Process(_))).collect();

    push_section("Очевидный мусор — будет перемещено в корзину", &obvious);
    push_section("На усмотрение — не выбрано", &review);
    push_section("Процессы", &processes);

    if !report.protected_work.is_empty() {
        rows.push(PreviewRow {
            toggleable: false,
            selected: false,
            details_open: false,
            label: "── Работа агента (не трогаем) ──".into(),
            detail_lines: Vec::new(),
            candidate: None,
        });
        for w in &report.protected_work {
            let note = w.note.clone().unwrap_or_default();
            rows.push(PreviewRow {
                toggleable: false,
                selected: false,
                details_open: !note.is_empty(),
                label: format!("     {}", w.path.to_string_lossy()),
                detail_lines: if note.is_empty() { Vec::new() } else { vec![note] },
                candidate: None,
            });
        }
    }
    rows
}

/// Confirmation text for the preview screen (§6.1): N objects, X MB, P processes.
pub fn confirm_text(rows: &[PreviewRow]) -> String {
    let selected: Vec<&PreviewRow> = rows.iter().filter(|r| r.toggleable && r.selected).collect();
    let mut bytes = 0u64;
    let mut procs = 0usize;
    for r in &selected {
        if let Some(Candidate::Process(_)) = &r.candidate {
            procs += 1;
        } else if let Some(Candidate::File(f)) = &r.candidate {
            bytes += f.size_bytes;
        }
    }
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("Переместить {} объектов ({:.1} МБ) в корзину и завершить {} процессов? [y/N]", selected.len(), mb, procs)
}

/// Parse the confirmation answer (§6.1 `[y/N]`).
pub fn parse_confirm(input: &str) -> bool {
    matches!(input.trim().to_lowercase().as_str(), "y" | "yes" | "д" | "да")
}

fn category_names(c: &CategoriesScreen) -> Vec<(bool, String)> {
    vec![
        (
            c.project,
            format!(
                "project{}",
                if c.project_forced_off {
                    " (выключено: у выбранных сессий нет cwd)"
                } else {
                    ""
                }
            ),
        ),
        (c.temp, "temp".into()),
        (c.home, "home".into()),
        (c.processes, "processes".into()),
    ]
}

/// Handle one key press; returns the resulting side effect (pure otherwise).
pub fn update(app: &mut App, key: KeyEvent) -> Action {
    use KeyEvent::*;
    let cur = app.screen.clone();

    // Typing modes on the session screen intercept text keys (§6.1 screen 2).
    if let Screen::Session(s) = &cur {
        if s.typing.is_some() {
            match key {
                Char(c) => {
                    if let Screen::Session(s) = &mut app.screen {
                        if s.input_buf.chars().count() < 200 {
                            s.input_buf.push(c);
                            if matches!(s.typing, Some(TypingMode::Search)) {
                                s.query = s.input_buf.clone();
                                let vis = visible_sessions(s).len();
                                s.cursor = clamp(s.cursor, vis);
                            }
                        }
                    }
                }
                Backspace => {
                    if let Screen::Session(s) = &mut app.screen {
                        s.input_buf.pop();
                        if s.input_buf.is_empty() {
                            s.typing = None;
                            return Action::None;
                        }
                        if matches!(s.typing, Some(TypingMode::Search)) {
                            s.query = s.input_buf.clone();
                            let vis = visible_sessions(s).len();
                            s.cursor = clamp(s.cursor, vis);
                        }
                    }
                }
                Enter => {
                    if let Screen::Session(s) = &mut app.screen {
                        if matches!(s.typing, Some(TypingMode::Workspace)) {
                            app.workspace_override =
                                if s.input_buf.is_empty() { None } else { Some(PathBuf::from(&s.input_buf)) };
                        }
                        s.typing = None;
                    }
                }
                Escape => {
                    if let Screen::Session(s) = &mut app.screen {
                        s.typing = None;
                    }
                }
                _ => {}
            }
            return Action::None;
        }
    }

    match (&cur, key) {
        (_, Quit) => Action::Quit,

        // Screen 1: harness selection. Rows = items + «История очисток» + «Выход».
        (Screen::Harness { items, .. }, MoveUp | Char('k')) => {
            if let Screen::Harness { cursor, .. } = &mut app.screen {
                move_cursor(cursor, -1, items.len() + 2);
            }
            Action::None
        }
        (Screen::Harness { items, .. }, MoveDown | Char('j')) => {
            if let Screen::Harness { cursor, .. } = &mut app.screen {
                move_cursor(cursor, 1, items.len() + 2);
            }
            Action::None
        }
        (Screen::Harness { items, cursor }, Enter) => {
            let n = items.len();
            let at = *cursor;
            if at == n {
                app.nav_stack.push(cur);
                return Action::OpenHistory;
            }
            if at > n {
                return Action::Quit; // «Выход»
            }
            app.selected_harness = at;
            app.nav_stack.push(cur);
            Action::OpenHarness(at)
        }
        (Screen::Harness { .. }, Char('h')) => {
            app.nav_stack.push(cur);
            Action::OpenHistory
        }

        // Screen 2: session selection.
        (Screen::Session(s), MoveUp | Char('k')) => {
            let vis = visible_sessions(s).len();
            if let Screen::Session(s) = &mut app.screen {
                move_cursor(&mut s.cursor, -1, vis);
            }
            Action::None
        }
        (Screen::Session(s), MoveDown | Char('j')) => {
            let vis = visible_sessions(s).len();
            if let Screen::Session(s) = &mut app.screen {
                move_cursor(&mut s.cursor, 1, vis);
            }
            Action::None
        }
        (Screen::Session(_), Char('/')) => {
            if let Screen::Session(s) = &mut app.screen {
                s.typing = Some(TypingMode::Search);
                s.input_buf = s.query.clone();
            }
            Action::None
        }
        (Screen::Session(_), Char('s')) => {
            if let Screen::Session(s) = &mut app.screen {
                s.show_subs = !s.show_subs;
                let vis = visible_sessions(s).len();
                s.cursor = clamp(s.cursor, vis);
            }
            Action::None
        }
        (Screen::Session(_), Char('o')) => {
            if let Screen::Session(s) = &mut app.screen {
                s.typing = Some(TypingMode::Workspace);
                s.input_buf =
                    app.workspace_override.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            }
            Action::None
        }
        (Screen::Session(_), Char('r')) => Action::RefreshSessions,
        (Screen::Session(s), Char(' ')) => {
            let vis = visible_sessions(s);
            if let Some(&idx) = vis.get(clamp(s.cursor, vis.len())) {
                let id = s.sessions[idx].session_id.clone();
                if let Screen::Session(s) = &mut app.screen {
                    if !s.selected.remove(&id) {
                        s.selected.insert(id);
                    }
                }
            }
            Action::None
        }
        (Screen::Session(s), Char('a')) => {
            // Mark all currently visible sessions; if all are already marked, unmark them.
            let ids: Vec<String> = visible_sessions(s).into_iter().map(|i| s.sessions[i].session_id.clone()).collect();
            if !ids.is_empty() {
                if let Screen::Session(s) = &mut app.screen {
                    let all_marked = ids.iter().all(|id| s.selected.contains(id));
                    for id in &ids {
                        if all_marked {
                            s.selected.remove(id);
                        } else {
                            s.selected.insert(id.clone());
                        }
                    }
                }
            }
            Action::None
        }
        (Screen::Session(s), Enter) => {
            let vis = visible_sessions(s);
            if vis.is_empty() {
                return Action::None;
            }
            // Explicit Space marks win; with no marks Enter picks the cursor row as before.
            let mut chosen: Vec<usize> = if s.selected.is_empty() {
                Vec::new()
            } else {
                s.sessions
                    .iter()
                    .enumerate()
                    .filter(|(_, sess)| s.selected.contains(&sess.session_id))
                    .map(|(i, _)| i)
                    .collect()
            };
            if chosen.is_empty() {
                chosen.push(vis[clamp(s.cursor, vis.len())]);
            }
            app.selected_sessions = chosen.clone();
            // Categories screen with config defaults (§6.1 screen 3). `project` is forced off
            // only when none of the chosen sessions has a cwd and `o` did not set a workspace.
            let mut cat = app.category_defaults.clone();
            cat.cursor = 0;
            let any_cwd = chosen.iter().any(|&i| s.sessions[i].cwd.is_some());
            if !any_cwd && app.workspace_override.is_none() {
                cat.project_forced_off = true;
                cat.project = false;
            }
            app.nav_stack.push(cur);
            app.screen = Screen::Categories(cat);
            Action::None
        }

        // Screen 3: categories.
        (Screen::Categories(_), MoveUp | Char('k')) => {
            let len = match &cur {
                Screen::Categories(c) => category_names(c).len(),
                _ => 0,
            };
            if let Screen::Categories(c) = &mut app.screen {
                move_cursor(&mut c.cursor, -1, len);
            }
            Action::None
        }
        (Screen::Categories(_), MoveDown | Char('j')) => {
            let len = match &cur {
                Screen::Categories(c) => category_names(c).len(),
                _ => 0,
            };
            if let Screen::Categories(c) = &mut app.screen {
                move_cursor(&mut c.cursor, 1, len);
            }
            Action::None
        }
        (Screen::Categories(_), Char(' ')) => {
            if let Screen::Categories(c) = &mut app.screen {
                match c.cursor {
                    0 if !c.project_forced_off => c.project = !c.project,
                    1 => c.temp = !c.temp,
                    2 => c.home = !c.home,
                    3 => c.processes = !c.processes,
                    _ => {}
                }
            }
            Action::None
        }
        (Screen::Categories(_), Enter) => Action::StartScan,

        // Screen 4: scanning. Esc cancels (§6.1).
        (Screen::Scanning, Escape) => Action::CancelScan,

        // Screen 5: preview + confirmation.
        (Screen::Preview(p), _) if p.confirming => match key {
            Char(c) if parse_confirm(&c.to_string()) => {
                let selected: Vec<Candidate> = app
                    .screen_preview_rows()
                    .iter()
                    .filter(|r| r.toggleable && r.selected)
                    .filter_map(|r| r.candidate.clone())
                    .collect();
                Action::ApplySelected(selected)
            }
            _ => {
                if let Screen::Preview(p) = &mut app.screen {
                    p.confirming = false;
                }
                Action::None
            }
        },
        (Screen::Preview(_), MoveUp | Char('k')) => {
            if let Screen::Preview(p) = &mut app.screen {
                move_cursor(&mut p.cursor, -1, p.rows.len());
            }
            Action::None
        }
        (Screen::Preview(_), MoveDown | Char('j')) => {
            if let Screen::Preview(p) = &mut app.screen {
                move_cursor(&mut p.cursor, 1, p.rows.len());
            }
            Action::None
        }
        (Screen::Preview(_), Char(' ')) => {
            let at = match &cur {
                Screen::Preview(p) => clamp(p.cursor, p.rows.len()),
                _ => 0,
            };
            if let Screen::Preview(p) = &mut app.screen {
                if let Some(row) = p.rows.get_mut(at) {
                    if row.toggleable {
                        row.selected = !row.selected;
                    }
                }
            }
            Action::None
        }
        (Screen::Preview(_), Char('a')) => {
            // Toggle the whole section around the cursor (§6.1).
            if let Screen::Preview(p) = &mut app.screen {
                let at = clamp(p.cursor, p.rows.len());
                let mut start = at;
                while start > 0 && p.rows[start - 1].toggleable {
                    start -= 1;
                }
                let mut end = at;
                while end + 1 < p.rows.len() && p.rows[end + 1].toggleable {
                    end += 1;
                }
                for row in &mut p.rows[start..=end] {
                    if row.toggleable {
                        row.selected = true;
                    }
                }
            }
            Action::None
        }
        (Screen::Preview(_), Char('d')) => {
            let at = match &cur {
                Screen::Preview(p) => clamp(p.cursor, p.rows.len()),
                _ => 0,
            };
            if let Screen::Preview(p) = &mut app.screen {
                if let Some(row) = p.rows.get_mut(at) {
                    if row.candidate.is_some() || !row.detail_lines.is_empty() {
                        row.details_open = !row.details_open;
                    }
                }
            }
            Action::None
        }
        (Screen::Preview(_), Enter) => {
            if let Screen::Preview(p) = &mut app.screen {
                p.confirming = true;
            }
            Action::None
        }

        // Screen 6: result — any key returns to the previous screen or exits.
        (Screen::Result(_), _) => {
            if let Some(prev) = app.nav_stack.pop() {
                app.screen = prev;
                Action::None
            } else {
                Action::Quit
            }
        }

        // Screen 7: history (§6.1).
        (Screen::History(_), MoveUp | Char('k')) => {
            let len = match &cur {
                Screen::History(h) => h.rows.len(),
                _ => 0,
            };
            if let Screen::History(h) = &mut app.screen {
                move_cursor(&mut h.cursor, -1, len);
            }
            Action::None
        }
        (Screen::History(_), MoveDown | Char('j')) => {
            let len = match &cur {
                Screen::History(h) => h.rows.len(),
                _ => 0,
            };
            if let Screen::History(h) = &mut app.screen {
                move_cursor(&mut h.cursor, 1, len);
            }
            Action::None
        }
        (Screen::History(h), _) if h.confirming_purge => match key {
            Char(c) if parse_confirm(&c.to_string()) => {
                let id = match &app.screen {
                    Screen::History(h) => h.rows.get(h.cursor).map(|r| r.txn_id.clone()),
                    _ => None,
                };
                match id {
                    Some(id) => Action::PurgeTxn(id),
                    None => Action::None,
                }
            }
            _ => {
                if let Screen::History(h) = &mut app.screen {
                    h.confirming_purge = false;
                }
                Action::None
            }
        },
        (Screen::History(_), Enter) => {
            let id = match &app.screen {
                Screen::History(h) => h.cursor,
                _ => 0,
            };
            Action::OpenTxnDetail(id)
        }
        (Screen::History(_), Char('r')) => {
            let id = match &app.screen {
                Screen::History(h) => h.rows.get(h.cursor).map(|r| r.txn_id.clone()),
                _ => None,
            };
            match id {
                Some(id) => Action::RestoreTxn(id),
                None => Action::None,
            }
        }
        (Screen::History(_), Char('p')) => {
            if let Screen::History(h) = &mut app.screen {
                h.confirming_purge = !h.rows.is_empty();
            }
            Action::None
        }

        // Detail screen: Esc goes back, other keys are ignored.
        (Screen::Detail { .. }, _) => {
            if matches!(key, Escape | Enter) {
                if let Some(prev) = app.nav_stack.pop() {
                    app.screen = prev;
                    Action::None
                } else {
                    Action::Quit
                }
            } else {
                Action::None
            }
        }

        // Generic: Esc pops the navigation stack, `q` exits (§6.1).
        (_, Escape) => {
            if let Some(prev) = app.nav_stack.pop() {
                app.screen = prev;
                Action::None
            } else {
                Action::Quit
            }
        }
        (_, Char('q')) => Action::Quit,
        _ => Action::None,
    }
}

impl App {
    fn screen_preview_rows(&self) -> Vec<PreviewRow> {
        match &self.screen {
            Screen::Preview(p) => p.rows.clone(),
            _ => Vec::new(),
        }
    }
}

/// Key events abstracted from crossterm so the reducer stays dependency-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    MoveUp,
    MoveDown,
    Enter,
    Escape,
    Quit,
    Backspace,
    Char(char),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::harness_list(vec![
            HarnessItem {
                id: "a".into(),
                display_name: "A".into(),
                installed: true,
                session_count: Some(1),
                data_roots: vec![],
            },
            HarnessItem {
                id: "b".into(),
                display_name: "B".into(),
                installed: false,
                session_count: None,
                data_roots: vec![],
            },
        ])
    }

    #[test]
    fn harness_navigation_wraps_within_bounds() {
        let mut a = app();
        update(&mut a, KeyEvent::MoveDown);
        match a.screen {
            Screen::Harness { cursor, .. } => assert_eq!(cursor, 1),
            _ => panic!(),
        }
        for _ in 0..5 {
            update(&mut a, KeyEvent::MoveUp);
        }
        match a.screen {
            Screen::Harness { cursor, .. } => assert_eq!(cursor, 0),
            _ => panic!(),
        }
    }

    #[test]
    fn enter_on_harness_opens_it() {
        let mut a = app();
        update(&mut a, KeyEvent::MoveDown);
        match update(&mut a, KeyEvent::Enter) {
            Action::OpenHarness(1) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn enter_on_history_row_opens_history() {
        let mut a = app(); // 2 items → rows: 0,1 harnesses, 2 history, 3 exit
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::MoveDown);
        match update(&mut a, KeyEvent::Enter) {
            Action::OpenHistory => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn enter_on_exit_row_quits() {
        let mut a = app();
        for _ in 0..3 {
            update(&mut a, KeyEvent::MoveDown);
        }
        assert!(matches!(update(&mut a, KeyEvent::Enter), Action::Quit));
    }

    #[test]
    fn quit_key() {
        let mut a = app();
        assert!(matches!(update(&mut a, KeyEvent::Quit), Action::Quit));
    }

    #[test]
    fn escape_without_stack_quits_with_stack_pops() {
        let mut a = app();
        update(&mut a, KeyEvent::Char('h')); // pushes harness screen, returns OpenHistory
        match update(&mut a, KeyEvent::Escape) {
            Action::None => {}
            other => panic!("{other:?}"),
        }
        assert!(matches!(a.screen, Screen::Harness { .. }));
        assert!(matches!(update(&mut a, KeyEvent::Escape), Action::Quit));
    }

    #[test]
    fn confirm_parsing() {
        assert!(parse_confirm("y"));
        assert!(parse_confirm("YES"));
        assert!(!parse_confirm(""));
        assert!(parse_confirm("да"));
        assert!(!parse_confirm("n"));
    }

    #[test]
    fn category_defaults_and_forced_project() {
        let c = CategoriesScreen::default();
        assert!(c.project && c.temp && c.processes && !c.home);
    }

    #[test]
    fn categories_toggle_and_forced_off() {
        let mut a = app();
        // Open session screen with no sessions → force categories directly.
        a.screen = Screen::Categories(CategoriesScreen::default());
        update(&mut a, KeyEvent::Char(' ')); // toggle project off
        match a.screen {
            Screen::Categories(ref c) => assert!(!c.project),
            _ => panic!(),
        }
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::Char(' ')); // temp off
        match a.screen {
            Screen::Categories(ref c) => assert!(!c.temp),
            _ => panic!(),
        }
    }

    #[test]
    fn session_search_filters_and_enter_opens_categories() {
        use crate::model::SessionSummary;
        let mk = |id: &str, title: &str| SessionSummary {
            harness_id: "h".into(),
            session_id: id.into(),
            title: Some(title.into()),
            cwd: Some(std::path::PathBuf::from("/tmp/proj")),
            created_at_ms: 0,
            updated_at_ms: 1,
            storage_ref: String::new(),
            parent_session_id: None,
            message_count: Some(3),
            archived: false,
        };
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk("s1", "alpha"), mk("s2", "beta")],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        // Type "/alph" → only the alpha session matches.
        update(&mut a, KeyEvent::Char('/'));
        for c in "alph".chars() {
            update(&mut a, KeyEvent::Char(c));
        }
        assert_eq!(
            visible_sessions(match &a.screen {
                Screen::Session(s) => s,
                _ => panic!(),
            })
            .len(),
            1
        );
        // First Enter finishes the search input; second Enter opens categories.
        update(&mut a, KeyEvent::Enter);
        match update(&mut a, KeyEvent::Enter) {
            Action::None => {}
            other => panic!("{other:?}"),
        }
        assert!(matches!(a.screen, Screen::Categories(_)));
    }

    #[test]
    fn session_without_cwd_forces_project_off() {
        use crate::model::SessionSummary;
        let s = SessionSummary {
            harness_id: "h".into(),
            session_id: "s1".into(),
            title: None,
            cwd: None,
            created_at_ms: 0,
            updated_at_ms: 1,
            storage_ref: String::new(),
            parent_session_id: None,
            message_count: None,
            archived: false,
        };
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![s],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Enter);
        match a.screen {
            Screen::Categories(ref c) => {
                assert!(c.project_forced_off && !c.project && c.temp && c.processes);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn preview_toggle_and_section_toggle() {
        let mut a = app();
        let rows = vec![
            PreviewRow {
                toggleable: false,
                selected: false,
                details_open: false,
                label: "hdr".into(),
                detail_lines: vec![],
                candidate: None,
            },
            PreviewRow {
                toggleable: true,
                selected: false,
                details_open: false,
                label: "r1".into(),
                detail_lines: vec!["x".into()],
                candidate: None,
            },
            PreviewRow {
                toggleable: true,
                selected: false,
                details_open: false,
                label: "r2".into(),
                detail_lines: vec![],
                candidate: None,
            },
        ];
        a.screen = Screen::Preview(PreviewScreen { rows, cursor: 1, confirming: false });
        update(&mut a, KeyEvent::Char('a')); // select whole section
        if let Screen::Preview(ref p) = a.screen {
            assert!(p.rows[1].selected && p.rows[2].selected);
        } else {
            panic!();
        }
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::Char(' ')); // toggle r2 off
        if let Screen::Preview(ref p) = a.screen {
            assert!(p.rows[1].selected && !p.rows[2].selected);
        } else {
            panic!();
        }
    }

    #[test]
    fn preview_confirm_yields_apply() {
        let mut a = app();
        let cand = Candidate::Process(crate::model::ProcessCandidate {
            id: "proc:1:2".into(),
            kind: crate::model::CandidateKind::Process,
            confidence: Confidence::Obvious,
            selected_by_default: true,
            pid: 1,
            start_time_ms: 2,
            name: "node.exe".into(),
            cmdline: "node server.js".into(),
            cwd: None,
            reasons: vec![],
        });
        let rows = vec![PreviewRow {
            toggleable: true,
            selected: true,
            details_open: false,
            label: "p".into(),
            detail_lines: vec![],
            candidate: Some(cand),
        }];
        a.screen = Screen::Preview(PreviewScreen { rows, cursor: 0, confirming: false });
        update(&mut a, KeyEvent::Enter); // confirm prompt
        match update(&mut a, KeyEvent::Char('y')) {
            Action::ApplySelected(v) => assert_eq!(v.len(), 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn preview_confirm_decline_keeps_screen() {
        let mut a = app();
        a.screen = Screen::Preview(PreviewScreen { rows: vec![], cursor: 0, confirming: true });
        match update(&mut a, KeyEvent::Char('n')) {
            Action::None => {}
            other => panic!("{other:?}"),
        }
        if let Screen::Preview(ref p) = a.screen {
            assert!(!p.confirming);
        } else {
            panic!();
        }
    }

    #[test]
    fn history_purge_flow() {
        let mut a = app();
        a.screen = Screen::History(HistoryScreen {
            rows: vec![HistoryRow {
                txn_id: "t1".into(),
                created_at: String::new(),
                harness_id: "h".into(),
                items: 0,
                bytes: 0,
                status: "ok".into(),
            }],
            cursor: 0,
            confirming_purge: false,
        });
        update(&mut a, KeyEvent::Char('p'));
        match update(&mut a, KeyEvent::Char('y')) {
            Action::PurgeTxn(id) => assert_eq!(id, "t1"),
            other => panic!("{other:?}"),
        }
    }

    fn mk_session(id: &str, cwd: Option<&str>) -> crate::model::SessionSummary {
        crate::model::SessionSummary {
            harness_id: "h".into(),
            session_id: id.into(),
            title: Some(format!("title {id}")),
            cwd: cwd.map(PathBuf::from),
            created_at_ms: 0,
            updated_at_ms: 1,
            storage_ref: String::new(),
            parent_session_id: None,
            message_count: Some(1),
            archived: false,
        }
    }

    #[test]
    fn session_space_marks_multiple_and_enter_selects_all_marked() {
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", Some("/p1")), mk_session("s2", Some("/p2")), mk_session("s3", None)],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Char(' ')); // mark s1
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::Char(' ')); // mark s2
        match a.screen {
            Screen::Session(ref s) => {
                assert!(s.selected.contains("s1") && s.selected.contains("s2") && !s.selected.contains("s3"));
            }
            _ => panic!(),
        }
        update(&mut a, KeyEvent::Enter);
        assert_eq!(a.selected_sessions, vec![0, 1]);
        match a.screen {
            Screen::Categories(ref c) => assert!(c.project && !c.project_forced_off),
            _ => panic!(),
        }
        // Esc returns to the session screen with marks preserved.
        update(&mut a, KeyEvent::Escape);
        match a.screen {
            Screen::Session(ref s) => {
                assert_eq!(s.selected.len(), 2);
                assert_eq!(s.cursor, 1);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn session_multi_select_without_any_cwd_forces_project_off() {
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", None), mk_session("s2", None)],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Char('a')); // mark all visible
        update(&mut a, KeyEvent::Char('a')); // unmark all visible
        match a.screen {
            Screen::Session(ref s) => assert!(s.selected.is_empty()),
            _ => panic!(),
        }
        update(&mut a, KeyEvent::Char(' '));
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::Char(' '));
        update(&mut a, KeyEvent::Enter);
        assert_eq!(a.selected_sessions, vec![0, 1]);
        match a.screen {
            Screen::Categories(ref c) => assert!(c.project_forced_off && !c.project),
            _ => panic!(),
        }
    }

    #[test]
    fn session_select_all_respects_search_filter() {
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", Some("/p1")), mk_session("s2", Some("/p2"))],
            show_subs: false,
            query: "s2".into(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Char('a'));
        match a.screen {
            Screen::Session(ref s) => {
                assert!(s.selected.contains("s2") && !s.selected.contains("s1"));
            }
            _ => panic!(),
        }
        update(&mut a, KeyEvent::Enter);
        assert_eq!(a.selected_sessions, vec![1]);
    }

    #[test]
    fn session_marks_persist_across_search_and_follow_list_order() {
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", Some("/p1")), mk_session("s2", Some("/p2")), mk_session("s3", Some("/p3"))],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        // Mark s3 first, then s1: selection order at Enter must still follow the session list.
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::MoveDown);
        update(&mut a, KeyEvent::Char(' '));
        update(&mut a, KeyEvent::MoveUp);
        update(&mut a, KeyEvent::MoveUp);
        update(&mut a, KeyEvent::Char(' '));
        match a.screen {
            Screen::Session(ref s) => {
                assert!(s.selected.contains("s1") && s.selected.contains("s3") && !s.selected.contains("s2"))
            }
            _ => panic!(),
        }
        // Search "s2" (matches title s2 only): marks stay even for hidden sessions.
        update(&mut a, KeyEvent::Char('/'));
        for c in "s2".chars() {
            update(&mut a, KeyEvent::Char(c));
        }
        match a.screen {
            Screen::Session(ref s) => {
                assert_eq!(s.selected.len(), 2);
                assert_eq!(visible_sessions(s).len(), 1);
            }
            _ => panic!(),
        }
        update(&mut a, KeyEvent::Enter); // finish typing
        update(&mut a, KeyEvent::Enter); // open categories for the explicitly marked sessions
        assert_eq!(a.selected_sessions, vec![0, 2]);
        assert!(matches!(a.screen, Screen::Categories(_)));
        // Esc returns to the session screen with marks and the search still intact.
        update(&mut a, KeyEvent::Escape);
        match a.screen {
            Screen::Session(ref s) => {
                assert!(s.selected.contains("s1") && s.selected.contains("s3"));
                assert_eq!(s.query, "s2");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn session_space_toggles_off_and_ignores_empty_filter() {
        let mut a = app();
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", Some("/p1"))],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Char(' '));
        match a.screen {
            Screen::Session(ref s) => assert!(s.selected.contains("s1")),
            _ => panic!(),
        }
        update(&mut a, KeyEvent::Char(' '));
        match a.screen {
            Screen::Session(ref s) => assert!(s.selected.is_empty()),
            _ => panic!(),
        }
        // No visible sessions: Space and Enter are no-ops, the screen does not change.
        if let Screen::Session(s) = &mut a.screen {
            s.query = "nomatch".into();
        }
        update(&mut a, KeyEvent::Char(' '));
        assert!(matches!(update(&mut a, KeyEvent::Enter), Action::None));
        match a.screen {
            Screen::Session(ref s) => assert!(s.selected.is_empty()),
            _ => panic!(),
        }
    }

    #[test]
    fn session_workspace_override_keeps_project_enabled_without_cwd() {
        let mut a = app();
        a.workspace_override = Some(PathBuf::from("/override"));
        a.screen = Screen::Session(SessionScreen {
            sessions: vec![mk_session("s1", None), mk_session("s2", None)],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        update(&mut a, KeyEvent::Char('a'));
        update(&mut a, KeyEvent::Enter);
        assert_eq!(a.selected_sessions, vec![0, 1]);
        match a.screen {
            Screen::Categories(ref c) => assert!(c.project && !c.project_forced_off),
            _ => panic!(),
        }
    }

    #[test]
    fn preview_toggle_semantics() {
        let report = ScanReport {
            version: 1,
            scan_id: "s".into(),
            harness_id: "h".into(),
            session_id: None,
            session_ids: Vec::new(),
            workspace_root: None,
            categories: vec![],
            mode: crate::model::ScanMode::PostHoc,
            window: None,
            candidates: Vec::new(),
            protected_work: Vec::new(),
            notes: Vec::new(),
            warnings: Vec::new(),
            stats: crate::model::ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 },
            created_at: String::new(),
        };
        let rows = build_preview_rows(&report);
        assert!(rows.is_empty());
    }
}
