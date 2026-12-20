# asweep safety model

- **Harness stores are read-only.** Agent storage (SQLite, JSONL, zstd) is opened read-only;
  asweep never writes to it.
- **Quarantine, not delete.** Applying a cleanup moves candidates into
  `<dataDir>/quarantine/<txnId>` and writes a journal entry. `asweep restore <txnId>` puts
  them back. Only `asweep purge` deletes permanently, and it requires `--yes` in scripts.
- **Two confidence groups.** `obvious` candidates are pre-selected because a session trace
  explicitly points at them; `review` candidates are never selected or applied unless the
  user marks them in the TUI/desktop app or passes `--include-review`.
- **Deny-list always applies.** Drive roots, home/temp roots themselves, `.git`, agent stores,
  system directories and asweep's own data/config dirs are never candidates. Symlinks and
  junctions are skipped. Candidates must resolve inside an allowed root (workspace, temp,
  trace-mentioned paths), otherwise the scan warns `outside-root`.
- **Revalidation before move.** Size and mtime (or a directory tree snapshot) are checked
  again at apply time; changed candidates are skipped (`changed-since-scan`), locked files are
  skipped (`skipped: locked`). Tracked git files and files that existed before the session are
  protected.
- **Processes.** Post-hoc processes are always `review`; only descendants of `asweep run` can
  be terminated automatically.
- **No network, no telemetry, no daemons.**

When reporting to a user, distinguish measured results (counts/bytes/txnId from `--json`)
from expectations. If a step fails (exit 1/2/3), show the error code and `warnings` instead
of rephrasing them as success.
