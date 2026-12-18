use std::io::Read;

use ruzstd::streaming_decoder::StreamingDecoder;

/// Counting wrapper to learn how many input bytes a decoder consumed (ruzstd does not expose it).
struct CountRead<R> {
    inner: R,
    pos: usize,
}

impl<R: Read> Read for CountRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos += n;
        Ok(n)
    }
}

/// Decode a (possibly multi-frame) zstd stream into memory (§9.2). Frames are decoded in a loop,
/// so files with several consecutive frames are supported.
pub fn decode_zstd_to_vec<R: Read>(mut input: R) -> std::io::Result<Vec<u8>> {
    let mut compressed = Vec::new();
    input.read_to_end(&mut compressed)?;

    // Heuristic fast path: plain data without the zstd magic is returned as-is.
    if compressed.len() < 4 || compressed[..2] != [0x28, 0xB5, 0x2F, 0xFD][..2] {
        return Ok(compressed);
    }

    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < compressed.len() {
        let counter = CountRead { inner: &compressed[offset..], pos: 0 };
        let mut decoder = match StreamingDecoder::new(counter) {
            Ok(d) => d,
            Err(e) if out.is_empty() && offset == 0 => return Err(std::io::Error::other(e)),
            // trailing garbage between frames: stop
            Err(_) => break,
        };
        let mut frame_out = Vec::new();
        match decoder.read_to_end(&mut frame_out) {
            Ok(_) => out.extend_from_slice(&frame_out),
            Err(e) if out.is_empty() && offset == 0 => return Err(std::io::Error::other(e)),
            Err(_) => break,
        }
        let consumed = decoder.into_inner().pos;
        if consumed == 0 {
            break;
        }
        offset += consumed;
    }
    Ok(out)
}

/// Decode zstd (or pass through plain data), then split into lines of `&[u8]`.
pub fn decode_zstd_lines<R: Read>(input: R) -> std::io::Result<Vec<Vec<u8>>> {
    let data = decode_zstd_to_vec(input)?;
    Ok(data.split(|&b| b == b'\n').filter(|l| !l.is_empty()).map(|l| l.to_vec()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // Single-frame zstd of "hello world\nsecond line\n" (generated once, committed as bytes).
    const SINGLE_FRAME: &[u8] = include_bytes!("../../tests/fixtures/zstd/single_frame.zst");
    // Multi-frame zstd (two frames concatenated) of the same text.
    const MULTI_FRAME: &[u8] = include_bytes!("../../tests/fixtures/zstd/multi_frame.zst");

    #[test]
    fn decodes_single_frame() {
        let lines = decode_zstd_lines(Cursor::new(SINGLE_FRAME)).unwrap();
        assert_eq!(lines, vec![b"hello world".to_vec(), b"second line".to_vec()]);
    }

    #[test]
    fn decodes_multi_frame() {
        let lines = decode_zstd_lines(Cursor::new(MULTI_FRAME)).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], b"hello world".to_vec());
    }

    #[test]
    fn plain_passthrough() {
        let out = decode_zstd_to_vec(Cursor::new(b"plain text")).unwrap();
        assert_eq!(out, b"plain text");
    }
}
