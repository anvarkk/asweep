---
name: asweep
description: Find and quarantine files, folders and background processes left behind by AI coding agent sessions (OpenCode, Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity, LM Studio Bionic) with asweep. Use when the user asks to "clean up after the agent", "remove temp files from this session", "what did the agent leave behind", "tidy up scratch files", "free space from coding agents", or wants a reversible cleanup report. Read-only scan first, explicit confirmation before applying, rollback with a transaction id.
license: MIT
compatibility: opencode, claude-code, codex, cursor
metadata:
  author: anvarkk
  version: "0.3.0"
  category: cleanup
---

# asweep: clean up after an AI coding session

`asweep` inspects read-only session traces, lists files/folders/processes the session likely
left behind, and moves confirmed candidates into a quarantine folder (undoable with
`asweep restore <txnId>`). Nothing is deleted permanently unless the user explicitly runs
`asweep purge`.

## Workflow

1. **Check the tool.** Run `asweep --version` (or `asweep doctor --json`). If `asweep` is not
   installed, tell the user how to install it and stop; do not download or install binaries
   without explicit permission:
   - Windows: `powershell -ExecutionPolicy Bypass -File .\install.ps1` (script in the asweep
     repository or release assets), or download an archive from
     <https://github.com/anvarkk/asweep/releases/latest>.
   - Linux/macOS: `bash install.sh`, or download the archive for the platform.
2. **Identify the session.** The current session is usually the newest one for the harness
   that is running you (`opencode`, `claude-code`, `codex`, `deepseek-harness`, `kimi`,
   `antigravity`, `lm-studio`). Confirm with the user if several sessions were used, or run
   `asweep list --harness <harness> --json` and look at the newest `updated_at_ms`. For Codex
   rollouts, `--session last` can point at an empty file, so pick the session id explicitly
   from `asweep list` when in doubt.
3. **Scan read-only.** Run:
   ```sh
   asweep scan --harness <harness> --session <id|last> --json
   ```
   Parse the JSON envelope (`{ok, command, version, data, warnings}`). Report concrete
   numbers from the result: `data.stats.obvious`, `data.stats.review`, `data.stats.bytes`,
   and `data.stats.processes`. Do not invent or extrapolate counts.
4. **Explain before acting.** Summarize what is `obvious` (pre-selected) and what is `review`
   (never pre-selected). Mention that applying moves files to quarantine, not deletes them.
   If the user asked only to inspect, stop here.
5. **Dry-run, then ask.** Run `asweep clean --harness <harness> --session <id|last>`
   without `--yes` to show what would be moved. Only add `--yes` after the user explicitly
   confirms in this conversation. Add `--include-review` only if the user explicitly asks to
   include review candidates; never enable it silently.
6. **Report the outcome.** From the `clean --json` result record `txnId` (transaction id),
   moved/skipped counts and skipped reasons. Tell the user how to undo:
   `asweep restore <txnId>` (or `asweep restore <txnId> --only <path>` for one file). Use
   `asweep history --json` to list earlier transactions.

## Safety rules

- Never modify or delete files inside agent storage directories (`~/.local/share/opencode`,
  `~/.claude`, `~/.codex`, and similar). asweep only reads them.
- Never run `asweep purge` (permanent deletion) unless the user explicitly asks for permanent
  deletion and confirms the dry-run output.
- Never pass `--yes` on a `clean` the user has not seen and approved in the current turn.
  When in doubt, ask a short question and wait.
- Prefer `--json` for parsing; exit codes: `0` success, `1` runtime error, `2` usage error
  (unknown harness/session/flag), `3` partial success (some candidates skipped).
- If a project was not recorded with a working directory, ask the user for it and pass
  `--cwd <dir>`; do not guess.
- Treat candidates as evidence, not proof: when asked why a file is listed, point to
  `asweep scan ... --json` candidate reasons (`reasons`, `evidence`) rather than guessing.

More detail: [CLI reference](references/commands.md) and
[safety model](references/safety.md).
