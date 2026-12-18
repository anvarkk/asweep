use std::path::{Path, PathBuf};
use std::process::Command;

/// Git state for a workspace (§7.3/§7.4): HEAD + porcelain v2 status.
#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    pub head: Option<String>,
    /// Tracked files modified in the worktree or index (protected work).
    pub tracked_modified: Vec<PathBuf>,
    /// Tracked files deleted.
    pub tracked_deleted: Vec<PathBuf>,
    /// Untracked files (`--untracked-files=all`).
    pub untracked: Vec<PathBuf>,
}

/// `true` when a `git` executable is available (best-effort probe, cached by callers if hot).
pub fn git_available() -> bool {
    Command::new("git").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn run_git(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(cwd).args(args).output().ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

/// Detect whether `cwd` is inside a git repository.
pub fn is_repo(cwd: &Path) -> bool {
    run_git(cwd, &["rev-parse", "--is-inside-work-tree"])
        .map(|o| String::from_utf8_lossy(&o).trim() == "true")
        .unwrap_or(false)
}

/// Read HEAD + status. Returns `None` when git is unavailable or cwd is not a repo.
pub fn status(cwd: &Path) -> Option<GitStatus> {
    if !is_repo(cwd) {
        return None;
    }
    let head = run_git(cwd, &["rev-parse", "HEAD"]).map(|o| String::from_utf8_lossy(&o).trim().to_string());
    let raw = run_git(cwd, &["status", "--porcelain=v2", "-z", "--untracked-files=all"])?;
    let mut status = parse_porcelain_v2_z(cwd, &raw);
    status.head = head;
    Some(status)
}

/// Parse `git status --porcelain=v2 -z` output (§7.3). NUL-separated records:
/// - `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>` — normal entry;
/// - `2 <XY> ... <score> <path>\0<origPath>` — rename/copy (two NUL-terminated paths);
/// - `? <path>` untracked, `! <path>` ignored.
fn parse_porcelain_v2_z(cwd: &Path, raw: &[u8]) -> GitStatus {
    let text = String::from_utf8_lossy(raw);
    // With -z, records are separated by NUL; rename/copy records carry the original path after an
    // extra NUL. Splitting on '\0' yields tokens where rename paths appear as separate tokens;
    // we detect them by checking whether a token looks like a status record vs a bare path tail.
    let mut status = GitStatus::default();
    let mut tokens = text.split('\0').peekable();
    while let Some(tok) = tokens.next() {
        if tok.is_empty() {
            continue;
        }
        match () {
            _ if tok.starts_with("1 ") => {
                let fields: Vec<&str> = tok.split(' ').collect();
                // 1 XY sub mH mI mW hH hI path — path is everything after field index 8.
                if fields.len() >= 9 {
                    let xy = fields[1];
                    let path = abs(cwd, &fields[8..].join(" "));
                    classify_tracked(&mut status, xy, path);
                }
            }
            _ if tok.starts_with("2 ") => {
                let fields: Vec<&str> = tok.split(' ').collect();
                if fields.len() >= 9 {
                    let xy = fields[1];
                    let path = abs(cwd, &fields[8..].join(" "));
                    classify_tracked(&mut status, xy, path.clone());
                    // original path is the next NUL token (a bare path, not a record)
                    if let Some(next) = tokens.peek() {
                        if !next.is_empty()
                            && !next.starts_with("1 ")
                            && !next.starts_with("2 ")
                            && !next.starts_with("u ")
                            && !next.starts_with("? ")
                            && !next.starts_with("! ")
                        {
                            status.tracked_modified.push(abs(cwd, next));
                            tokens.next();
                        }
                    }
                }
            }
            _ if tok.starts_with('u') => {
                // unmerged: fields 1..8 then path
                let fields: Vec<&str> = tok.splitn(9, ' ').collect();
                if fields.len() >= 9 {
                    status.tracked_modified.push(abs(cwd, fields[8]));
                }
            }
            _ if tok.starts_with("? ") => {
                status.untracked.push(abs(cwd, &tok[2..]));
            }
            _ => {} // `! ` ignored entries and anything unknown: skipped
        }
    }
    status
}

fn classify_tracked(status: &mut GitStatus, xy: &str, path: PathBuf) {
    let x = xy.chars().next().unwrap_or('.');
    let y = xy.chars().nth(1).unwrap_or('.');
    if y == 'D' || x == 'D' {
        status.tracked_deleted.push(path);
    } else if x != '.' || y != '.' {
        status.tracked_modified.push(path);
    }
}

fn abs(cwd: &Path, rel: &str) -> PathBuf {
    let p = Path::new(rel);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str, cwd: &Path) -> GitStatus {
        parse_porcelain_v2_z(cwd, raw.as_bytes())
    }

    #[test]
    fn parses_normal_and_untracked() {
        let cwd = Path::new("/repo");
        let st =
            parse("1 .M N... 100644 100644 100644 abc abc src\\a.txt\u{0}? new/file.txt\u{0}! ignored.log\u{0}", cwd);
        assert_eq!(st.tracked_modified, vec![PathBuf::from("/repo/src/a.txt")]);
        assert_eq!(st.untracked, vec![PathBuf::from("/repo/new/file.txt")]);
    }

    #[test]
    fn parses_deleted() {
        let st = parse("1 .D N... 100644 100644 000000 abc 000000 gone.txt\u{0}", Path::new("/repo"));
        assert_eq!(st.tracked_deleted, vec![PathBuf::from("/repo/gone.txt")]);
    }

    #[test]
    fn parses_rename_with_original() {
        let st = parse("2 .R N... 100644 100644 abc def R100 new.txt\u{0}old.txt\u{0}", Path::new("/repo"));
        assert!(st.tracked_modified.contains(&PathBuf::from("/repo/new.txt")));
        assert!(st.tracked_modified.contains(&PathBuf::from("/repo/old.txt")));
    }

    #[test]
    fn real_repo_if_git_available() {
        let tmp = tempfile::tempdir().unwrap();
        if !git_available() {
            return; // skip when git is missing (DoD allows this)
        }
        let run = |args: &[&str]| Command::new("git").arg("-C").arg(tmp.path()).args(args).output().unwrap();
        run(&["init", "-q"]);
        std::fs::write(tmp.path().join("t.txt"), b"x").unwrap();
        run(&["add", "t.txt"]);
        run(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "init"]);
        std::fs::write(tmp.path().join("t.txt"), b"y").unwrap();
        std::fs::write(tmp.path().join("u.txt"), b"z").unwrap();
        let st = status(tmp.path()).expect("repo status");
        assert!(st.head.is_some());
        assert_eq!(st.tracked_modified, vec![tmp.path().join("t.txt")]);
        assert_eq!(st.untracked, vec![tmp.path().join("u.txt")]);
    }
}
