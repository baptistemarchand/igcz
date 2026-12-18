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
struct Model<const N: usize = CONTEXTS> {
    exact: [u16; N],
    /// Also by the sign of the last error.
    negative: [[u16; 3]; N],
    more_digits: [[u16; MAX_DIGITS]; N],
    /// One small binary tree of learned odds per digit count (only the first 2^(learned+1) nodes are used).
    digits: [[u16; 2 << LEARNED_DIGITS]; MAX_DIGITS],
}

impl<const N: usize> Model<N> {
    fn new() -> Box<Self> {
        Box::new(Model {
            exact: [PROB_INIT; N],
            negative: [[PROB_INIT; 3]; N],
            more_digits: [[PROB_INIT; MAX_DIGITS]; N],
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

fn sign_context(e1: i64) -> usize {
    (e1.signum() + 1) as usize
}

fn write_error<const N: usize>(
    enc: &mut Encoder,
    m: &mut Model<N>,
    e: i64,
    ctx: usize,
    e1: i64,
) -> Result<(), NumberTooLarge> {
    enc.bit(&mut m.exact[ctx], e != 0);
    if e == 0 {
        return Ok(());
    }
    enc.bit(&mut m.negative[ctx][sign_context(e1)], e < 0);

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

fn read_error<const N: usize>(dec: &mut Decoder, m: &mut Model<N>, ctx: usize, e1: i64) -> Result<i64, Corrupt> {
    if !dec.bit(&mut m.exact[ctx]) {
        return Ok(0);
    }
    let negative = dec.bit(&mut m.negative[ctx][sign_context(e1)]);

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

/// Cosine of each whole degree of latitude, times 4096 (never below 64, so the poles stay usable).
const COS: [i64; 91] = [
    4096, 4095, 4094, 4090, 4086, 4080, 4074, 4065, 4056, 4046, 4034, 4021, 4006, 3991, 3974, 3956, 3937, 3917, 3896,
    3873, 3849, 3824, 3798, 3770, 3742, 3712, 3681, 3650, 3617, 3582, 3547, 3511, 3474, 3435, 3396, 3355, 3314, 3271,
    3228, 3183, 3138, 3091, 3044, 2996, 2946, 2896, 2845, 2793, 2741, 2687, 2633, 2578, 2522, 2465, 2408, 2349, 2290,
    2231, 2171, 2110, 2048, 1986, 1923, 1860, 1796, 1731, 1666, 1600, 1534, 1468, 1401, 1334, 1266, 1198, 1129, 1060,
    991, 921, 852, 782, 711, 641, 570, 499, 428, 357, 286, 214, 143, 71, 64,
];
/// Moves this long (in thousandths of a minute, about 9 km) are jumps, not flying.
const TURN_MAX_MOVE: u64 = 5000;

fn round_div(a: i64, b: i64) -> i64 {
    (2 * a + b).div_euclid(2 * b)
}

/// Guess for the next move (lat, lng) of a glider that keeps its speed and half of its last turn:
/// the last move `d1`, rotated by half the angle between the move before (`d2`) and `d1`.
/// `lat` is the last latitude: a thousandth of a minute of longitude is shorter away from the equator.
///
/// Whole numbers only, so every implementation gets the same guess. Without two usable moves the
/// guess is "same move as last time", as for the other columns.
pub fn turn_guess(d1: (i64, i64), d2: (i64, i64), lat: i64) -> (i64, i64) {
    let usable =
        |d: (i64, i64)| d != (0, 0) && d.0.unsigned_abs() < TURN_MAX_MOVE && d.1.unsigned_abs() < TURN_MAX_MOVE;
    if !usable(d1) || !usable(d2) {
        return d1;
    }
    let c = COS[(lat.unsigned_abs() / 60_000).min(90) as usize];
    // Moves on a flat map, in 1/4096 of a thousandth of a minute of latitude: below 2^25.
    let (x1, y1, x2, y2) = (d1.1 * c, d1.0 * 4096, d2.1 * c, d2.0 * 4096);
    // d1 times the conjugate of d2 points along the turn; adding its length halves the angle.
    let lengths = ((x1 * x1 + y1 * y1) as u64).isqrt() * ((x2 * x2 + y2 * y2) as u64).isqrt();
    // Never negative but for the rounding of the lengths.
    let mut hx = (x1 * x2 + y1 * y2 + lengths as i64).max(0);
    let mut hy = y1 * x2 - x1 * y2;
    let shift = bit_length(hx.unsigned_abs().max(hy.unsigned_abs())).saturating_sub(30);
    hx >>= shift;
    hy >>= shift;
    let h = ((hx * hx + hy * hy) as u64).isqrt() as i64;
    if h == 0 {
        return d1; // a U-turn has no half
    }
    (round_div(x1 * hy + y1 * hx, h * 4096), round_div(x1 * hx - y1 * hy, h * c))
}

/// `slope` guesses "same change as last time"; otherwise the guess is "same value as last time".
pub fn write_column(enc: &mut Encoder, values: &[i64], slope: bool) -> Result<(), NumberTooLarge> {
    let mut m: Box<Model> = Model::new();
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for &v in values {
        let change = v.checked_sub(prev).ok_or(NumberTooLarge)?;
        let e = change.checked_sub(if slope { prev_change } else { 0 }).ok_or(NumberTooLarge)?;
        write_error(enc, &mut m, e, context(e1, e2), e1)?;
        e2 = e1;
        e1 = e;
        prev_change = change;
        prev = v;
    }
    Ok(())
}

/// Reads `count` values. The caller checks that `count` is a size it accepts to allocate.
pub fn read_column(dec: &mut Decoder, count: usize, slope: bool) -> Result<Vec<i64>, Corrupt> {
    let mut m: Box<Model> = Model::new();
    let mut values = Vec::with_capacity(count);
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for _ in 0..count {
        let e = read_error(dec, &mut m, context(e1, e2), e1)?;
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

/// Size of the leader's error on the same fix: 0, 1, 2-3, 4+.
const LINKS: usize = 4;

fn link(leader_error: i64) -> usize {
    bit_length(leader_error.unsigned_abs()).min(LINKS - 1)
}

/// Errors of the "same change as last time" guess on a column already written or read.
fn slope_errors(values: &[i64]) -> impl Iterator<Item = i64> + '_ {
    let (mut prev, mut prev_change) = (0i64, 0i64);
    values.iter().map(move |&v| {
        let change = v.wrapping_sub(prev);
        let e = change.wrapping_sub(prev_change);
        prev_change = change;
        prev = v;
        e
    })
}

/// Version 7. Like `write_column` with `slope`, for a column that moves with `leader` (the two
/// altitudes): the context also has the size of the leader's error on the same fix, so a jump of
/// the leader announces a jump here.
pub fn write_linked(enc: &mut Encoder, values: &[i64], leader: &[i64]) -> Result<(), NumberTooLarge> {
    let mut m: Box<Model<{ CONTEXTS * LINKS }>> = Model::new();
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for (&v, leader_error) in values.iter().zip(slope_errors(leader)) {
        let change = v.checked_sub(prev).ok_or(NumberTooLarge)?;
        let e = change.checked_sub(prev_change).ok_or(NumberTooLarge)?;
        write_error(enc, &mut m, e, context(e1, e2) * LINKS + link(leader_error), e1)?;
        e2 = e1;
        e1 = e;
        prev_change = change;
        prev = v;
    }
    Ok(())
}

/// Reads one value per value of `leader`.
pub fn read_linked(dec: &mut Decoder, leader: &[i64]) -> Result<Vec<i64>, Corrupt> {
    let mut m: Box<Model<{ CONTEXTS * LINKS }>> = Model::new();
    let mut values = Vec::with_capacity(leader.len());
    let (mut prev, mut prev_change, mut e1, mut e2) = (0i64, 0i64, 0i64, 0i64);
    for leader_error in slope_errors(leader) {
        let e = read_error(dec, &mut m, context(e1, e2) * LINKS + link(leader_error), e1)?;
        let v = prev.checked_add(prev_change).and_then(|guess| guess.checked_add(e)).ok_or(Corrupt)?;
        e2 = e1;
        e1 = e;
        prev_change = v.checked_sub(prev).ok_or(Corrupt)?;
        prev = v;
        values.push(v);
    }
    Ok(values)
}

/// How to guess the next move of a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackGuess {
    /// Half of the last turn (`turn_guess`), not "same move as last time".
    pub turn: bool,
    /// Same speed, not same move: the guess times (this time step / last time step).
    pub speed: bool,
}

/// Time steps longer than this (in seconds) say little about the speed.
const STEP_MAX: i64 = 60;
/// Time step before a fix: 1 s or less, 2-3 s, 4-9 s, 10 s and more.
const STEPS: usize = 4;

fn step_class(step: i64) -> usize {
    match step {
        ..=1 => 0,
        2..=3 => 1,
        4..=9 => 2,
        _ => 3,
    }
}

/// `move_` grown or shrunk like the time step, when the two steps are usable and differ.
fn at_same_speed(move_: i64, step: i64, last_step: i64) -> i64 {
    let usable = |s: i64| (1..=STEP_MAX).contains(&s);
    if !usable(step) || !usable(last_step) || step == last_step || move_.unsigned_abs() >= 1 << 40 {
        return move_;
    }
    round_div(move_ * step, last_step)
}

/// The last two moves of a track, and the errors of the last two guesses on each axis.
#[derive(Default)]
struct Track {
    time: i64,
    last_step: i64,
    lat: i64,
    lng: i64,
    d1: (i64, i64),
    d2: (i64, i64),
    lat_errors: (i64, i64),
    lng_errors: (i64, i64),
}

impl Track {
    /// The guess for the fix at `time`, and the class of its time step.
    fn guess(&self, time: i64, how: TrackGuess) -> ((i64, i64), usize) {
        let step = time.wrapping_sub(self.time);
        let mut guess = if how.turn { turn_guess(self.d1, self.d2, self.lat) } else { self.d1 };
        if how.speed {
            guess = (at_same_speed(guess.0, step, self.last_step), at_same_speed(guess.1, step, self.last_step));
        }
        (guess, step_class(step))
    }

    fn step(&mut self, time: i64, lat: i64, lng: i64, d: (i64, i64), e: (i64, i64)) {
        self.last_step = time.wrapping_sub(self.time);
        self.time = time;
        self.d2 = self.d1;
        self.d1 = d;
        self.lat_errors = (e.0, self.lat_errors.0);
        self.lng_errors = (e.1, self.lng_errors.0);
        self.lat = lat;
        self.lng = lng;
    }

    fn contexts(&self, class: usize) -> (usize, usize) {
        (
            context(self.lat_errors.0, self.lat_errors.1) * STEPS + class,
            context(self.lng_errors.0, self.lng_errors.1) * STEPS + class,
        )
    }
}

type TrackModel = Box<Model<{ CONTEXTS * STEPS }>>;

/// Version 7. Latitude and longitude together, fix by fix, with the times of the fixes (already
/// written). The guess is chosen by `how`; then each axis codes its own error with its own
/// probabilities, as `write_column` does, the context also having the class of the time step.
pub fn write_track(
    enc: &mut Encoder,
    time: &[i64],
    lat: &[i64],
    lng: &[i64],
    how: TrackGuess,
) -> Result<(), NumberTooLarge> {
    let (mut lat_model, mut lng_model): (TrackModel, TrackModel) = (Model::new(), Model::new());
    let mut t = Track::default();
    for ((&time, &a), &o) in time.iter().zip(lat).zip(lng) {
        let d = (a.checked_sub(t.lat).ok_or(NumberTooLarge)?, o.checked_sub(t.lng).ok_or(NumberTooLarge)?);
        let (guess, class) = t.guess(time, how);
        let e = (d.0.checked_sub(guess.0).ok_or(NumberTooLarge)?, d.1.checked_sub(guess.1).ok_or(NumberTooLarge)?);
        let ctx = t.contexts(class);
        write_error(enc, &mut lat_model, e.0, ctx.0, t.lat_errors.0)?;
        write_error(enc, &mut lng_model, e.1, ctx.1, t.lng_errors.0)?;
        t.step(time, a, o, d, e);
    }
    Ok(())
}

/// Reads one fix per value of `time`: their latitudes and their longitudes.
pub fn read_track(dec: &mut Decoder, time: &[i64], how: TrackGuess) -> Result<(Vec<i64>, Vec<i64>), Corrupt> {
    let (mut lat_model, mut lng_model): (TrackModel, TrackModel) = (Model::new(), Model::new());
    let (mut lat, mut lng) = (Vec::with_capacity(time.len()), Vec::with_capacity(time.len()));
    let mut t = Track::default();
    for &time in time {
        let (guess, class) = t.guess(time, how);
        let ctx = t.contexts(class);
        let e = (
            read_error(dec, &mut lat_model, ctx.0, t.lat_errors.0)?,
            read_error(dec, &mut lng_model, ctx.1, t.lng_errors.0)?,
        );
        let d = (guess.0.checked_add(e.0).ok_or(Corrupt)?, guess.1.checked_add(e.1).ok_or(Corrupt)?);
        let (a, o) = (t.lat.checked_add(d.0).ok_or(Corrupt)?, t.lng.checked_add(d.1).ok_or(Corrupt)?);
        t.step(time, a, o, d, e);
        lat.push(a);
        lng.push(o);
    }
    Ok((lat, lng))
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

    #[test]
    fn turn_guess_follows_a_circle() {
        // A circle of 40 fixes at 45 degrees north: the guess should land within a unit of the track.
        let points: Vec<(i64, i64)> = (0..80)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::TAU / 40.0;
                (2_700_000 + (600.0 * a.sin()).round() as i64, 360_000 + (600.0 * a.cos() / 0.7).round() as i64)
            })
            .collect();
        let (mut turn, mut straight) = (0, 0);
        for w in points.windows(4) {
            let d = |i: usize| (w[i].0 - w[i - 1].0, w[i].1 - w[i - 1].1);
            let guess = turn_guess(d(2), d(1), w[2].0);
            turn += (d(3).0 - guess.0).abs() + (d(3).1 - guess.1).abs();
            straight += (d(3).0 - d(2).0).abs() + (d(3).1 - d(2).1).abs();
        }
        assert!(turn * 3 < straight * 2, "turn {turn}, straight {straight}");
    }

    #[test]
    fn turn_guess_keeps_straight_lines_and_odd_moves() {
        assert_eq!(turn_guess((7, -3), (7, -3), 2_700_000), (7, -3));
        assert_eq!(turn_guess((7, -3), (0, 0), 2_700_000), (7, -3));
        assert_eq!(turn_guess((7, -3), (-7, 3), 0), (7, -3)); // U-turn
        assert_eq!(turn_guess((6000, 1), (5, 5), 0), (6000, 1));
        assert_eq!(turn_guess((4999, -4999), (-4999, 4999), i64::MIN), (4999, -4999));
        // The largest moves, at every latitude, must not overflow.
        for lat in (0..=5_400_000).step_by(60_000) {
            for d2 in [(4999, 4999), (-4999, 1), (1, -4999), (4999, -4998)] {
                turn_guess((4999, 4999), d2, lat);
                turn_guess((-4999, 4999), d2, -lat);
            }
        }
    }

    const GUESSES: [TrackGuess; 4] = [
        TrackGuess { turn: false, speed: false },
        TrackGuess { turn: true, speed: false },
        TrackGuess { turn: false, speed: true },
        TrackGuess { turn: true, speed: true },
    ];

    #[test]
    fn tracks_and_linked_columns_round_trip() {
        let lat: Vec<i64> = (0..3000i64).map(|i| 2_700_000 + i * 3 + (i * 7919) % 23).collect();
        let lng: Vec<i64> = (0..3000i64).map(|i| -360_000 + i * 2 - (i * 104_729) % 31).collect();
        // Steps of 1 to 5 s, some long gaps, some fixes going back in time.
        let mut clock = 40_000;
        let time: Vec<i64> = (0..3000i64)
            .map(|i| {
                clock += if i % 97 == 0 {
                    300
                } else if i % 211 == 0 {
                    -3
                } else {
                    1 + (i * 31) % 5
                };
                clock
            })
            .collect();
        let jumps = [0, i64::MAX / 4, -(i64::MAX / 4), 5, 5, 5, 1 << 40, 0, -7];
        let odd_times = [i64::MIN, i64::MAX, 0, 1, 3, 3, -(1 << 50), 7, 9];
        let mut enc = Encoder::new();
        for how in GUESSES {
            write_track(&mut enc, &time, &lat, &lng, how).unwrap();
            write_track(&mut enc, &odd_times, &jumps, &jumps, how).unwrap();
            write_track(&mut enc, &[], &[], &[], how).unwrap();
        }
        write_linked(&mut enc, &lng, &lat).unwrap();
        write_linked(&mut enc, &jumps, &jumps).unwrap();
        enc.direct(0b1011, 4);
        let data = enc.finish();

        let mut dec = Decoder::new(&data, 0);
        for how in GUESSES {
            assert_eq!(read_track(&mut dec, &time, how).unwrap(), (lat.clone(), lng.clone()));
            assert_eq!(read_track(&mut dec, &odd_times, how).unwrap(), (jumps.to_vec(), jumps.to_vec()));
            assert_eq!(read_track(&mut dec, &[], how).unwrap(), (vec![], vec![]));
        }
        assert_eq!(read_linked(&mut dec, &lat).unwrap(), lng);
        assert_eq!(read_linked(&mut dec, &jumps).unwrap(), jumps);
        assert_eq!(dec.direct(4), 0b1011);
    }

    #[test]
    fn same_speed_follows_the_time_step() {
        assert_eq!(at_same_speed(10, 2, 1), 20);
        assert_eq!(at_same_speed(10, 1, 3), 3);
        assert_eq!(at_same_speed(-10, 1, 4), -2); // -2.5 rounds up
        assert_eq!(at_same_speed(10, 3, 3), 10);
        assert_eq!(at_same_speed(10, 0, 1), 10);
        assert_eq!(at_same_speed(10, -2, 1), 10);
        assert_eq!(at_same_speed(10, 61, 1), 10);
        assert_eq!(at_same_speed(1 << 40, 2, 1), 1 << 40);
        // A track at 5 units per second, logged every 1 to 4 s: exact guesses but for the first two fixes.
        let time: Vec<i64> = (0..500i64).scan(0, |t, i| Some(std::mem::replace(t, *t + 1 + i % 4))).collect();
        let lat: Vec<i64> = time.iter().map(|t| t * 5).collect();
        let size = |speed: bool| {
            let mut enc = Encoder::new();
            write_track(&mut enc, &time, &lat, &lat, TrackGuess { turn: false, speed }).unwrap();
            enc.finish().len()
        };
        assert!(size(true) * 4 < size(false), "{} {}", size(true), size(false));
    }

    #[test]
    fn too_large_track_moves_are_refused() {
        let mut enc = Encoder::new();
        let how = TrackGuess { turn: true, speed: true };
        assert_eq!(write_track(&mut enc, &[0, 1], &[i64::MAX, -1], &[0, 0], how), Err(NumberTooLarge));
        assert_eq!(write_linked(&mut enc, &[i64::MAX, -1], &[0, 0]), Err(NumberTooLarge));
    }
}
