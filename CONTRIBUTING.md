# Contributing to asweep

Thanks for taking the time to improve asweep! Bug reports, adapter fixes, documentation and
focused PRs are all welcome.

## Development setup

- Rust stable **≥ 1.85** (see `rust-toolchain.toml`).
- Windows: the MSVC toolchain is recommended. With the GNU toolchain, put `dlltool.exe` in
  `PATH` (for example `C:\mingw64\bin`) so dependencies such as `getrandom` can build.
- `git` is optional at runtime, but needed for git-aware scanning and some tests (tests skip
  themselves when `git` is unavailable).
- No network access is required to run `asweep` itself; Cargo needs network access only to
  fetch dependencies the first time.

## Checks before sending a PR

Run from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --all-targets          # also builds examples/adapters/fs-notes
```

The same checks run in CI (`.github/workflows/ci.yml`) on Windows, Linux and macOS.

If you change resource-relevant code (scanning, adapters, TUI, dependencies), also run
`scripts/measure.ps1` (Windows) or `scripts/measure.sh` (Linux/macOS) and mention the numbers
in the PR description. The budgets are:

| Metric | Target | Cap |
|---|---|---|
| Cold start `--help` | ≤ 15 ms | 40 ms |
| Peak RSS `--help` | ≤ 5 MB | 10 MB |
| `run` idle RSS | ≤ 8 MB | 15 MB |
| `run` idle CPU | ≈ 0% | < 0.3% |
| Peak RSS `scan` (typical) | ≤ 25 MB | 40 MB |
| `scan` time (typical) | ≤ 0.7 s | 2 s |
| Release binary size | ≤ 7 MB | 10 MB |

## Ground rules

- **Tests must stay inside temp directories.** Never point tests at real harness storage
  (`~/.local/share/opencode`, `~/.claude`, `~/.codex`, `~/.dsh`, `~/.kimi`,
  `~/.gemini/antigravity`) and never rely on a real `~/.local/share/asweep` state. Use
  `tempfile`, set `ASWEEP_HOME` / injected roots, and keep fixtures synthetic.
- **Read-only harness access.** Adapters must open SQLite with `SQLITE_OPEN_READ_ONLY` and read
  JSONL/zstd streams without writing.
- **Safety rules are not configurable downwards.** Do not add configuration that weakens the
  deny list, symlink handling, realpath containment or `review` opt-in. A bug that could make
  asweep delete protected data is a security issue — see [SECURITY.md](SECURITY.md).
- **No new heavy dependencies.** The crate forbids `unsafe` (`#![forbid(unsafe_code)]`) and
  intentionally avoids async runtimes and large dependency trees; discuss new dependencies in
  an issue before opening a PR.
- **Interface text is Russian**, code, identifiers, comments and docs for contributors are
  English.
- Keep changes focused; add or update tests for behaviour changes, and update
  [CHANGELOG.md](CHANGELOG.md) under `Unreleased`.

## Adding an adapter

Built-in adapters live in `src/adapters/` and implement the `HarnessAdapter` trait. Each one
should have synthetic-fixture tests covering `list` and `read`, tolerate truncated/corrupt
records, and never write to storage. External adapters can be shipped as separate executables
speaking the sidecar protocol — see `examples/adapters/fs-notes` and the README.

## Reporting bugs

Use the issue templates and include:

- asweep version (`asweep --version`), OS, harness and harness version;
- the command you ran and whether it was `scan`/`clean` dry-run/`run`;
- relevant `warning`/`notes`/`reasons` codes (redact personal paths if needed).

Never attach a real `opencode.db` or session JSONL unless you have stripped personal data;
a minimal synthetic fixture is much better.

## Commit and PR style

- Short imperative subject lines, one logical change per commit/PR.
- Describe user-visible behaviour, tests run and any remaining limitations in the PR body.
- By contributing you agree that your contributions are licensed under the MIT License
  (see [LICENSE](LICENSE)).
