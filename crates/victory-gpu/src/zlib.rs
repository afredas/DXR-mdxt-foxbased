//! Zlib helpers for the on-disk caches: level-1 compression (fast, and the
//! only level the caches use) and a decompressor that knows how much to
//! expect.
//!
//! The streams are raw deflate (no zlib header): the caches put their own
//! magic and lengths around them, and the raw form saves the header and
//! the adler-32 of every entry.

use zlib_rs::{compress_bound, compress_slice, DeflateConfig, Inflate, InflateFlush, ReturnCode, Status};

/// How much is decompressed at a time.
const CHUNK: usize = 64 << 10;

/// Compresses with zlib level 1 (fast).
///
/// Returns `None` when the compressed form would not be smaller. Callers
/// must keep the original bytes in that case and record that the entry is
/// raw; compressed bytes are not self-describing.
pub fn compress(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let mut buf = vec![0u8; compress_bound(data.len())];
    // A negative window size is raw deflate: no header, no checksum.
    let config = DeflateConfig { window_bits: -15, ..DeflateConfig::new(1) };
    let (packed, rc) = compress_slice(&mut buf, data, config);
    if rc == ReturnCode::Ok && packed.len() < data.len() {
        Some(packed.to_vec())
    } else {
        None
    }
}

/// Decompresses a raw deflate stream. `hint` is how many bytes to expect
/// (the caller knows the length it wrote); the result is `None` when the
/// stream is cut short or damaged.
pub fn decompress(data: &[u8], hint: usize) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let mut state = Inflate::new(false, 15);
    let mut out = Vec::with_capacity(hint.min(64 << 20));
    let mut buf = vec![0u8; CHUNK];
    let mut at = 0;
    loop {
        let before_in = state.total_in();
        let before_out = state.total_out();
        let status = state.decompress(&data[at..], &mut buf, InflateFlush::NoFlush).ok()?;
        let used = (state.total_in() - before_in) as usize;
        let made = (state.total_out() - before_out) as usize;
        out.extend_from_slice(&buf[..made]);
        at += used;
        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                // No progress and no end: the stream is cut short.
                if used == 0 && made == 0 {
                    return None;
                }
                if at >= data.len() {
                    return None;
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_comes_back_unchanged() {
        for payload in [
            &b""[..],
            &b"a"[..],
            &b"the quick brown fox jumps over the lazy dog"[..],
            &vec![0x5au8; 100_000],
            &(0..=255u8).cycle().take(300_000).collect::<Vec<u8>>(),
        ] {
            let packed = compress(payload);
            if let Some(packed) = packed {
                assert_eq!(decompress(&packed, payload.len()).as_deref(), Some(payload));
            }
        }
    }

    #[test]
    fn a_compressible_payload_gets_smaller() {
        let payload = vec![0u8; 64 << 10];
        let packed = compress(&payload).expect("compressible");
        assert!(packed.len() < payload.len(), "{}", packed.len());
        assert_eq!(decompress(&packed, payload.len()).as_deref(), Some(&payload[..]));
    }

    #[test]
    fn a_damaged_stream_is_not_read() {
        let packed = compress(&vec![7u8; 4096]).expect("compressible");
        assert!(decompress(&packed[..packed.len() - 1], 4096).is_none());
        assert!(decompress(&[], 4096).is_none());
        assert!(decompress(&[0xff, 0xff, 0xff], 4096).is_none());
    }
}
