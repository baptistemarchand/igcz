//! Adaptive arithmetic coding for number columns (the same design as LZMA's range coder).
//!
//! The coder only stores yes/no answers, each with a probability it learns as it goes. A number
//! (the error of a guess) becomes a short series of questions:
//!
//!   1. was the guess exact?
//!   2. was the error negative?
//!   3. how many binary digits does it have?   (one "more digits?" at a time)
//!   4. what are those digits?
//!
//! Each question has its own probabilities, with a separate set per "context": how big the last
//! two errors were, so calm and turbulent stretches of a flight each learn their own odds.

const PROB_BITS: u32 = 11;
const PROB_ONE: u16 = 1 << PROB_BITS;
pub const PROB_INIT: u16 = PROB_ONE / 2;
/// How fast probabilities follow the data: each answer moves them 1/32 of the way.
const MOVE: u32 = 5;
const TOP: u32 = 1 << 24;

/// Size of the last two errors: 0, 1, 2-3, 4-7, ..., 64+.
const CONTEXTS: usize = 8;
const MAX_DIGITS: usize = 64;
/// Digits after the leading 1 that get learned odds; later ones cost exactly one bit.
const LEARNED_DIGITS: usize = 6;

/// A value too large for the coder.
#[derive(Debug, PartialEq, Eq)]
pub struct NumberTooLarge;

/// A stream that cannot come from the encoder.
#[derive(Debug, PartialEq, Eq)]
pub struct Corrupt;

pub struct Encoder {
    low: u64,
    range: u32,
    cache: u8,
    cache_size: u64,
    out: Vec<u8>,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    pub fn new() -> Self {
        Encoder { low: 0, range: 0xFFFF_FFFF, cache: 0, cache_size: 1, out: Vec::new() }
    }

    fn shift_low(&mut self) {
        let low = self.low;
        if !(0xFF00_0000..=0xFFFF_FFFF).contains(&low) {
            // The top byte is final (or a carry just made it final): write it and any pending 0xFF bytes.
            let carry = (low >> 32) as u8;
            let mut temp = self.cache;
            loop {
                self.out.push(temp.wrapping_add(carry));
                temp = 0xFF;
                self.cache_size -= 1;
                if self.cache_size == 0 {
                    break;
                }
            }
            self.cache = (low >> 24) as u8;
        }
        self.cache_size += 1;
        self.low = (low & 0x00FF_FFFF) << 8;
    }

    #[inline]
    fn normalize(&mut self) {
        while self.range < TOP {
            self.range <<= 8;
            self.shift_low();
        }
    }

    /// Stores one yes/no answer using (then updating) the probability `p`.
    #[inline]
    pub fn bit(&mut self, p: &mut u16, b: bool) {
        let bound = (self.range >> PROB_BITS) * u32::from(*p);
        if b {
            self.low += u64::from(bound);
            self.range -= bound;
            *p -= *p >> MOVE;
        } else {
            self.range = bound;
            *p += (PROB_ONE - *p) >> MOVE;
        }
        self.normalize();
    }

    /// Stores bits that are as likely 0 as 1: exactly one bit each.
    pub fn direct(&mut self, value: u64, nbits: u32) {
        let mut k = nbits;
        while k > 0 {
            k -= 1;
            self.range >>= 1;
            if (value >> k) & 1 != 0 {
                self.low += u64::from(self.range);
            }
            self.normalize();
        }
    }

    /// Flushes the pending bytes and gives the stream.
    pub fn finish(mut self) -> Vec<u8> {
        for _ in 0..5 {
            self.shift_low();
        }
        self.out
    }
}

pub struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    code: u64,
}

impl<'a> Decoder<'a> {
    /// Reads the stream that starts at `data[pos]`.
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        let mut d = Decoder { data, pos, range: 0xFFFF_FFFF, code: 0 };
        for _ in 0..5 {
            d.code = (d.code << 8) | u64::from(d.next_byte());
        }
        d
    }

    /// Past the end the stream reads as zeros, like the encoder's implicit padding.
    #[inline]
    fn next_byte(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos = self.pos.saturating_add(1);
        b
    }

    #[inline]
    fn normalize(&mut self) {
        while self.range < TOP {
            self.range <<= 8;
            self.code = ((self.code << 8) | u64::from(self.next_byte())) & 0xFFFF_FFFF;
        }
    }

    #[inline]
    pub fn bit(&mut self, p: &mut u16) -> bool {
        let bound = (self.range >> PROB_BITS) * u32::from(*p);
        let b = self.code >= u64::from(bound);
        if b {
            self.code -= u64::from(bound);
            self.range -= bound;
            *p -= *p >> MOVE;
        } else {
            self.range = bound;
            *p += (PROB_ONE - *p) >> MOVE;
        }
        self.normalize();
        b
    }

    pub fn direct(&mut self, nbits: u32) -> u64 {
        let mut value: u64 = 0;
        for _ in 0..nbits {
            self.range >>= 1;
            let b = self.code >= u64::from(self.range);
            if b {
                self.code -= u64::from(self.range);
            }
            value = (value << 1) | u64::from(b);
            self.normalize();
        }
        value
    }
}

/// The learned probabilities for one column.
struct Model {
    exact: [u16; CONTEXTS],
    negative: [u16; CONTEXTS * 3],
    more_digits: [[u16; MAX_DIGITS]; CONTEXTS],
    /// One small binary tree of learned odds per digit count (only the first 2^(learned+1) nodes are used).
    digits: [[u16; 2 << LEARNED_DIGITS]; MAX_DIGITS],
}

impl Model {
    fn new() -> Box<Model> {
        Box::new(Model {
            exact: [PROB_INIT; CONTEXTS],
            negative: [PROB_INIT; CONTEXTS * 3],
            more_digits: [[PROB_INIT; MAX_DIGITS]; CONTEXTS],
            digits: [[PROB_INIT; 2 << LEARNED_DIGITS]; MAX_DIGITS],
        })
    }
}

fn bit_length(x: u64) -> usize {
    (64 - x.leading_zeros()) as usize
}

fn context(e1: i64, e2: i64) -> usize {
    bit_length(e1.unsigned_abs().saturating_add(e2.unsigned_abs())).min(CONTEXTS - 1)
}

fn sign_context(ctx: usize, e1: i64) -> usize {
    ctx * 3
        + if e1 < 0 {
            0
        } else if e1 == 0 {
            1
        } else {
            2
        }
}

fn write_error(enc: &mut Encoder, m: &mut Model, e: i64, e1: i64, e2: i64) -> Result<(), NumberTooLarge> {
    let ctx = context(e1, e2);
    enc.bit(&mut m.exact[ctx], e != 0);
    if e == 0 {
        return Ok(());
    }
    enc.bit(&mut m.negative[sign_context(ctx, e1)], e < 0);

    let magnitude = e.unsigned_abs();
    let n = bit_length(magnitude);
    if n >= MAX_DIGITS {
        return Err(NumberTooLarge);
    }
    let more = &mut m.more_digits[ctx];
    for p in &mut more[..n - 1] {
        enc.bit(p, true);
    }
    enc.bit(&mut more[n - 1], false);

    // The leading digit is always 1: send the n-1 digits after it.
    let learned = (n - 1).min(LEARNED_DIGITS);
    let tree = &mut m.digits[n];
    let mut node = 1;
    let mut k = n - 1;
    for _ in 0..learned {
        k -= 1;
        let b = ((magnitude >> k) & 1) as usize;
        enc.bit(&mut tree[node], b != 0);
        node = node * 2 + b;
    }
    let rest = (n - 1 - learned) as u32;
    if rest > 0 {
        enc.direct(magnitude & ((1u64 << rest) - 1), rest);
    }
    Ok(())
}

fn read_error(dec: &mut Decoder, m: &mut Model, e1: i64, e2: i64) -> Result<i64, Corrupt> {
    let ctx = context(e1, e2);
    if !dec.bit(&mut m.exact[ctx]) {
        return Ok(0);
    }
    let negative = dec.bit(&mut m.negative[sign_context(ctx, e1)]);

    let more = &mut m.more_digits[ctx];
    let mut n = 1;
    while dec.bit(&mut more[n - 1]) {
        n += 1;
        if n >= MAX_DIGITS {
            return Err(Corrupt);
        }
    }

    let learned = (n - 1).min(LEARNED_DIGITS);
    let tree = &mut m.digits[n];
    let mut node = 1;
    for _ in 0..learned {
        node = node * 2 + usize::from(dec.bit(&mut tree[node]));
    }
    let mut magnitude = node as u64; // the leading 1 plus the learned digits
    let rest = (n - 1 - learned) as u32;
    if rest > 0 {
        magnitude = (magnitude << rest) | dec.direct(rest);
    }
    let signed = magnitude as i64; // n <= 63 digits always fits
    Ok(if negative { -signed } else { signed })
}

/// `slope` guesses "same change as last time"; otherwise the guess is "same value as last time".
pub fn write_column(enc: &mut Encoder, values: &[i64], slope: bool) -> Result<(), NumberTooLarge> {
    let mut m = Model::new();
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for &v in values {
        let change = v.checked_sub(prev).ok_or(NumberTooLarge)?;
        let e = change.checked_sub(if slope { prev_change } else { 0 }).ok_or(NumberTooLarge)?;
        write_error(enc, &mut m, e, e1, e2)?;
        e2 = e1;
        e1 = e;
        prev_change = change;
        prev = v;
    }
    Ok(())
}

/// Reads `count` values. The caller checks that `count` is a size it accepts to allocate.
pub fn read_column(dec: &mut Decoder, count: usize, slope: bool) -> Result<Vec<i64>, Corrupt> {
    let mut m = Model::new();
    let mut values = Vec::with_capacity(count);
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for _ in 0..count {
        let e = read_error(dec, &mut m, e1, e2)?;
        let guess = prev.checked_add(if slope { prev_change } else { 0 }).ok_or(Corrupt)?;
        let v = guess.checked_add(e).ok_or(Corrupt)?;
        e2 = e1;
        e1 = e;
        prev_change = v.checked_sub(prev).ok_or(Corrupt)?;
        prev = v;
        values.push(v);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_round_trip() {
        let big: Vec<i64> = (0..3000).map(|i| (i * 7919) % 1000 - 500).collect();
        let cases: [&[i64]; 5] =
            [&[], &[0], &[5; 200], &[2_749_164, 2_749_168, 2_749_171, -5_000_000, 0, 3, 1 << 40, -(1 << 40)], &big];

        let mut enc = Encoder::new();
        for values in cases {
            write_column(&mut enc, values, true).unwrap();
            write_column(&mut enc, values, false).unwrap();
        }
        enc.direct(0b1011, 4); // a marker right after, to check the decoder stays in step
        let data = enc.finish();

        let mut dec = Decoder::new(&data, 0);
        for values in cases {
            for slope in [true, false] {
                assert_eq!(read_column(&mut dec, values.len(), slope).unwrap(), values);
            }
        }
        assert_eq!(dec.direct(4), 0b1011);
    }

    #[test]
    fn carry_heavy_stream() {
        // Answers that go against the learned odds push carries through runs of 0xFF bytes.
        let answers: Vec<bool> =
            (0..53_000u64).map(|i| if i < 50_000 { ((i * 2654435761) >> 7) % 97 == 0 } else { true }).collect();
        let mut enc = Encoder::new();
        let mut p = PROB_INIT;
        for &a in &answers {
            enc.bit(&mut p, a);
        }
        let data = enc.finish();
        let mut dec = Decoder::new(&data, 0);
        p = PROB_INIT;
        for &a in &answers {
            assert_eq!(dec.bit(&mut p), a);
        }
    }

    #[test]
    fn exact_guesses_are_nearly_free() {
        let values: Vec<i64> = (0..10_000).map(|i| i * 3).collect();
        let mut enc = Encoder::new();
        write_column(&mut enc, &values, true).unwrap();
        assert!(enc.finish().len() < 100);
    }

    #[test]
    fn too_large_numbers_are_refused() {
        let mut enc = Encoder::new();
        // The second error is i64::MIN: 64 binary digits.
        assert_eq!(write_column(&mut enc, &[i64::MAX, -1], false), Err(NumberTooLarge));
    }

    #[test]
    fn largest_numbers_round_trip() {
        let values = [i64::MAX, 0, i64::MIN + 1, 0];
        let mut enc = Encoder::new();
        write_column(&mut enc, &values, false).unwrap();
        let data = enc.finish();
        assert_eq!(read_column(&mut Decoder::new(&data, 0), values.len(), false).unwrap(), values);
    }
}
