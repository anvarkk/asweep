# asweep (agentsweep)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)
[![Release](https://img.shields.io/github/v/release/anvarkk/asweep)](https://github.com/anvarkk/asweep/releases/latest)
[![CI](https://github.com/anvarkk/asweep/actions/workflows/ci.yml/badge.svg)](https://github.com/anvarkk/asweep/actions/workflows/ci.yml)
[![Stars](https://img.shields.io/github/stars/anvarkk/asweep)](https://github.com/anvarkk/asweep/stargazers)

[README.md](README.md) · **English**

asweep cleans up after AI coding agents. It looks at what happened in sessions of OpenCode,
Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity and LM Studio Bionic, finds the
garbage they left behind and removes it carefully:

- temporary files and folders in the project and in system `temp`;
- stray files in your home directory, when they are explicitly mentioned in the session
  history (this category is off by default);
- orphaned background processes (dev servers, watchers) left over from the agent.

Nothing is deleted right away. Confirmed files are **moved to the asweep bin** (quarantine),
where they can be brought back with `asweep restore`. Permanently emptying the bin is a
separate `asweep purge` command, and it also shows what it is about to delete first.

> asweep really moves and (on a separate command) deletes files. That is why it always shows
> a preview first, and never pre-selects "review" candidates without you.

## Install and run

The quickest way is the one-line installer: it downloads the archive from
[GitHub Releases](https://github.com/anvarkk/asweep/releases), verifies its SHA-256 against
`SHA256SUMS.txt` and puts `asweep`, `agentsweep` and `asweep-desktop` into
`%LOCALAPPDATA%\asweep\bin` (Windows) or `~/.local/bin` (Linux/macOS), adding the folder to
`PATH`. No administrator rights are needed and agent stores are not touched.

**Windows (PowerShell):**

```powershell
irm https://github.com/anvarkk/asweep/releases/latest/download/install.ps1 -OutFile install.ps1
notepad install.ps1        # optional: read what you are about to run
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

**Linux / macOS:**

```sh
curl -fsSL https://github.com/anvarkk/asweep/releases/latest/download/install.sh -o install.sh
less install.sh            # optional: read what you are about to run
bash install.sh
```

Installer variables: `ASWEEP_VERSION` (e.g. `0.3.0`, defaults to the latest release),
`ASWEEP_INSTALL_DIR` (target directory). `install.ps1` also takes `-NoPath` to leave `PATH` alone.

If you would rather not run a script, download and unpack an archive manually (below).

First comes the graphical window (easier for most people), then the TUI for the terminal.
Both come from a single prebuilt archive on
[GitHub Releases](https://github.com/anvarkk/asweep/releases): Rust and Node are not needed.

### 1. Desktop window `asweep-desktop`

| Platform | File |
|---|---|
| Windows x64 | `asweep-<version>-x86_64-pc-windows-msvc.zip` |
| Linux x64 | `asweep-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `asweep-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `asweep-<version>-x86_64-apple-darwin.tar.gz` |

**Windows:** unzip the archive and double-click `asweep-desktop.exe` — the asweep window opens
(no black console window). To pin it, right-click `asweep-desktop.exe` → "Create shortcut";
the icon is already embedded in the file.

**Linux / macOS:**

```sh
tar -xzf asweep-<version>-<platform>.tar.gz    # or unzip the archive
chmod +x asweep agentsweep asweep-desktop
./asweep-desktop
```

How to use the window — see
[How to use the desktop window](#how-to-use-the-desktop-window) below.

### 2. TUI and CLI

The same archives also contain `asweep.exe` and `agentsweep.exe` (the same program, second
name).

**Windows:** double-click `asweep.exe` — the interactive terminal screen opens. From
PowerShell: `.\asweep.exe`.

**Linux / macOS:** `./asweep` (after `chmod +x asweep agentsweep asweep-desktop`).

Before the first run, `asweep doctor` is a good idea: it shows which agent stores were found
and whether everything is OK.

How to use the TUI — see [Step by step (TUI)](#step-by-step-tui) below.

Optionally verify the download against `SHA256SUMS.txt` from the release:

```sh
sha256sum -c SHA256SUMS.txt                # Linux
shasum -a 256 -c SHA256SUMS.txt            # macOS
```

```powershell
Get-FileHash .\asweep-*.zip -Algorithm SHA256   # Windows PowerShell — compare with SHA256SUMS.txt
```

Besides the binaries, the archive ships `README.md`, `README.en.md`, `LICENSE`,
`CHANGELOG.md`, the icons `assets/icon.svg`, `assets/icon.png`, plus `scripts/install.ps1`,
`scripts/install.sh` and the `skills/` folder (agent skill, see "Agent plugin").

### 3. From source (if no archive is available)

Requires Rust ≥ 1.85 ([rustup.rs](https://rustup.rs)):

```sh
git clone https://github.com/anvarkk/asweep.git && cd asweep
cargo build --release --features desktop --bin asweep-desktop
./target/release/asweep-desktop          # Windows: .\target\release\asweep-desktop.exe
```

On Windows the MSVC toolchain (`stable-x86_64-pc-windows-msvc`) is recommended; on Linux the
desktop build needs `libgtk-3-dev` (see "Building from source").

### App icon

`assets/icon.svg` is the source of the icon: three horizontal sweep strokes (upper and lower
gray, middle amber) on a graphite tile. `assets/icon.ico` and `assets/icon-64.rgba` are
rendered from it by `scripts/render-icon.py` (Python + Pillow + Chrome/Chromium); the `.ico`
is embedded into the Windows executables by `build.rs`, and the desktop window also sets it
at runtime.

## Agent plugin (Claude Code, Codex, OpenCode)

The repository is also a ready-made agent plugin: an agent skill
[`skills/asweep/SKILL.md`](skills/asweep/SKILL.md) with references `references/commands.md` and
`references/safety.md`, plus marketplace manifests for agent harnesses (`.claude-plugin/`,
`.codex-plugin/`, `.agents/plugins/`). The skill teaches the agent the safe order: a read-only
`asweep scan --json` first, explain `obvious`/`review`, and only after explicit user
confirmation `--yes`; never run `purge` or `--include-review` silently; report `txnId` and the
`asweep restore` command after applying.

**Claude Code** (from a Claude Code session):

```text
/plugin marketplace add anvarkk/asweep
/plugin install asweep@anvarkk-asweep
```

**Codex** (experimental plugin marketplace):

```text
codex plugin marketplace add anvarkk/asweep
```

**OpenCode / Cursor / other agents:** copy `skills/asweep` into your agent's skills folder
(for example `~/.config/opencode/skills/asweep` or `.opencode/skills/asweep` in a project).

Validate manifests and skills (Python 3 standard library only):

```sh
python scripts/validate_plugins.py
```

The `asweep` binary still has to be installed separately (see above): the plugin is an
instruction for the agent, not the tool itself.

## How to use the desktop window

The `asweep-desktop` window, built as described above (the UI itself is in Russian): (screenshots come from a synthetic demo dataset)

![Preview: obvious garbage is pre-selected, review files are not](assets/screenshots/desktop-preview.png)

| Harness | Sessions |
|---|---|
| ![Harness picker](assets/screenshots/desktop-harness.png) | ![OpenCode session list](assets/screenshots/desktop-sessions.png) |

![Candidate details: path, size and reasons](assets/screenshots/desktop-detail.png)


- **Left sidebar** — steps "Harness → Sessions → Categories → Preview → Result", and at the
  bottom "Cleaning history", "Doctor" and "Exit".
- **Harness:** click a row or press `Enter`.
- **Sessions:** `Ctrl+F` jumps to search. The checkbox or `Space` marks a session; the
  "Выбрать все" / "Снять выбор" button selects all visible sessions. The "Сабсессии"
  checkbox shows sub-sessions, "Обновить" reloads the list. At the bottom you can set a
  workspace (optional) and click "Продолжить".
- **Categories:** click a row or press `Space` to toggle a category; "Сканировать" starts.
- **Preview:** the checkbox or `Space` toggles a candidate; "Подробнее" (or `D`) shows path,
  size and reasons. Top right has a "Выбрать все" / "Снять выбор" button for all candidates at
  once. "Применить выбранное (N)" asks for confirmation: "Применить" (or `y`) applies,
  "Отмена" (or `n`) backs out.
- **Result:** cards with file count, folder count, total size and processes; the restore
  command can be copied with one button.
- **Cleaning history:** `Enter`/double-click — details, "Восстановить" restores a transaction,
  "Удалить безвозвратно" purges it after confirmation.
- **Doctor:** environment check with a "Обновить" button.

Keys: `↑/↓`, `Enter`, `Space`, `Esc`, `y`/`n` work like in the TUI; `Ctrl+F` focuses search;
a single click on a row moves the cursor, double-click acts as `Enter`. Confirmations accept
only `y`/`n`. While a text field has focus, keys type text instead of navigating.

The UI uses a quiet graphite "night workshop" theme with an amber accent, embedded IBM
Plex Sans/Mono fonts (SIL OFL 1.1, `src/desktop/fonts/OFL.txt`) and a window icon rendered
from `assets/icon.svg`.

## Step by step (TUI)

Run `asweep` with no arguments to open the interactive terminal UI. Arrow keys move around,
`Enter` selects/continues, `Esc` goes back.

1. **Harness (AI agent).** Pick the agent you want to clean up after: OpenCode, Claude Code,
   Codex, DeepSeek Harness, Kimi, Antigravity, LM Studio Bionic. Press `Enter`. If an agent
   is missing from the list, run `asweep doctor` to see which stores were not found.
2. **Sessions.** Sessions of the chosen agent are listed. You can clean one or several at once:
   - `Space` — mark/unmark the session under the cursor;
   - `a` — mark all visible sessions (press again to unmark all);
   - `Enter` — continue. If nothing is marked, the session under the cursor is used;
   - `/` — search by title/path, `s` — show or hide sub-sessions,
     `o` — set the workspace manually (if the agent did not record it), `r` — refresh.
3. **Categories.** `Space` toggles a category, `Enter` starts the scan. By default `project`,
   `temp` and `processes` are on; `home` is off — enable it consciously. If a session has no
   workspace, set it with `o` on the previous step to use `project`.
4. **Scanning.** Read-only analysis; nothing is changed. `Esc` cancels the scan.
5. **Preview.** Everything found is shown here:
   - "Obvious garbage" — pre-selected;
   - "At your discretion" — not selected until you decide;
   - "Processes" and "Agent's work (do not touch)" — informational rows.

   Controls: `Space` — toggle a candidate, `a` — mark the whole section, `d` — details (path,
   size and why the file is on the list), `Esc` — back. When you are done, press `Enter`,
   then `y` to apply. Any other key cancels the confirmation.
6. **Result.** Shows the transaction id (`txnId`) and how many files, folders and processes
   were moved or skipped. To bring everything back, run `asweep restore <txnId>`.

If you do not want to dig into details, you can press `Enter` almost everywhere and `y` at the
confirmation. Only obvious garbage is pre-selected by default, but still take a look at the
preview before pressing `y`.

### TUI keys

- **Harness:** `↑/↓` or `j/k`, `Enter` — choose, `h` — cleaning history, `q`/`Esc` — quit.
- **Sessions:** `Space` — mark/unmark, `a` — mark all visible (again — unmark),
  `Enter` — continue, `/` — search, `s` — sub-sessions, `o` — workspace, `r` — refresh,
  `Esc` — back. Several sessions are scanned together and applied as one transaction.
- **Categories:** `Space` — toggle, `Enter` — scan, `Esc` — back.
- **Scan:** `Esc` — cancel (nothing is applied).
- **Preview:** `Space` — toggle, `a` — whole section, `d` — details,
  `Enter` — confirm (`y` applies, any other key cancels), `Esc` — back.
- **Result:** `Enter` — go back.
- **History:** `Enter` — details, `r` — restore, `p` — purge (with confirmation).

Colors are disabled with `NO_COLOR` or `--no-color`; `--ascii` (or `ui.ascii=true` in the
config) keeps ASCII glyphs only. `Ctrl+C` exits the TUI cleanly.

## Undo and where data lives

- **List transactions:** `asweep history` (or "История очисток" in the TUI/window).
- **Restore a whole transaction:** `asweep restore <txnId>`.
- **Restore one file:** `asweep restore <txnId> --only path/to/file`.
- **In the TUI:** press `h` on the first screen → pick a transaction → `r` (restore) or `p`
  (purge, with confirmation).
- **Empty the bin permanently:** `asweep purge` without `--yes` only shows what would be
  deleted; with `--yes` it deletes. You can limit by age (`asweep purge --older-than 30d
  --yes`) or by transaction (`asweep purge --txn <txnId> --yes`).

Default data locations:

| What | Windows | Linux / macOS |
|---|---|---|
| Bin, journal, scans | `%USERPROFILE%\.local\share\asweep` | `~/.local/share/asweep` |
| Config (`config.json`) | `%USERPROFILE%\.config\asweep` | `~/.config/asweep` |

Set one folder for everything with the `ASWEEP_HOME` environment variable (data goes to
`ASWEEP_HOME/data`, config to `ASWEEP_HOME/config`). Separate overrides: `ASWEEP_DATA_DIR`,
`ASWEEP_CONFIG_DIR`.

## What counts as garbage

**Categories:**

- `project` (on) — new files and folders in the session workspace that were not in git;
  the agent's actual work (tracked files, files that existed before) is never touched.
- `temp` (on) — junk in temporary folders.
- `home` (off) — files in your home directory explicitly mentioned in the session history.
- `processes` (on) — background processes started by the session. Post-hoc processes are
  always "review" candidates; only descendants of the `asweep run` wrapper are stopped
  automatically.

**Two confidence groups:**

- **Obvious garbage (`obvious`)** — selected by default. Things the agent almost certainly
  left behind and that are safe to move to the bin.
- **Review (`review`)** — not selected until you explicitly choose them (in the TUI/window or
  with `--include-review` in the CLI).

**Why is this file on the list?** Press `d` in the TUI or "Подробнее" in the window to see the
path, size, reasons and evidence from the session history. In a git repository the post-hoc
scan sees untracked files and paths from the agent history; gitignored files only appear when
there is a trace of them in the session.

To protect a file, add a pattern to `.asweepignore` in the project root (or
`rules.protect_patterns` in the config). `.asweepignore` only protects — it never adds
candidates.

## CLI commands

For terminals and scripts:

| Command | Purpose |
|---|---|
| `asweep` / `asweep tui [--ascii]` | Interactive TUI |
| `list [--harness h] [--all] [--json]` | Agent sessions (`--all` — include sub-sessions/archive) |
| `adapters list [--json]` | Status of built-in and external (sidecar) adapters |
| `scan [--harness h] [--session id[,id...]\|last] [--cwd dir] [--categories a,b] [--include-review] [--json]` | Read-only scan (several sessions — comma-separated or repeated `--session`) |
| `clean ... [--yes] [--include-review]` | Scan + apply; without `--yes` it is a dry run |
| `run [--auto] [--review] [--no-clean] [--harness auto\|none\|id] [--json] -- <cmd...>` | Agent wrapper: baseline before, scan after, then preview; `--auto` applies obvious right away (`--review` adds review), `--no-clean` — report only |
| `restore <txnId> [--only path] [--json]` | Restore from the bin |
| `history [--limit N] [--json]` | List transactions |
| `purge [--older-than 30d\|12h\|2w] [--txn id] [--yes] [--json]` | Permanent deletion (without `--yes` on a non-TTY — dry run) |
| `doctor [--json]` | Environment check |

Useful recipes:

```sh
asweep doctor                                     # check the environment
asweep list --harness opencode                    # list OpenCode sessions (read-only)
asweep scan --harness opencode --session last     # what was found in the latest session (read-only)
asweep clean --harness opencode --session last    # dry run: what would be moved
asweep clean --harness opencode --session last --yes        # apply obvious candidates
asweep scan --harness opencode --session ses_a,ses_b        # several sessions in one report
asweep run -- opencode                            # wrapper: baseline → agent → scan
asweep history                                    # transactions
asweep restore <txnId>                            # roll back a transaction
asweep purge --older-than 30d --yes               # permanently drop old quarantine entries
```

Common flags: `--json` (uniform envelope `{ok, command, version, data, warnings}`),
`--no-color`, `--verbose`, `--quiet`, `--version`, `--help`.

**Exit codes:** 0 — success; 1 — runtime error; 2 — usage error (unknown harness/session/flag);
3 — partial success (some candidates skipped); `run` returns the agent's exit code (signal →
`128+n`).

asweep **never writes** to real agent stores: SQLite is opened with `SQLITE_OPEN_READ_ONLY`,
JSONL/zstd read-only.

## Safety model

- **Deny list** always applies and cannot be relaxed by config: drive roots, home/temp
  themselves, `.git`, agent stores, system directories on Windows/POSIX, and asweep's own
  data/config folders.
- Symlinks and junctions are never candidates; the candidate's real path must stay inside an
  allowed root (workspace / temp / trace paths), otherwise an `outside-root` warning is
  emitted.
- **Revalidation before moving:** files are checked by size + mtime, folders by a tree
  snapshot. If anything changed since the scan, the candidate is skipped
  (`changed-since-scan`). Locked files are skipped (`skipped: locked`); foreign processes are
  never killed. The agent's work (git-tracked files, files that existed before) is untouched.
- Review candidates are applied only on explicit selection (`--include-review` or a mark in
  the TUI/window); mtime-only evidence never yields `obvious`.
- Cleaning during an active `run` is forbidden; cleanup errors never mask the agent's exit
  code.

## Configuration

`<configDir>/config.json` (all fields optional; JSON validation produces clear errors):

```json
{
  "categories": { "project": true, "temp": true, "home": false, "processes": true },
  "quarantine": { "auto_purge_after_days": 30 },
  "scan": { "max_walk_entries": 150000, "max_walk_ms": 8000 },
  "temp": { "max_entries": 20000 },
  "rules": { "extra_garbage_patterns": [], "protect_patterns": [], "extra_temp_dirs": [] },
  "adapters": { "timeout_ms": 20000 },
  "ui": { "ascii": false }
}
```

- `rules.extra_garbage_patterns` — extra garbage patterns (globs).
- `rules.protect_patterns` — things that must never be touched.
- `rules.extra_temp_dirs` — additional temp folders.
- `adapters.timeout_ms` — external adapter timeout.
- `ui.ascii` — ASCII glyphs only in the TUI.

You can also create `.asweepignore` in a project (glob syntax) — protection only, it never
adds candidates. Data/config locations can be overridden with `ASWEEP_HOME`,
`ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR`.

## Building from source

Requires Rust stable ≥ 1.85 (`rust-toolchain.toml` pins the channel).

```sh
cargo build --release                                          # target/release/asweep (+ agentsweep)
cargo build --release --features desktop --bin asweep-desktop  # optional window (eframe/egui)
cargo test --locked --all-targets                              # tests
cargo test --locked --features desktop                         # + desktop tests
cargo build --release --example asweep-adapter-fsnotes         # example external adapter
```

On Windows the MSVC toolchain (`stable-x86_64-pc-windows-msvc`) is recommended. With the GNU
toolchain (`stable-x86_64-pc-windows-gnu`) `dlltool.exe` and `windres.exe` (e.g. from
`C:\mingw64\bin`) must be in `PATH`. On Linux the desktop build needs the GTK 3 dev packages:
`sudo apt-get install libgtk-3-dev` (Debian/Ubuntu).

Tests (`cargo test`) run in temporary directories only and never touch real agent stores.
They cover garbage classification, paths and the deny list, tolerant JSONL/zstd parsing,
adapters on synthetic fixtures, the sidecar contract, quarantine apply → restore → purge,
`changed-since-scan`/`locked`, the TUI reducer, TUI rendering, merging reports from several
sessions, the full CLI cycle and `run` with a fake agent. `cargo test` without `--all-targets`
does not build the adapter example; an interactive TUI smoke run is not automated.

## Adapters and sidecar protocol

Built-in adapters:

- `opencode` — SQLite V2 (`session_v2/session_message/session_part`) + V1 fallback;
- `claude-code`;
- `codex` — including "paginated" rollouts;
- `deepseek-harness` — streaming zstd, picks the highest `session.vN`;
- `kimi`;
- `antigravity`;
- `lm-studio` — LM Studio Bionic: per-project SQLite
  `apps/bionic/projects/*/.internal/ng-sessions.sqlite` (read-only), file operations from
  `global_checkpoint_log` with tool-call fallback.

Stores are discovered in standard locations; overrides: `OPENCODE_DB`, `CLAUDE_CONFIG_DIR`,
`CODEX_HOME`, `DSH_HOME`, `KIMI_SHARE_DIR`, `LMSTUDIO_HOME` (for LM Studio
`~/.lmstudio-home-pointer` is also honoured).

An external adapter is an executable `asweep-adapter-<id>` (`.exe/.cmd/.bat` on Windows, `+x`
on POSIX) in `<configDir>/adapters`:

1. `asweep-adapter-x --describe` → JSON `{apiVersion, id, displayName?, capabilities}`
   (5 s timeout);
2. `asweep-adapter-x list` → JSON array of sessions;
3. `asweep-adapter-x read <sessionId>` → JSON trace (`file_ops`/`commands`/`window`/`final_text`).

Responses are capped at 64 MiB; bad JSON or a timeout fails only that adapter. Working
example: `examples/adapters/fs-notes` (`cargo run --example asweep-adapter-fsnotes`).

## Measurements

Scripts: `scripts/measure.ps1` (Windows), `scripts/measure.sh` (Linux/macOS). Actual release
build results (Windows x64, `opt-level="s"`, LTO, stripped, 1 build CPU thread; best of 3 runs
of `scripts/measure.ps1 -Reps 3`):

| Scenario | Target | Ceiling | Actual | Status |
|---|---|---|---|---|
| Cold start `--help` | ≤ 15 ms | 40 ms | **12 ms** (avg 17.6 ms) | target met |
| Peak RSS `--help` | ≤ 5 MB | 10 MB | **3.6 MB** | target met |
| `run` idle RSS | ≤ 8 MB | 15 MB | 13.2 MB | within ceiling, above target |
| `run` idle CPU | ≈ 0% | < 0.3% | **0%** | target met |
| Peak RSS `scan` (typical) | ≤ 25 MB | 40 MB | **21.9 MB** | target met |
| `scan` time (OpenCode, ~250 MB DB) | ≤ 0.7 s | 2 s | **0.45 s** | target met |
| Binary size | ≤ 7 MB | 10 MB | **3.05 MB** | target met |

Notes:

- `scan` measurements used a typical repository (a few hundred candidates). In a repository
  without `.gitignore`, where `target/` (thousands of files, ~3 GB) is untracked, the post-hoc
  scan honestly lists them as `review` candidates: ~4.6 s and ~64 MB RSS. Add `/target/` to
  `.gitignore`.
- Average `--help` time includes PowerShell startup noise; best result is 12 ms.
- Numbers depend on the machine and session contents; run `scripts/measure.ps1 -Reps 3` /
  `scripts/measure.sh` for current values.
- The worst case (100k-file baseline + ~1 GB DB) was not reproduced on the dev machine.
- The desktop binary is larger (embedded fonts and egui); the table above is for CLI/TUI.

## Limitations

- Multi-session selection works within one harness; sessions of different harnesses are
  scanned separately.
- Post-hoc processes are always "review"; only descendants of the `asweep run` wrapper are
  stopped automatically.
- In a git repository the post-hoc scan sees only untracked files and trace paths; gitignored
  files appear only when the session trace mentions them.
- `run --json` inherits the agent's stdio (by design), so the agent's stdout is mixed with the
  final JSON envelope; parse the last JSON block.
- Primary development and measurements are on Windows x64; Linux/macOS are verified in CI.
- No network, telemetry, daemons or async runtimes (by design).

## Contributing and security

- [CONTRIBUTING.md](CONTRIBUTING.md) — how to build, run tests and open a PR.
- [SECURITY.md](SECURITY.md) — how to report a vulnerability or potential data loss.
- [CHANGELOG.md](CHANGELOG.md) — version history.

## License

MIT — see [LICENSE](LICENSE).
