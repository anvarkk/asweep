# asweep (agentsweep)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)

**English** · [Русский](README.md)

A single native Rust CLI/TUI binary that finds and removes the junk left behind after an AI
coding agent harness (OpenCode, Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity) runs:
temporary files in your project, temp files, home-directory paths referenced by the session
trace, and lingering background processes. Everything that qualifies is moved to a built-in
quarantine with a journal, restore, and permanent purge.

> asweep really moves/deletes files. Preview first: dry-run is the default, and `review`
> candidates are only applied on explicit opt-in (`--include-review` or TUI selection).

## Download

Prebuilt binaries are published on [GitHub Releases](https://github.com/anvarkk/asweep/releases):

| Platform | File |
|---|---|
| Windows x64 | `asweep-<version>-x86_64-pc-windows-msvc.zip` (`asweep.exe`, `agentsweep.exe`) |
| Linux x64 | `asweep-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `asweep-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `asweep-<version>-x86_64-apple-darwin.tar.gz` |

Unpack the archive and run `asweep` — neither Rust nor Node is required. On Windows,
double-clicking `asweep.exe` opens the interactive TUI; from a terminal use `.\asweep.exe`.
On Linux/macOS run `chmod +x asweep agentsweep` if needed.

Checksums are published next to the archives in `SHA256SUMS.txt`:

```sh
sha256sum -c SHA256SUMS.txt                # Linux
shasum -a 256 -c SHA256SUMS.txt            # macOS
```

```powershell
Get-FileHash .\asweep-*.zip -Algorithm SHA256   # Windows PowerShell — compare with SHA256SUMS.txt
```

First run: `asweep doctor` shows the environment and detected adapters; `asweep` opens the TUI.
A TUI scan changes nothing until you confirm in the preview (`review` candidates are not
selected by default).

## Build

Requires Rust stable (≥ 1.85; `rust-toolchain.toml` pins the channel).

```sh
cargo build --release          # target/release/asweep(.exe) (+ agentsweep — same tool)
cargo build --release --features desktop --bin asweep-desktop   # optional GUI (eframe/egui)
cargo test                     # unit, CLI and integration tests (all inside temp directories)
cargo test --all-targets       # also builds/checks the examples
cargo build --release --example asweep-adapter-fsnotes   # external adapter example
```

On Windows the MSVC toolchain (`stable-x86_64-pc-windows-msvc`) is recommended. With the GNU
toolchain `dlltool.exe` (e.g. from `C:\mingw64\bin`) must be in `PATH` for `getrandom` to build.

## Desktop GUI (optional)

A native `eframe/egui` window, built behind the `desktop` Cargo feature; plain CLI builds
do not compile it:

```sh
cargo build --release --features desktop --bin asweep-desktop
./target/release/asweep-desktop          # Windows: .\target\release\asweep-desktop.exe
```

The window covers the same flow as the TUI: harness selection, session search and
multi-selection (including sub-sessions), workspace override, categories, background scan
with cancel, preview with confirmation, result, cleaning history, restore, purge and Doctor.
It reuses the TUI state reducer and `asweep_lib`, so the read-only and safety rules for
harness storage are unchanged. On Windows the release build opens without a console window.

The visual language is a quiet graphite "night workshop" with a single amber accent; IBM Plex
Sans/Mono fonts are embedded in the binary (SIL OFL 1.1, `src/desktop/fonts/OFL.txt`). Keys:
`↑`/`↓`, `Enter`, `Space`, `Esc`, `y`/`n` behave as in the TUI, `Ctrl+F` focuses session search;
a row click moves the cursor, a checkbox toggles the mark, and double-click acts as `Enter`.

## Quick start

```sh
asweep doctor                              # check environment: folders, permissions, adapters, git
asweep                                     # interactive TUI: harness → session → categories → scan
asweep-desktop                             # same flow in a native window (built with --features desktop)
asweep list --harness opencode             # list OpenCode sessions (read-only)
asweep scan --harness opencode --session last          # post-hoc scan of the last session
asweep scan --harness opencode --session ses_a,ses_b   # scan several sessions as one report
asweep clean --harness opencode --session last         # dry-run: what would be moved
asweep clean --harness opencode --session last --yes   # apply obvious candidates
asweep run -- opencode                     # wrapper: baseline → run agent → scan → clean
asweep restore <txnId>                     # roll a transaction back from quarantine
asweep history                             # list transactions
asweep purge                               # dry-run purging old quarantine entries
```

asweep **never writes** to real harness storage: SQLite is opened with
`SQLITE_OPEN_READ_ONLY`, JSONL/zstd streams are read-only.

## Commands and flags

| Command | Purpose |
|---|---|
| `asweep` / `asweep tui [--ascii]` | Interactive TUI |
| `list [--harness h] [--all] [--json]` | Harness sessions (`--all` includes subagents/archived) |
| `adapters list [--json]` | Built-in and external (sidecar) adapter status |
| `scan [--harness h] [--session id[,id...]\|last] [--cwd dir] [--categories a,b] [--include-review] [--json]` | Scan only, changes nothing (multiple sessions: comma-separated or repeated `--session`) |
| `clean ... [--yes] [--include-review]` | Scan + apply; dry-run without `--yes` |
| `run [--auto] [--review] [--no-clean] [--harness auto\|none\|id] [--json] -- <cmd...>` | Agent wrapper |
| `restore <txnId> [--only path] [--json]` | Restore from quarantine |
| `history [--limit N] [--json]` | Transactions |
| `purge [--older-than 30d\|12h\|2w] [--txn id] [--yes] [--json]` | Permanent deletion (dry-run without `--yes` in non-TTY) |
| `doctor [--json]` | Environment check |

Common flags: `--json` (single envelope `{ok, command, version, data, warnings}`), `--no-color`,
`--verbose`, `--quiet`, `--version`, `--help`.

**Exit codes:** 0 — success; 1 — runtime error; 2 — usage error (unknown harness/session/flag);
3 — partial success (some candidates skipped); `run` returns the agent's exit code
(signal → `128+n`).

**Categories:** `project` (default on), `temp` (on), `home` (off), `processes` (on). If none of
the selected sessions has a `cwd`, `project` cannot be scanned unless `--cwd` is given.

## TUI keys

- **Harness:** `↑/↓` or `j/k`, `Enter` — select, `h` — history, `q`/`Esc` — quit.
- **Sessions:** `Space` — mark/unmark several sessions, `a` — mark all visible (again to
  unmark); `Enter` — scan the marked sessions (or the cursor row when nothing is marked);
  `/` — search title/path (confirm with `Enter`); `s` — toggle subagents; `o` — change
  workspace; `r` — refresh; `Esc` — back. Multiple sessions are scanned together and applied
  in one transaction.
- **Categories:** `Space` — toggle, `Enter` — scan, `Esc` — back.
- **Scan:** progress; `Esc` — cancel (nothing is applied).
- **Preview:** `Space` — toggle candidate; `a` — whole section; `d` — details (path/size/
  evidence); `Enter` — confirm `[y/N]`; `Esc` — back.
- **Result:** transaction id, moved/skipped items, hint `asweep restore <txnId>`.
- **History:** `Enter` — details; `r` — restore; `p` — purge with confirmation.

Colors are disabled via `NO_COLOR` or `--no-color`; `ui.ascii=true`/`--ascii` uses ASCII glyphs
(`[x]`, `[ ]`, `>`). `Ctrl+C` leaves raw mode cleanly and does not abandon children.

## Adapters and sidecar protocol

Built-in: `opencode` (SQLite V2 `session_v2/session_message/session_part` + V1 fallback),
`claude-code`, `codex` (including "paginated" rollouts), `deepseek-harness` (streaming zstd,
highest `session.vN`), `kimi`, `antigravity`, `lm-studio` (LM Studio Bionic: per-project SQLite
`apps/bionic/projects/*/.internal/ng-sessions.sqlite`, read-only; file operations from
`global_checkpoint_log` with tool-call fallback). Standard storage roots are searched; overrides:
`OPENCODE_DB`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `DSH_HOME`, `KIMI_SHARE_DIR`, `LMSTUDIO_HOME`
(LM Studio also honours `~/.lmstudio-home-pointer`).

An external adapter is an executable `asweep-adapter-<id>` (`.exe/.cmd/.bat` on Windows,
executable on POSIX) placed in `<configDir>/adapters`:

1. `asweep-adapter-x --describe` → JSON `{apiVersion, id, displayName?, capabilities}`
   (5 s timeout);
2. `asweep-adapter-x list` → JSON array of sessions;
3. `asweep-adapter-x read <sessionId>` → JSON trace (file_ops/commands/window/final_text).

Responses are capped at 64 MiB; bad JSON or a timeout fails only that adapter.
Working example: `cargo run --example asweep-adapter-fsnotes` (see `examples/adapters/fs-notes`).

## Safety model

- **Deny list** is always enforced and cannot be weakened by config: filesystem roots, home and
  temp roots themselves, `.git`, harness storages, Windows/POSIX system directories, and
  asweep's own data/config directories.
- Symlinks and junctions are never candidates; a candidate's realpath must stay inside an
  allowed root (workspace / temp / trace-referenced home paths), otherwise an `outside-root`
  warning is emitted.
- **Revalidation before moving:** file — size+mtime, directory — tree snapshot; a mismatch gives
  `changed-since-scan`. A locked file gives `skipped: locked` (other processes are never killed).
  Agent work (git-tracked files, files that already existed) is left alone.
- `review` candidates require explicit opt-in (`--include-review` or TUI selection); mtime-only
  evidence can never produce an `obvious` candidate.
- Cleaning is refused while a `run` is active; cleanup failures never mask the agent's exit code.

## Config and ignores

`<configDir>/config.json` (hand-validated JSON with clear errors): default categories,
`quarantine.autoPurgeAfterDays`, walk limits (`maxWalkEntries`, `maxWalkMs`), adapter timeout,
`rules.extraGarbagePatterns/protectPatterns/extraTempDirs`, `ui.ascii`. Per project,
`.asweepignore` (glob syntax; protection only, never adds candidates).

Paths can be overridden with `ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR`, `ASWEEP_HOME`.

## Benchmarks

Scripts: `scripts/measure.ps1` (Windows), `scripts/measure.sh` (Linux/macOS).
Actual release-build numbers (Windows x64, `opt-level="s"`, LTO, stripped; best of 3 runs of
`scripts/measure.ps1 -Reps 3`):

| Scenario | Target | Cap | Measured | Status |
|---|---|---|---|---|
| Cold start `--help` | ≤ 15 ms | 40 ms | **12 ms** (avg 17.6 ms) | target met |
| Peak RSS `--help` | ≤ 5 MB | 10 MB | **3.6 MB** | target met |
| `run` idle RSS | ≤ 8 MB | 15 MB | 13.2 MB | within cap, above target |
| `run` idle CPU | ≈ 0% | < 0.3% | **0%** | target met |
| Peak RSS `scan` (typical) | ≤ 25 MB | 40 MB | **21.9 MB** | target met |
| `scan` time (OpenCode, ~250 MB DB) | ≤ 0.7 s | 2 s | **0.45 s** | target met |
| Release binary size | ≤ 7 MB | 10 MB | **3.05 MB** | target met |

Notes:

- `scan` numbers are for a typical repository (a few hundred candidates). In a repository
  without a `.gitignore` where `target/` (thousands of files, ~3 GB) is untracked, the post-hoc
  scan honestly lists them as `review` candidates: ~4.6 s and ~64 MB RSS (within the worst-case
  memory cap, but over 2 s). Keep `/target/` in `.gitignore`.
- Average `--help` time includes PowerShell process-launch noise; best-of was 12 ms.
- Numbers vary by machine and session content; re-run `scripts/measure.ps1 -Reps 3` /
  `scripts/measure.sh` for current values.
- The worst case (100k-entry baseline + ~1 GB DB) was not reproduced on the dev machine.

## Tests

`cargo test` (143 tests: 122 unit, 13 CLI, 8 integration) covers: classification
(evidence→confidence table), path canonicalization and the deny list, tolerant JSONL/zstd
(single- and multi-frame), the apply_patch parser, mentions in the final answer, command
matching, `--older-than`, built-in adapters on synthetic fixtures (the OpenCode SQLite DB is
built via rusqlite), the sidecar contract (broken/duplicate ids, errors and timeouts), the temp
scan (nested roots, workspace inside temp, own data), baseline/diff/git, quarantine
apply→restore→purge, changed-since-scan, locked files, restore conflicts, reconcile after a
crash, the TUI state reducer (including multi-session selection and search edge cases), TUI
rendering via `TestBackend` (selection markers/counter, forced-off `project` explanation,
preview), merging reports from several sessions (dedup, evidence union, differing workspace
roots), the full CLI loop on the built binary (exit codes 0/1/2/3, JSON without ANSI,
`--session a,b` for `scan`/`clean`, duplicate selectors, a shared file written by two
sessions, unknown selector), and `run` with a fake agent (exit-code passthrough, obvious
cleanup, background descendant). All tests run in temp directories and never touch real storage.

Not yet automated: an interactive TUI smoke run; plain `cargo test` does not build the
adapter example unless `--all-targets` is passed.

## MVP limitations

- Multi-select (TUI and `--session a,b`) works within one harness; sessions from different
  harnesses are scanned separately.
- Post-hoc process matches are always `review`; only wrapper descendants are killed automatically.
- In a git repository, the post-hoc scan only sees untracked files and trace paths (gitignored
  files only via the trace).
- `run --json` inherits the agent's stdio by design, so agent stdout is mixed with the final JSON
  envelope; parse the last JSON block.
- `run` idle RSS (13 MB) is above the 8 MB target, though under the 15 MB cap.
- Primary development and benchmarks are on Windows x64; Linux/macOS are exercised in CI.
- No network, telemetry, daemons or async runtime, by design.

## Contributing and security

- [CONTRIBUTING.md](CONTRIBUTING.md) — build, test and PR guidelines.
- [SECURITY.md](SECURITY.md) — how to report vulnerabilities or potential data-loss bugs.
- [CHANGELOG.md](CHANGELOG.md) — release history.

## License

MIT — see [LICENSE](LICENSE).
