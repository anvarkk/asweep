# asweep CLI reference

All commands accept `--json` (envelope `{ok, command, version, data, warnings}`), `--no-color`,
`--verbose`, `--quiet`, `--help`, `--version`.

| Command | Purpose |
|---|---|
| `asweep` / `asweep tui` | Interactive terminal UI |
| `asweep list --harness <h> [--all] [--json]` | List sessions of one harness (read-only) |
| `asweep adapters list [--json]` | Show adapters and whether their storage is installed |
| `asweep scan --harness <h> --session <id\|last> [--cwd <dir>] [--categories project,temp,home,processes] [--json]` | Scan only; never changes files |
| `asweep clean ... [--yes] [--include-review] [--json]` | Scan and move confirmed candidates to quarantine; without `--yes` it is a dry-run |
| `asweep restore <txnId> [--only <path>] [--json]` | Move a transaction's files back |
| `asweep history [--limit N] [--json]` | List transactions |
| `asweep purge [--older-than 30d] [--txn <id>] [--yes] [--json]` | Permanently delete quarantined items |
| `asweep run [--auto] [--review] [--no-clean] -- <command...>` | Wrap an agent run: baseline, run agent, scan, preview |
| `asweep doctor [--json]` | Check environment, adapters, data dirs |

## Harness ids

`opencode`, `claude-code`, `codex`, `deepseek-harness`, `kimi`, `antigravity`, `lm-studio`.

## Reading scan results

`data.candidates[]` has `kind` (`file`/`dir`/`process`), `display_path` or `path`,
`size_bytes`, `confidence` (`obvious`/`review`), `selected_by_default`, `reasons`,
`evidence` and `category` (`project`/`temp`/`home`/`processes`).

`data.stats` contains `bytes`, `obvious`, `review`, `processes`.

## Typical JSON flow

```sh
asweep scan --harness opencode --session last --json
asweep clean --harness opencode --session last --json        # dry-run
asweep clean --harness opencode --session last --yes --json  # only after approval
asweep restore <txnId> --json
```

## Configuration

- `.asweepignore` in the project root protects matching paths (glob); it never adds candidates.
- `<configDir>/config.json` supports `rules.protect_patterns`, `rules.extra_garbage_patterns`,
  `rules.extra_temp_dirs`, `categories.*`, `quarantine.auto_purge_after_days`, `ui.ascii`.
- `ASWEEP_HOME`, `ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR` override storage locations.
