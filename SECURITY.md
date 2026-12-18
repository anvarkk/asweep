# Security policy

asweep moves and deletes files and can terminate processes, so bugs in its safety rules are
treated as security issues.

## Supported versions

| Version | Supported |
|---|---|
| 0.2.x | yes |
| < 0.2 | no |

## Reporting a vulnerability

Please **do not open a public issue** for anything that could lead to data loss, escape from
the allowed roots, or bypass of the safety checks. Use GitHub's private vulnerability
reporting instead:

1. Open the repository's **Security** tab.
2. Click **Report a vulnerability** and describe the problem.

If private reporting is unavailable, open a minimal issue asking for a private contact channel
without disclosing exploit details.

Please include:

- asweep version (`asweep --version`), OS and harness;
- exact command, relevant config/.asweepignore and a **synthetic** reproduction (never attach
  your real session databases or personal files);
- expected vs actual behaviour and the safety invariant you believe is violated.

We will acknowledge the report as soon as possible, keep you updated on the fix, and credit
you in the release notes unless you prefer otherwise.

## In scope

- A path that should be protected by the deny list, realpath containment, symlink/junction
  handling or `review` opt-in becomes an `obvious` candidate, is quarantined, purged or
  terminated.
- A candidate is moved or deleted although it was modified after the scan
  (revalidation bypass), is tracked/pre-existing work, or belongs to asweep's own storage.
- A migration/restore/purge path can overwrite or delete data outside the quarantine/journal.
- Command injection through session traces, harness storage contents or external sidecar
  adapter output.
- Writes to harness storage (asweep must remain read-only towards it).

## Out of scope

- True positives: asweep intentionally moves files matching the documented rules after a scan
  or dry-run. If a legitimate file is classified as junk because of overly broad patterns,
  that is a regular bug — please open an issue with a synthetic example.
- Loss of data that was already purged (`asweep purge` is irreversible by design).
- Missing hardening on a machine where untrusted users can already modify your home directory or
  run local processes as you.
- Resource-exhaustion findings that only affect the local user running the tool.

## Release integrity

Release binaries are built from tagged sources by GitHub Actions. Compare published SHA-256
checksums with the downloaded artifact before running a release binary.
