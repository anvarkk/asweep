# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.0] - 2026-12-20

Desktop GUI, app icon, release archives that include the GUI, plain-language README.

### Added

- **App icon** (`assets/icon.svg`): flat three-stroke sweep mark (upper/lower gray, middle
  amber) on a graphite tile; pre-rendered to `assets/icon.ico` and `assets/icon-64.rgba`.
  `build.rs` embeds the `.ico` into the Windows executables (MSVC `rc` or GNU `windres`), and
  `asweep-desktop` also sets it as the window/taskbar icon at runtime.
- **Release archives now include the desktop GUI**: the release workflow builds
  `asweep-desktop` for Windows, Linux and macOS, adds it (plus `assets/icon.*`) to each
  archive, and the README leads with download-and-run instructions for the GUI.
- **Optional desktop GUI (`asweep-desktop`, feature `desktop`)**: native `eframe/egui` window
  over `asweep_lib` and the TUI state reducer — harness list, session search/multi-select with
  correct cursor mapping under filters, sub-sessions, workspace override, categories, worker
  scan with cancel, preview/confirm, result, history, restore, purge and Doctor (refreshable,
  with fallback when a worker exits unexpectedly). Logs/scans are persisted; Windows release
  builds use the GUI subsystem (no console). CLI builds remain free of eframe dependencies.
  Tests cover pure GUI helpers; build with `--features desktop`.
- **Desktop GUI redesign ("night workshop")**: dark graphite palette with a single warm amber
  accent, bundled IBM Plex Sans (Regular/Medium) and IBM Plex Mono under SIL OFL 1.1
  (`src/desktop/fonts/`), flat layout with a 248px sidebar of workflow steps, status bar
  with progress dot/version, and a per-screen action footer. Painter-drawn buttons, checkboxes,
  keycap hints and the flat three-stroke sweep mark; history rows show transaction, status,
  time, harness, item count and size; result shows four stat cards and a copyable restore
  command; Doctor is restyled. Preview has a header toggle "Выбрать все" / "Снять выбор" for all
  candidates (independent of the TUI's per-section `a` key). Keyboard: arrows/Enter/Space/Esc/y/n routed through the reducer
  when no text field has focus, `Ctrl+F` focuses session search; row clicks move the cursor,
  checkboxes toggle, double-click acts as Enter. Pure formatting/pluralization helpers are
  covered by tests.
- **Harness aliases** in `--harness`: `bionic`, `lmstudio`, `lm studio` → `lm-studio`, `agy` →
  `antigravity`, `dsh` → `deepseek-harness`, `claude` → `claude-code`.
- **LM Studio Bionic adapter (`lm-studio`)**: discovers the LM Studio home via `LMSTUDIO_HOME`,
  `~/.lmstudio-home-pointer`, `~/.cache/lm-studio` or `~/.lmstudio`; reads per-project
  `apps/bionic/projects/*/.internal/ng-sessions.sqlite` strictly read-only. Sessions are rebuilt
  by walking `chat_entries.previous_id` from the committed head; sub-sessions are listed with
  `--all`. File operations come from the `global_checkpoint_log` journal (created/modified/
  deleted) with tool-call fallback; shell tools become `CommandHint`s. Includes synthetic
  fixture tests (checkpoint/journal precedence, subagent filtering, home resolution, read-only).
- Multi-session selection: in the TUI session screen `Space` marks several sessions, `a`
  toggles all visible ones, and `Enter` scans the marked set; `scan`/`clean` accept several
  `--session` selectors (comma-separated or repeated flag). Reports from all selected sessions
  of a harness are merged into one `ScanReport` (`session_ids`) and `clean --yes` / the TUI
  preview applies them in a single quarantine transaction.
- Tests for multi-selection and TUI rendering: `TestBackend` render tests for the session
  screen (marks, cursor, selected counter, search title), forced-off `project` explanation and
  preview; reducer edge cases (marks persist across search, selection follows list order,
  workspace override); merged-report tests (evidence/reason union, process dedup, differing
  workspace roots); CLI tests for duplicate selectors, a shared file written by two sessions,
  and an unknown selector in a multi-selector list.

## [0.2.0] - 2026-12-18

First public release: a single native Rust CLI/TUI binary (`asweep`, with the `agentsweep`
alias) that cleans up after AI coding agent harnesses.

### Added

- **Harnesses:** built-in read-only adapters for OpenCode, Claude Code, Codex, DeepSeek
  Harness, Kimi and Antigravity; external sidecar adapters discovered from
  `<configDir>/adapters` (`asweep-adapter-<id>`).
- **Categories:** `project`, `temp` (bounded walk, nested temp roots, own storage excluded),
  `home` (trace paths only, off by default), `processes` (wrapper descendants plus post-hoc
  review candidates).
- **Modes:** post-hoc scan, baseline wrapper (`asweep run`) for project/temp/home/process
  attribution, and `--auto`/`--review`/`--no-clean`/`--json` wrapper options.
- **Safe cleanup:** built-in deny list, realpath containment, symlink/junction exclusion,
  `.asweepignore`, revalidation by size+mtime or directory snapshot, `changed-since-scan` and
  `skipped: locked` paths, nested-candidate collapsing.
- **Quarantine:** per-transaction folders under `<dataDir>/quarantine/<txnId>`, journal in
  `<dataDir>/journal/<txnId>.json`, `restore` (with `--only`), `history`, `purge`
  (`--older-than`, `--txn`, `--yes`), reconcile of interrupted transactions, and a guard
  against cleaning during an active `run`.
- **TUI:** ratatui/crossterm interface for harness → session → categories → scan → preview →
  result/history, Russian UI, ASCII mode and `NO_COLOR` support.
- **CLI:** `tui`, `list`, `adapters list`, `scan`, `clean`, `run`, `restore`, `history`,
  `purge`, `doctor`, with a uniform `--json` envelope and exit codes 0/1/2/3.
- **Docs and tooling:** README in Russian and English, resource measurement scripts
  (`scripts/measure.ps1`, `scripts/measure.sh`), synthetic fixtures and 126 tests, sidecar
  adapter example (`examples/adapters/fs-notes`), GitHub Actions CI and a release workflow
  publishing prebuilt archives (Windows x64, Linux x64, macOS arm64/x64) with
  `SHA256SUMS.txt`.

### Known limitations

- `run` idle RSS is ~13 MB (target ≤ 8 MB, cap 15 MB).
- TUI is covered by state-reducer unit tests; no automated render test (`TestBackend`) yet.
- Linux/macOS builds are verified in CI; primary development and benchmarks are on Windows x64.

[Unreleased]: https://github.com/anvarkk/asweep/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/anvarkk/asweep/releases/tag/v0.3.0
[0.2.0]: https://github.com/anvarkk/asweep/releases/tag/v0.2.0
