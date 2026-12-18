# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Multi-session selection: in the TUI session screen `Space` marks several sessions, `a`
  toggles all visible ones, and `Enter` scans the marked set; `scan`/`clean` accept several
  `--session` selectors (comma-separated or repeated flag). Reports from all selected sessions
  of a harness are merged into one `ScanReport` (`session_ids`) and `clean --yes` / the TUI
  preview applies them in a single quarantine transaction.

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

[Unreleased]: https://github.com/anvarkk/asweep/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/anvarkk/asweep/releases/tag/v0.2.0
