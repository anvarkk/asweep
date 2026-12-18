use std::path::Path;

use fastrand;

/// SHA-1 (public-domain style implementation, no crates) — used only for candidate ids (§7.2).
fn sha1_hex(input: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (input.len() as u64) * 8;

    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, chunk) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = String::with_capacity(40);
    for word in h {
        out.push_str(&format!("{:08x}", word));
    }
    out
}

fn b36(n: u32, len: usize) -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    // Exact fixed width: emit exactly `len` base36 digits (high digits truncated).
    let mut n = n as u64;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        out.insert(0, ALPHABET[(n % 36) as usize] as char);
        n /= 36;
    }
    out
}

/// `scan_<epoch-ms>_<6 base36>` (§7.9).
pub fn new_scan_id() -> String {
    format!("scan_{}_{}", crate::core::time::now_ms(), b36(fastrand::u32(..), 6))
}

/// `run_<epoch-ms>_<6 base36>` (§7.9).
pub fn new_run_id() -> String {
    format!("run_{}_{}", crate::core::time::now_ms(), b36(fastrand::u32(..), 6))
}

/// `txn_<yyyymmdd-hhmmss>_<6 base36>` (§7.9).
pub fn new_txn_id() -> String {
    format!("txn_{}_{}", crate::core::time::txn_stamp(crate::core::time::now_ms()), b36(fastrand::u32(..), 6))
}

/// Candidate id: sha1(category + '\0' + canonical path) (§7.2).
pub fn candidate_id(category: &str, path: &Path) -> String {
    let norm = crate::core::fsx::norm_path(path);
    let input = format!("{}\u{0}{}", category, norm);
    sha1_hex(input.as_bytes())
}

/// Process candidate id: `proc:<pid>:<start_time_ms>` (§7.2).
pub fn process_id(pid: u32, start_time_ms: i64) -> String {
    format!("proc:{}:{}", pid, start_time_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn ids_have_expected_prefixes() {
        assert!(new_scan_id().starts_with("scan_"));
        assert!(new_run_id().starts_with("run_"));
        let t = new_txn_id();
        assert!(t.starts_with("txn_") && t.len() == 4 + 15 + 1 + 6);
    }

    #[test]
    fn candidate_ids_stable_and_distinct() {
        let a = candidate_id("project", std::path::Path::new("/x/y"));
        let b = candidate_id("project", std::path::Path::new("/x/z"));
        assert_eq!(a, candidate_id("project", std::path::Path::new("/x/y")));
        assert_ne!(a, b);
    }
}
