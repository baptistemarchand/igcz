//! Raw deflate with a preset dictionary (the primer: typical header text known to both sides).
//!
//! `miniz_oxide` has no preset dictionary API, so the primer goes through the coder itself:
//! - compressing: feed the primer, flush to a byte boundary (history is kept), and drop
//!   everything written so far. Later matches may point back into the primer, which is exactly
//!   what a decoder with that dictionary expects (zlib's `zdict`).
//! - decompressing: the output buffer starts with the primer, so matches find it there, and it
//!   is dropped from the result.

use miniz_oxide::DataFormat;
use miniz_oxide::deflate::core::{CompressionStrategy, CompressorOxide, TDEFLFlush, TDEFLStatus, compress as deflate};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress as inflate};
use std::sync::OnceLock;

/// Part of the format: a new primer needs a new format version, or older files would no longer decode.
pub const PRIMER: &[u8] = include_bytes!("../../experiments/primer.txt");

// Matches reach back at most 32 KB.
const _: () = assert!(PRIMER.len() <= 32_768);

const LEVEL: u8 = 9;
const FIXED_CODES_LIMIT: usize = 4096;

/// The stream is damaged, or holds more than the caller accepts.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Corrupt,
    TooLarge,
}

/// Compressors that have already seen the primer: cloning one is much cheaper than feeding
/// the primer again for every text. The first one picks its own Huffman codes for each block,
/// the second one uses the fixed codes of the format, which is shorter for small texts.
fn primed() -> &'static [Box<CompressorOxide>; 2] {
    static PRIMED: OnceLock<[Box<CompressorOxide>; 2]> = OnceLock::new();
    PRIMED.get_or_init(|| {
        [CompressionStrategy::Default, CompressionStrategy::Fixed].map(|strategy| {
            // Boxed: the state is too large to move around on the stack.
            let mut c = Box::new(CompressorOxide::with_params(DataFormat::Raw, LEVEL, strategy, 15));
            let mut dropped = vec![0u8; PRIMER.len() * 2 + 1024];
            let (status, read, _) = deflate(&mut c, PRIMER, &mut dropped, TDEFLFlush::Sync);
            assert!(status == TDEFLStatus::Okay && read == PRIMER.len(), "the primer does not go through deflate");
            c
        })
    })
}

/// The shorter of the two ways to write `data` (see `primed`).
pub fn compress(data: &[u8]) -> Vec<u8> {
    let [dynamic, fixed] = primed();
    let dynamic = finish(dynamic.clone(), data);
    // Fixed codes only win on small texts: do not compress the large ones twice.
    if data.len() > FIXED_CODES_LIMIT {
        return dynamic;
    }
    let fixed = finish(fixed.clone(), data);
    if fixed.len() < dynamic.len() { fixed } else { dynamic }
}

fn finish(mut c: Box<CompressorOxide>, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; (data.len() / 2).max(64)];
    let mut input = data;
    let mut written = 0;
    loop {
        let (status, read, wrote) = deflate(&mut c, input, &mut out[written..], TDEFLFlush::Finish);
        input = &input[read..];
        written += wrote;
        match status {
            TDEFLStatus::Done => {
                out.truncate(written);
                return out;
            }
            TDEFLStatus::Okay => {
                if out.len() - written < 64 {
                    out.resize(out.len() * 2, 0);
                }
            }
            // Only for wrong parameters or a failing output callback: neither can happen here.
            _ => unreachable!("deflate failed: {status:?}"),
        }
    }
}

/// Decompresses `data`, refusing results longer than `max_len`.
pub fn decompress(data: &[u8], max_len: usize) -> Result<Vec<u8>, Error> {
    let start = PRIMER.len();
    let max_size = start.saturating_add(max_len);
    let mut out = vec![0u8; start.saturating_add(data.len().saturating_mul(4).max(1024)).min(max_size)];
    out[..start].copy_from_slice(PRIMER);

    let mut state = Box::<DecompressorOxide>::default();
    let mut input = data;
    let mut pos = start;
    loop {
        // The whole output is one buffer, so matches can reach the primer in front of it.
        let (status, read, wrote) = inflate(&mut state, input, &mut out, pos, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
        pos += wrote;
        match status {
            TINFLStatus::Done => {
                out.truncate(pos);
                out.drain(..start);
                return Ok(out);
            }
            TINFLStatus::HasMoreOutput => {
                input = input.get(read..).ok_or(Error::Corrupt)?;
                if out.len() >= max_size {
                    return Err(Error::TooLarge);
                }
                let new_len = out.len().saturating_mul(2).min(max_size);
                out.resize(new_len, 0);
            }
            _ => return Err(Error::Corrupt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_LIMIT: usize = usize::MAX;

    #[test]
    fn round_trip() {
        let long = "x".repeat(100_000);
        for text in ["", "HFDTM100GPSDATUM:WGS-1984\nHFFXA035", &long] {
            let packed = compress(text.as_bytes());
            assert_eq!(decompress(&packed, NO_LIMIT).unwrap(), text.as_bytes());
        }
    }

    #[test]
    fn common_header_text_costs_almost_nothing() {
        assert!(compress(b"HFDTM100GPSDATUM:WGS-1984\nHFFXA035\n").len() < 12);
    }

    #[test]
    fn garbage_is_an_error_not_a_crash() {
        assert_eq!(decompress(&[0xFF, 0xFF, 0xFF], NO_LIMIT), Err(Error::Corrupt));
    }

    #[test]
    fn a_truncated_stream_is_an_error_not_a_crash() {
        // Long and varied enough to get a dynamic Huffman block.
        let mut seed: u64 = 1;
        let mut random = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as u8
        };
        let text: Vec<u8> = (0..4000).map(|_| b'A' + random(8) * random(8)).collect();
        let packed = compress(&text);
        assert_eq!(decompress(&packed, NO_LIMIT).unwrap(), text);
        for len in 0..packed.len() {
            assert_eq!(decompress(&packed[..len], NO_LIMIT), Err(Error::Corrupt), "cut at {len}");
        }
    }

    #[test]
    fn the_size_limit_is_enforced() {
        let packed = compress(&[b'x'; 100_000]);
        assert_eq!(decompress(&packed, 99_999), Err(Error::TooLarge));
        assert_eq!(decompress(&packed, 100_000).unwrap().len(), 100_000);
    }
}
