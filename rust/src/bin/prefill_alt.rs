//! Research: two ideas on the odds of the coder, apart and together.
//!
//!     cargo run --release --features research --bin prefill_alt -- <folder of .igcz> [count] [seed] [training count] [table to write] [list to write]
//!
//! 1. Altitude in the context: the set of odds is also picked by how the altitude moves.
//! 2. Prefill: the odds of a flight start from a table learned on other flights, not from 50%.
//!
//! The table is learned on flights that are not in the measured sample. Sizes come from encoding
//! only. Each column is coded apart, with the questions of the format and the version 7 guesses.
//! "v7 context" is the context of the first version 7: the last two errors, the time step for the
//! position, the pressure altitude's error for the GNSS altitude.
//!
//! With a last argument, the table of the contexts that version 7 kept is written to that file,
//! in the layout of `experiments/prefill_v7.bin`, and the flights it was learned on are listed in the
//! file named after it (for `corpus_v7`, which counts them apart).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use igcz::arith::{Encoder, PROB_INIT, turn_guess};
use igcz::research;
use rayon::prelude::*;

const OWN: usize = 8;
const DIGITS: usize = 64 * 128;
const SHORT: usize = 500;
const INITS: [&str; 5] = [
    "no prefill (format)",
    "prefill: mean state at the end of a flight",
    "prefill: answer frequencies",
    "prefill: answer frequencies, fast start",
    "no prefill, fast start",
];

fn bit_length(x: u64) -> usize {
    (64 - x.leading_zeros()) as usize
}

/// The errors of one column: error, context, sign of the error before (0, 1, 2).
struct Stream {
    /// Which table of the variant the odds start from.
    slot: usize,
    contexts: usize,
    items: Vec<(i64, u16, u8)>,
}

/// Number of odds for `contexts`: exact, 3 signs and 64 "more digits" per context, then the digits.
fn odds(contexts: usize) -> usize {
    contexts * 68 + DIGITS
}

#[derive(Clone, Default)]
struct Stats {
    zeros: Vec<u64>,
    ones: Vec<u64>,
    ends: Vec<u64>,
    runs: u64,
}

impl Stats {
    fn add(mut self, other: Stats) -> Stats {
        if self.zeros.is_empty() {
            return other;
        }
        for (a, b) in [(&mut self.zeros, &other.zeros), (&mut self.ones, &other.ones), (&mut self.ends, &other.ends)] {
            a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
        }
        self.runs += other.runs;
        self
    }

    /// The two tables: mean state at the end of a flight, and frequency of the answers.
    fn tables(&self) -> [Vec<u16>; 2] {
        let clamp = |p: f64| (p.round() as u16).clamp(31, 2017);
        let mean = self.ends.iter().map(|&s| clamp(s as f64 / self.runs.max(1) as f64)).collect();
        let freq = self
            .zeros
            .iter()
            .zip(&self.ones)
            .map(
                |(&z, &o)| {
                    if z + o == 0 { PROB_INIT } else { clamp(2048.0 * (z as f64 + 0.4) / ((z + o) as f64 + 0.8)) }
                },
            )
            .collect();
        [mean, freq]
    }
}

struct Coder<'a> {
    enc: Encoder,
    probs: Vec<u16>,
    /// Fast start: answers seen by each odds value; it moves by 1/(seen + 2) until that is 1/32.
    seen: Option<Vec<u8>>,
    stats: Option<&'a mut Stats>,
}

impl Coder<'_> {
    fn bit(&mut self, i: usize, b: bool) {
        if let Some(s) = self.stats.as_deref_mut() {
            if b { s.ones[i] += 1 } else { s.zeros[i] += 1 }
        }
        let Some(seen) = &mut self.seen else {
            self.enc.bit(&mut self.probs[i], b);
            return;
        };
        let p = self.probs[i];
        self.enc.bit(&mut { p }, b);
        let rate = (u16::from(seen[i]) + 2).min(32);
        seen[i] = seen[i].saturating_add(1);
        self.probs[i] = (if b { p - p / rate } else { p + (2048 - p) / rate }).clamp(31, 2017);
    }
}

/// Bytes for one stream. `fast` is the number of answers each starting value counts for.
fn code(s: &Stream, init: Option<&[u16]>, fast: Option<u8>, mut stats: Option<&mut Stats>) -> usize {
    let len = odds(s.contexts);
    if let Some(st) = stats.as_deref_mut()
        && st.zeros.is_empty()
    {
        (st.zeros, st.ones, st.ends) = (vec![0; len], vec![0; len], vec![0; len]);
    }
    let mut c = Coder {
        enc: Encoder::new(),
        probs: init.map_or_else(|| vec![PROB_INIT; len], <[u16]>::to_vec),
        seen: fast.map(|start| vec![start; len]),
        stats,
    };
    let n = s.contexts;
    for &(e, ctx, sign) in &s.items {
        let ctx = ctx as usize;
        c.bit(ctx, e != 0);
        if e == 0 {
            continue;
        }
        c.bit(n + ctx * 3 + sign as usize, e < 0);
        let size = e.unsigned_abs();
        let digits = bit_length(size);
        for k in 0..digits - 1 {
            c.bit(4 * n + ctx * 64 + k, true);
        }
        c.bit(4 * n + ctx * 64 + digits - 1, false);
        let learned = (digits - 1).min(6);
        let (mut node, mut k) = (1, digits - 1);
        for _ in 0..learned {
            k -= 1;
            let b = ((size >> k) & 1) as usize;
            c.bit(68 * n + digits * 128 + node, b != 0);
            node = node * 2 + b;
        }
        let rest = (digits - 1 - learned) as u32;
        if rest > 0 {
            c.enc.direct(size & ((1u64 << rest) - 1), rest);
        }
    }
    if let Some(st) = c.stats.as_deref_mut() {
        st.ends.iter_mut().zip(&c.probs).for_each(|(x, &p)| *x += u64::from(p));
        st.runs += 1;
    }
    c.enc.finish().len()
}

/// A stream from errors, the context being the size of the last two errors, then each of `extras`
/// (a class per error and the number of classes).
fn stream(slot: usize, errors: &[i64], extras: &[(&[u8], usize)]) -> Stream {
    let contexts = extras.iter().fold(OWN, |n, (_, k)| n * k);
    let (mut e1, mut e2) = (0i64, 0i64);
    let items = errors
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            let own = bit_length(e1.unsigned_abs().saturating_add(e2.unsigned_abs())).min(OWN - 1);
            let ctx = extras.iter().fold(own, |c, (x, k)| c * k + x[i] as usize);
            let item = (e, ctx as u16, (e1.signum() + 1) as u8);
            (e2, e1) = (e1, e);
            item
        })
        .collect();
    Stream { slot, contexts, items }
}

/// Errors of "same change as last time" (`slope`) or "same value as last time".
fn errors(values: &[i64], slope: bool) -> Vec<i64> {
    let (mut prev, mut prev_change) = (0i64, 0i64);
    values
        .iter()
        .map(|&v| {
            let change = v.wrapping_sub(prev);
            let e = change.wrapping_sub(if slope { prev_change } else { 0 });
            (prev, prev_change) = (v, change);
            e
        })
        .collect()
}

fn round_div(a: i64, b: i64) -> i64 {
    (2 * a + b).div_euclid(2 * b)
}

fn at_same_speed(move_: i64, step: i64, last_step: i64) -> i64 {
    let usable = |s: i64| (1..=60).contains(&s);
    if !usable(step) || !usable(last_step) || step == last_step || move_.unsigned_abs() >= 1 << 40 {
        return move_;
    }
    round_div(move_ * step, last_step)
}

/// Errors of the version 7 guess on latitude and longitude.
fn track_errors(time: &[i64], lat: &[i64], lng: &[i64], turn: bool, speed: bool) -> (Vec<i64>, Vec<i64>) {
    let (mut t, mut last_step, mut a0, mut o0) = (0i64, 0i64, 0i64, 0i64);
    let (mut d1, mut d2) = ((0i64, 0i64), (0i64, 0i64));
    let (mut elat, mut elng) = (Vec::with_capacity(lat.len()), Vec::with_capacity(lat.len()));
    for i in 0..lat.len() {
        let d = (lat[i].wrapping_sub(a0), lng[i].wrapping_sub(o0));
        let step = time[i].wrapping_sub(t);
        let mut g = if turn { turn_guess(d1, d2, a0) } else { d1 };
        if speed {
            g = (at_same_speed(g.0, step, last_step), at_same_speed(g.1, step, last_step));
        }
        elat.push(d.0.wrapping_sub(g.0));
        elng.push(d.1.wrapping_sub(g.1));
        (last_step, t, d2, d1, a0, o0) = (step, time[i], d1, d, lat[i], lng[i]);
    }
    (elat, elng)
}

/// What the altitude says about a fix.
#[derive(Clone, Copy, PartialEq)]
enum Signal {
    None,
    /// Size of the change before this fix: 0, 1, 2-3, 4+ m.
    LastSize,
    /// Its direction: down, level, up.
    LastSign,
    /// Its size per second, in half metres: 0, up to 1 m/s, up to 2.5 m/s, more.
    LastRate,
    /// Down 2+ m, down 1 m, level, up 1 m, up 2+ m.
    LastSigned,
    /// The same four, on the change that reaches this fix (the altitude must be coded first).
    NowSize,
    NowSign,
    NowRate,
    NowSigned,
    /// Size of the error of the altitude guess on this fix: 0, 1, 2-3, 4+ m.
    NowError,
}

impl Signal {
    fn name(self) -> &'static str {
        match self {
            Signal::None => "",
            Signal::LastSize => "size of the last altitude change",
            Signal::LastSign => "direction of the last altitude change",
            Signal::LastRate => "last climb rate",
            Signal::LastSigned => "last altitude change, signed (5 classes)",
            Signal::NowSize => "size of the altitude change to this fix",
            Signal::NowSign => "direction of the altitude change to this fix",
            Signal::NowRate => "climb rate to this fix",
            Signal::NowSigned => "altitude change to this fix, signed (5 classes)",
            Signal::NowError => "size of the altitude error on this fix",
        }
    }

    /// The class of each fix, and the number of classes.
    fn classes(self, z: &[i64], time: &[i64]) -> (Vec<u8>, usize) {
        let at = |v: &[i64], i: usize, back: usize| if i >= back { v[i - back] } else { 0 };
        let now = matches!(self, Signal::NowSize | Signal::NowSign | Signal::NowRate | Signal::NowSigned);
        let count = match self {
            Signal::None => 1,
            Signal::LastSign | Signal::NowSign => 3,
            Signal::LastSigned | Signal::NowSigned => 5,
            _ => 4,
        };
        let classes = (0..z.len())
            .map(|i| {
                let back = usize::from(!now);
                let dz = at(z, i, back).wrapping_sub(at(z, i, back + 1));
                let step = at(time, i, back).wrapping_sub(at(time, i, back + 1));
                let size = dz.unsigned_abs();
                (match self {
                    Signal::None => 0,
                    Signal::LastSize | Signal::NowSize => bit_length(size).min(3),
                    Signal::LastSign | Signal::NowSign => (dz.signum() + 1) as usize,
                    Signal::LastRate | Signal::NowRate => {
                        let halves = if (1..=60).contains(&step) { size.saturating_mul(2) / step as u64 } else { size };
                        match halves {
                            0 => 0,
                            1..=2 => 1,
                            3..=5 => 2,
                            _ => 3,
                        }
                    }
                    Signal::LastSigned | Signal::NowSigned => (dz.clamp(-2, 2) + 2) as usize,
                    Signal::NowError => {
                        let e =
                            at(z, i, 0).wrapping_sub(at(z, i, 1)).wrapping_sub(at(z, i, 1).wrapping_sub(at(z, i, 2)));
                        bit_length(e.unsigned_abs()).min(3)
                    }
                }) as u8
            })
            .collect();
        (classes, count)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Track,
    PressureAlt,
    GnssAlt,
    Time,
    Tail,
    Positions,
}

struct Variant {
    group: Group,
    signal: Signal,
    /// Latitude and longitude: keep the class of the time step in the context, as version 7 does.
    step: bool,
}

impl Variant {
    fn name(&self) -> String {
        let base = match self.group {
            Group::Track => {
                if self.step {
                    "lat+lng: v7 context"
                } else {
                    "lat+lng: last two errors only"
                }
            }
            Group::PressureAlt => "pressure alt: v7 context",
            Group::GnssAlt => "gnss alt: v7 context",
            Group::Time => "time",
            Group::Tail => "extension columns",
            Group::Positions => "positions of the other lines",
        };
        if self.signal == Signal::None { base.to_string() } else { format!("{base} x {}", self.signal.name()) }
    }
}

fn variants() -> Vec<Variant> {
    use Signal::*;
    let mut all = Vec::new();
    for step in [true, false] {
        for signal in [None, LastSize, LastSign, LastRate, LastSigned, NowSize, NowSign, NowRate, NowSigned, NowError] {
            all.push(Variant { group: Group::Track, signal, step });
        }
    }
    for group in [Group::PressureAlt, Group::GnssAlt] {
        for signal in [None, LastSize, LastSign, LastRate, LastSigned] {
            all.push(Variant { group, signal, step: false });
        }
    }
    for group in [Group::Time, Group::Tail, Group::Positions] {
        all.push(Variant { group, signal: None, step: false });
    }
    all
}

/// The columns of a flight, guessed as version 7 does.
struct Flight {
    file: usize,
    v7: usize,
    time: Vec<i64>,
    time_errors: Vec<i64>,
    lat_errors: Vec<i64>,
    lng_errors: Vec<i64>,
    steps: Vec<u8>,
    pressure_alt: Vec<i64>,
    gnss_alt: Vec<i64>,
    /// Class of the pressure altitude's error on each fix (the link of version 7).
    links: Vec<u8>,
    tails: Vec<Vec<i64>>,
    positions: Vec<i64>,
}

impl Flight {
    fn new(igc: &[u8]) -> Option<Flight> {
        let mut columns = research::columns(igc).ok()?;
        let positions = errors(&columns.pop()?.1, false);
        let tails = columns.split_off(5).iter().map(|c| errors(&c.1, false)).collect();
        let [time, lat, lng, pressure_alt, gnss_alt] = <[_; 5]>::try_from(columns).ok()?.map(|c| c.1);
        let steps: Vec<u8> = (0..time.len())
            .map(|i| match time[i].wrapping_sub(if i > 0 { time[i - 1] } else { 0 }) {
                ..=1 => 0,
                2..=3 => 1,
                4..=9 => 2,
                _ => 3,
            })
            .collect();
        // The guess of the track is the one that version 7 would keep for this flight.
        let (_, lat_errors, lng_errors) = [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .map(|(turn, speed)| {
                let (a, o) = track_errors(&time, &lat, &lng, turn, speed);
                let size: usize = [&a, &o].iter().map(|e| code(&stream(0, e, &[(&steps, 4)]), None, None, None)).sum();
                (size, a, o)
            })
            .min_by_key(|t| t.0)?;
        let links = errors(&pressure_alt, true).iter().map(|e| bit_length(e.unsigned_abs()).min(3) as u8).collect();
        Some(Flight {
            file: igcz::encode(igc).ok()?.len(),
            v7: igcz::encode_v7(igc).ok()?.len(),
            time_errors: errors(&time, true),
            time,
            lat_errors,
            lng_errors,
            steps,
            pressure_alt,
            gnss_alt,
            links,
            tails,
            positions,
        })
    }

    fn streams(&self, v: &Variant) -> Vec<Stream> {
        match v.group {
            Group::Track => {
                // The altitude that moves: the pressure one, or the GNSS one on loggers without it.
                let z = if self.pressure_alt.iter().any(|&a| a != 0) { &self.pressure_alt } else { &self.gnss_alt };
                let (classes, count) = v.signal.classes(z, &self.time);
                let mut extras: Vec<(&[u8], usize)> = Vec::new();
                if v.step {
                    extras.push((&self.steps, 4));
                }
                if count > 1 {
                    extras.push((&classes, count));
                }
                vec![stream(0, &self.lat_errors, &extras), stream(1, &self.lng_errors, &extras)]
            }
            Group::PressureAlt | Group::GnssAlt => {
                let gnss = v.group == Group::GnssAlt;
                let z = if gnss { &self.gnss_alt } else { &self.pressure_alt };
                let (classes, count) = v.signal.classes(z, &self.time);
                let mut extras: Vec<(&[u8], usize)> = Vec::new();
                if gnss {
                    extras.push((&self.links, 4));
                }
                if count > 1 {
                    extras.push((&classes, count));
                }
                vec![stream(0, &errors(z, true), &extras)]
            }
            Group::Time => vec![stream(0, &self.time_errors, &[])],
            Group::Tail => self.tails.iter().map(|t| stream(0, t, &[])).collect(),
            Group::Positions => vec![stream(0, &self.positions, &[])],
        }
    }
}

/// The table of version 7: one byte per value, for the contexts that version 7 kept, in the
/// order and layout of `igcz::arith::Table`.
fn prefill_file(variants: &[Variant], stats: &[Vec<Stats>]) -> Vec<u8> {
    const KEPT: usize = 24;
    let find = |group: Group, signal: Signal| {
        let v =
            variants.iter().position(|v| v.group == group && v.signal == signal && (v.step || group != Group::Track));
        &stats[v.expect("a kept variant")]
    };
    let track = find(Group::Track, Signal::LastSign);
    let blocks = [
        &find(Group::Time, Signal::None)[0],
        &track[0],
        &track[1],
        &find(Group::PressureAlt, Signal::LastSigned)[0],
        &find(Group::GnssAlt, Signal::LastSigned)[0],
        &find(Group::Tail, Signal::None)[0],
        &find(Group::Positions, Signal::None)[0],
    ];
    let mut out = Vec::new();
    for stats in blocks {
        let n = (stats.zeros.len() - DIGITS) / 68;
        let mut put = |i: usize| {
            let (z, o) = (stats.zeros[i] as f64, stats.ones[i] as f64);
            out.push(if z + o == 0.0 {
                128
            } else {
                (256.0 * (z + 0.4) / (z + o + 0.8)).round().clamp(4.0, 252.0) as u8
            });
        };
        (0..4 * n).for_each(&mut put);
        (0..n).flat_map(|ctx| (0..KEPT).map(move |k| 4 * n + ctx * 64 + k)).for_each(&mut put);
        (68 * n..68 * n + KEPT * 128).for_each(&mut put);
    }
    out
}

fn list(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "igcz") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn sample(mut files: Vec<PathBuf>, count: usize, mut seed: u64) -> Vec<PathBuf> {
    let count = count.min(files.len());
    for i in 0..count {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let r = seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        let j = i + (r % (files.len() - i) as u64) as usize;
        files.swap(i, j);
    }
    files.truncate(count);
    files
}

fn load(path: &PathBuf) -> Option<Flight> {
    Flight::new(&igcz::decode(&std::fs::read(path).ok()?).ok()?)
}

/// Sizes of one measured flight: per variant, per way to start the odds.
struct Measure {
    file: usize,
    v7: usize,
    fixes: usize,
    sizes: Vec<[usize; INITS.len()]>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let folder = args.get(1).expect("usage: prefill_alt <folder of .igcz> [count] [seed] [training count]");
    let count = args.get(2).map_or(500, |s| s.parse().expect("count"));
    let seed = args.get(3).map_or(20_261_218, |s| s.parse().expect("seed"));
    let training = args.get(4).map_or(2000, |s| s.parse().expect("training count"));
    let files = list(Path::new(folder)).expect("readable folder");
    let measured = sample(files.clone(), count, seed);
    let held: HashSet<&PathBuf> = measured.iter().collect();
    let mut train = sample(files, training + count, seed ^ 0x5EED_5EED);
    train.retain(|p| !held.contains(p));
    train.truncate(training);

    let variants = variants();
    // Tables: per variant, per slot (latitude and longitude apart).
    let slots = |v: &Variant| if v.group == Group::Track { 2 } else { 1 };
    let empty = || variants.iter().map(|v| vec![Stats::default(); slots(v)]).collect::<Vec<_>>();
    let stats = train
        .par_iter()
        .filter_map(load)
        .fold(empty, |mut all, f| {
            for (v, stats) in variants.iter().zip(&mut all) {
                for s in f.streams(v) {
                    code(&s, None, None, Some(&mut stats[s.slot]));
                }
            }
            all
        })
        .reduce(empty, |a, b| {
            a.into_iter().zip(b).map(|(x, y)| x.into_iter().zip(y).map(|(s, t)| s.add(t)).collect()).collect()
        });
    let learned: u64 = stats.last().map_or(0, |s| s[0].runs);
    if let Some(path) = args.get(5) {
        let table = prefill_file(&variants, &stats);
        std::fs::write(path, &table).expect("writable table");
        println!("{path}: {} bytes", table.len());
        if let Some(list) = args.get(6) {
            let names: String = train.iter().map(|p| format!("{}\n", p.display())).collect();
            std::fs::write(list, names).expect("writable list");
        }
    }
    let tables: Vec<Vec<[Vec<u16>; 2]>> = stats.iter().map(|v| v.iter().map(Stats::tables).collect()).collect();

    let flights: Vec<Measure> = measured
        .par_iter()
        .filter_map(load)
        .map(|f| {
            let sizes = variants
                .iter()
                .zip(&tables)
                .map(|(v, tables)| {
                    let streams = f.streams(v);
                    let total = |init: usize, fast: Option<u8>| -> usize {
                        streams
                            .iter()
                            .map(|s| {
                                // A table learned on no flight of this shape is left out.
                                let table = [None, Some(0), Some(1), Some(1), None][init]
                                    .map(|t| &tables[s.slot][t][..])
                                    .filter(|t| t.len() == odds(s.contexts));
                                code(s, table, fast, None)
                            })
                            .sum()
                    };
                    [total(0, None), total(1, None), total(2, None), total(3, Some(6)), total(4, Some(0))]
                })
                .collect();
            Measure { file: f.file, v7: f.v7, fixes: f.time.len(), sizes }
        })
        .collect();

    let pct = |a: usize, b: usize, of: usize| 100.0 * (a as f64 - b as f64) / of as f64;
    let file: usize = flights.iter().map(|f| f.file).sum();
    let v7: usize = flights.iter().map(|f| f.v7).sum();
    let short: Vec<&Measure> = flights.iter().filter(|f| f.fixes < SHORT).collect();
    let short_file: usize = short.iter().map(|f| f.file).sum();
    println!(
        "{} flights measured (seed {seed}), version 6 files {file} bytes; {} of them under {SHORT} fixes, {short_file} bytes; tables learned on {learned} other flights",
        flights.len(),
        short.len()
    );
    println!("the same flights as written by encode_v7 today: {v7} bytes ({:+.2}%)", pct(v7, file, file));
    println!("change against the first line of each group; 'file' is that change over the version 6 file\n");
    let mut base = 0;
    for (v, variant) in variants.iter().enumerate() {
        if v == 0 || variants[v - 1].group != variant.group {
            base = v;
        }
        println!("{}", variant.name());
        for (i, init) in INITS.iter().enumerate() {
            let total =
                |fs: &mut dyn Iterator<Item = &Measure>, v: usize, i: usize| fs.map(|f| f.sizes[v][i]).sum::<usize>();
            let (new, old) = (total(&mut flights.iter(), v, i), total(&mut flights.iter(), base, 0));
            let (short_new, short_old) =
                (total(&mut short.iter().copied(), v, i), total(&mut short.iter().copied(), base, 0));
            let wins = flights.iter().filter(|f| f.sizes[v][i] < f.sizes[base][0]).count();
            let losses = flights.iter().filter(|f| f.sizes[v][i] > f.sizes[base][0]).count();
            println!(
                "  {new:>9} {:>+7.2}%  file {:>+6.2}%  short flights: file {:>+6.2}%  smaller {wins:>3}  larger {losses:>3}  {init}",
                pct(new, old, old),
                pct(new, old, file),
                pct(short_new, short_old, short_file),
            );
        }
    }

    // Whole file: per group, the version 7 context or the best one for this way to start the odds.
    println!("\nwhole file, all columns together");
    let groups: Vec<(usize, usize)> = {
        let mut starts: Vec<usize> =
            (0..variants.len()).filter(|&v| v == 0 || variants[v - 1].group != variants[v].group).collect();
        starts.push(variants.len());
        starts.windows(2).map(|w| (w[0], w[1])).collect()
    };
    for (i, init) in INITS.iter().enumerate() {
        for best in [false, true] {
            let total = |v: usize| flights.iter().map(|f| f.sizes[v][i]).sum::<usize>();
            let picks: Vec<usize> = groups
                .iter()
                .map(|&(a, b)| if best { (a..b).min_by_key(|&v| total(v)).unwrap_or(a) } else { a })
                .collect();
            let size = |f: &Measure| picks.iter().map(|&v| f.sizes[v][i]).sum::<usize>();
            let old = |f: &Measure| groups.iter().map(|&(a, _)| f.sizes[a][0]).sum::<usize>();
            let sum =
                |fs: &mut dyn Iterator<Item = &Measure>, of: &dyn Fn(&Measure) -> usize| fs.map(of).sum::<usize>();
            let wins = flights.iter().filter(|f| size(f) < old(f)).count();
            let losses = flights.iter().filter(|f| size(f) > old(f)).count();
            println!(
                "  file {:>+6.2}%  short flights {:>+6.2}%  smaller {wins:>3}  larger {losses:>3}  {init}, {}",
                pct(sum(&mut flights.iter(), &size), sum(&mut flights.iter(), &old), file),
                pct(sum(&mut short.iter().copied(), &size), sum(&mut short.iter().copied(), &old), short_file),
                if best { "best altitude context of each column:" } else { "version 7 contexts" }
            );
            if best {
                for (&v, &(a, _)) in picks.iter().zip(&groups) {
                    if v != a {
                        println!("      {}", variants[v].name());
                    }
                }
            }
        }
    }
}
