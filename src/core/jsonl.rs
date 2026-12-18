use std::io::{BufRead, Read};

use crate::core::MAX_JSONL_LINE_BYTES;

/// Streaming JSONL reader with a per-line byte cap (§7.1/§9.1). Lines longer than the cap are
/// skipped and counted (aggregated warning), broken lines surface as `Ok(None)` skips via the
/// caller's own parsing decisions — this layer only guarantees bounded reads.
pub struct JsonlReader<R> {
    reader: R,
    max_bytes: usize,
    pub long_lines_skipped: u64,
}

impl<R: BufRead> JsonlReader<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, max_bytes: MAX_JSONL_LINE_BYTES, long_lines_skipped: 0 }
    }

    /// Read the next non-empty line. Returns `Ok(None)` at EOF. Over-long lines are drained and
    /// skipped; each skipped line increments `long_lines_skipped`.
    pub fn next_line(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut buf: Vec<u8> = Vec::new();
            // Read up to max_bytes+1 so we can detect overflow.
            let n = (&mut self.reader).take((self.max_bytes + 1) as u64).read_until(b'\n', &mut buf)?;
            if n == 0 {
                return Ok(None);
            }
            let ends_with_newline = buf.last() == Some(&b'\n');
            if !ends_with_newline && buf.len() > self.max_bytes {
                // Over-long line: drain the remainder until newline or EOF.
                loop {
                    let mut discard: Vec<u8> = Vec::new();
                    let m = (&mut self.reader).take((self.max_bytes + 1) as u64).read_until(b'\n', &mut discard)?;
                    if m == 0 || discard.last() == Some(&b'\n') {
                        break;
                    }
                }
                self.long_lines_skipped += 1;
                continue;
            }
            // Strip the trailing newline (if any) and blank lines.
            while buf.last() == Some(&b'\n') || buf.last() == Some(&b'\r') {
                buf.pop();
            }
            if buf.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            return Ok(Some(buf));
        }
    }

    /// Iterate all lines, calling `f` for each raw line bytes. Returns `(processed, long_skipped)`.
    pub fn for_each_line(mut self, mut f: impl FnMut(&[u8])) -> std::io::Result<(usize, u64)> {
        let mut processed = 0;
        while let Some(line) = self.next_line()? {
            f(&line);
            processed += 1;
        }
        Ok((processed, self.long_lines_skipped))
    }
}

/// Parse a JSON value from line bytes; callers decide how to treat parse errors.
pub fn parse_json(line: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lines_and_strips_newlines() {
        let data = b"{\"a\":1}\n{\"b\":2}\r\n\n";
        let mut r = JsonlReader::new(Cursor::new(data));
        assert_eq!(r.next_line().unwrap(), Some(b"{\"a\":1}".to_vec()));
        assert_eq!(r.next_line().unwrap(), Some(b"{\"b\":2}".to_vec()));
        assert_eq!(r.next_line().unwrap(), None);
    }

    #[test]
    fn long_lines_are_skipped_with_counter() {
        let mut data = Vec::new();
        data.extend(vec![b'x'; 100]);
        data.push(b'\n');
        data.extend(b"short\n");
        let mut r = JsonlReader { reader: Cursor::new(data), max_bytes: 50, long_lines_skipped: 0 };
        assert_eq!(r.next_line().unwrap(), Some(b"short".to_vec()));
        assert_eq!(r.long_lines_skipped, 1);
    }

    #[test]
    fn broken_json_does_not_panic_here() {
        let mut r = JsonlReader::new(Cursor::new(b"{broken\n"));
        assert!(r.next_line().unwrap().is_some());
        assert!(parse_json(b"{broken").is_none());
    }

    #[test]
    fn for_each_counts() {
        let (n, skipped) = JsonlReader::new(Cursor::new(b"a\nb\nc")).for_each_line(|_| {}).unwrap();
        assert_eq!((n, skipped), (3, 0));
    }
}
