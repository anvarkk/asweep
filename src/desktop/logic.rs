//! Pure helpers for the desktop frontend (§desktop): everything here is egui-free and unit
//! tested headlessly. Domain logic stays in `asweep_lib`; this module only adapts library data
//! to GUI state and prepares worker payloads.

use std::path::PathBuf;

use asweep_lib::adapters::AdapterStatus;
use asweep_lib::model::{Category, SessionSummary};
use asweep_lib::tui::state::{App, HarnessItem, Screen};

/// Map adapter probe statuses to harness rows (screen 1). Pure.
pub fn harness_items(statuses: &[AdapterStatus]) -> Vec<HarnessItem> {
    statuses
        .iter()
        .map(|s| HarnessItem {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            installed: s.installed,
            session_count: s.session_count,
            data_roots: s.data_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        })
        .collect()
}

/// Owned payload for the scan worker (§desktop rule 3): no borrows across threads.
#[derive(Debug)]
pub struct ScanPlan {
    pub harness_id: String,
    pub sessions: Vec<SessionSummary>,
    pub categories: Vec<Category>,
    pub workspace_override: Option<PathBuf>,
}

/// Categories enabled on the categories screen, honouring `project_forced_off` (same rule as
/// the TUI). Pure.
pub fn active_categories(screen: &Screen) -> Vec<Category> {
    let mut out = Vec::new();
    if let Screen::Categories(c) = screen {
        if c.project && !c.project_forced_off {
            out.push(Category::Project);
        }
        if c.temp {
            out.push(Category::Temp);
        }
        if c.home {
            out.push(Category::Home);
        }
        if c.processes {
            out.push(Category::Processes);
        }
    }
    out
}

/// Build the scan worker payload from the current app state. `None` when no session is chosen
/// or the categories screen is not open (mirrors TUI `begin_scan`). Pure.
pub fn build_scan_plan(app: &App, harness_id: &str, sessions: &[SessionSummary]) -> Option<ScanPlan> {
    let chosen: Vec<SessionSummary> = app.selected_sessions.iter().filter_map(|&i| sessions.get(i).cloned()).collect();
    if chosen.is_empty() {
        return None;
    }
    Some(ScanPlan {
        harness_id: harness_id.to_string(),
        sessions: chosen,
        categories: active_categories(&app.screen),
        workspace_override: app.workspace_override.clone(),
    })
}

/// Show an informational detail screen on top of the navigation stack (TUI `push_detail`). Pure.
pub fn show_detail(app: &mut App, title: &str, lines: Vec<String>) {
    let prev = std::mem::replace(
        &mut app.screen,
        Screen::Detail { title: title.to_string(), lines, back_hint: "Esc — назад".to_string() },
    );
    app.nav_stack.push(prev);
}

/// Handle a failed/aborted scan worker result: drop the transient Scanning screen and show the
/// error on top of the previous one (TUI `scan_error_detail`). Pure.
pub fn scan_error(app: &mut App, message: String) {
    app.screen = app.nav_stack.pop().unwrap_or_else(|| Screen::Categories(Default::default()));
    show_detail(app, "Скан", vec![message]);
}

/// Human-readable item status (TUI `status_word`). Pure.
pub fn status_word(s: asweep_lib::model::transaction::ItemStatus) -> &'static str {
    use asweep_lib::model::transaction::ItemStatus::*;
    match s {
        Pending => "ожидает",
        Quarantined => "в корзине",
        Restored => "восстановлен",
        Purged => "удалён",
        Failed => "ошибка",
    }
}

/// Truncate to at most `max` chars with an ellipsis (TUI `truncate`). Pure.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use asweep_lib::adapters::AdapterSourceKind;
    use asweep_lib::tui::state::{CategoriesScreen, SessionScreen};
    use std::collections::HashSet;

    fn status(id: &str, installed: bool, count: Option<u32>) -> AdapterStatus {
        AdapterStatus {
            id: id.into(),
            display_name: format!("Harness {id}"),
            source: AdapterSourceKind::Builtin,
            installed,
            data_roots: vec![PathBuf::from("/roots")],
            session_count: count,
            notes: Vec::new(),
            error: None,
        }
    }

    #[test]
    fn harness_items_maps_probe_statuses() {
        let items = harness_items(&[status("opencode", true, Some(7)), status("codex", false, None)]);
        assert_eq!(items.len(), 2);
        assert!(items[0].installed && items[0].session_count == Some(7));
        assert_eq!(items[0].data_roots, vec!["/roots"]);
        assert!(!items[1].installed && items[1].session_count.is_none());
    }

    fn session(id: &str, cwd: Option<&str>) -> SessionSummary {
        SessionSummary {
            harness_id: "h".into(),
            session_id: id.into(),
            title: Some(format!("t{id}")),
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
    fn build_scan_plan_requires_selection_and_honours_forced_categories() {
        let sessions = vec![session("s1", None)];
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Categories(CategoriesScreen { project: true, ..Default::default() });

        // No selection → no plan.
        assert!(build_scan_plan(&app, "h", &sessions).is_none());

        // Selecting session index 0 with project forced off drops the project category.
        app.selected_sessions = vec![0];
        let mut cat = CategoriesScreen { project: true, project_forced_off: true, ..Default::default() };
        cat.home = true;
        app.screen = Screen::Categories(cat);
        let plan = build_scan_plan(&app, "h", &sessions).expect("plan");
        assert_eq!(plan.harness_id, "h");
        assert_eq!(plan.sessions.len(), 1);
        assert!(!plan.categories.contains(&Category::Project));
        assert!(plan.categories.contains(&Category::Temp) && plan.categories.contains(&Category::Home));
    }

    #[test]
    fn show_detail_pushes_navigation_and_scan_error_restores_screen() {
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Scanning;
        scan_error(&mut app, "boom".into());
        match &app.screen {
            Screen::Detail { title, lines, .. } => {
                assert_eq!(title, "Скан");
                assert_eq!(lines[0], "boom");
            }
            other => panic!("{other:?}"),
        }
        // The transient Scanning screen was replaced; nav stack holds the categories fallback.
        assert_eq!(app.nav_stack.len(), 1);
        assert!(matches!(app.nav_stack[0], Screen::Categories(_)));
    }

    #[test]
    fn status_words_and_truncate() {
        use asweep_lib::model::transaction::ItemStatus::*;
        assert_eq!(status_word(Quarantined), "в корзине");
        assert_eq!(truncate("abcd", 4), "abcd");
        assert_eq!(truncate("abcde", 3), "ab…");
    }

    #[test]
    fn session_screen_defaults_are_usable_for_plan() {
        let mut app = App::harness_list(Vec::new());
        app.screen = Screen::Session(SessionScreen {
            sessions: vec![session("s1", Some("/p"))],
            show_subs: false,
            query: String::new(),
            typing: None,
            input_buf: String::new(),
            cursor: 0,
            selected: HashSet::new(),
        });
        // Enter on the session screen selects the cursor row (reducer), then categories open.
        asweep_lib::tui::state::update(&mut app, asweep_lib::tui::state::KeyEvent::Enter);
        assert!(matches!(app.screen, Screen::Categories(_)));
        let plan = build_scan_plan(&app, "h", &[session("s1", Some("/p"))]).expect("plan");
        assert_eq!(plan.sessions[0].session_id, "s1");
    }
}
