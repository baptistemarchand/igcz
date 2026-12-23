//! Research: do latitude, longitude and the altitudes compress better when handled together?
//!
//!     cargo run --release --features research --bin joint -- <folder of .igcz> [count] [seed]
//!
//! Every variant uses the coder of the format (same questions, same learning); only the guess or the
//! choice of context changes. Sizes come from encoding only: the streams are not read back here.

use std::path::{Path, PathBuf};

use igcz::arith::{Encoder, PROB_INIT};
use igcz::research;
use rayon::prelude::*;

const OWN: usize = 8;

struct Model {
    exact: Vec<u16>,
    negative: Vec<u16>,
    more: Vec<[u16; 64]>,
    digits: Vec<[u16; 128]>,
}

fn bit_length(x: u64) -> usize {
    (64 - x.leading_zeros()) as usize
}

/// Sizes 0, 1, 2-3, 4+.
fn bucket(x: i64) -> u8 {
    bit_length(x.unsigned_abs()).min(3) as u8
}

/// The coder of the format, with `extra[i]` (below `extras`) added to the context of error `i`.
fn code(enc: &mut Encoder, errors: &[i64], extra: Option<&[u8]>, extras: usize) {
    let contexts = OWN * extras;
    let mut m = Model {
        exact: vec![PROB_INIT; contexts],
        negative: vec![PROB_INIT; contexts * 3],
        more: vec![[PROB_INIT; 64]; contexts],
        digits: vec![[PROB_INIT; 128]; 64],
    };
    let (mut e1, mut e2) = (0i64, 0i64);
    for (i, &e) in errors.iter().enumerate() {
        let own = bit_length(e1.unsigned_abs().saturating_add(e2.unsigned_abs())).min(OWN - 1);
        let ctx = own * extras + extra.map_or(0, |x| x[i] as usize);
        enc.bit(&mut m.exact[ctx], e != 0);
        if e != 0 {
            enc.bit(&mut m.negative[ctx * 3 + (e1.signum() + 1) as usize], e < 0);
            let size = e.unsigned_abs();
            let n = bit_length(size);
            for p in &mut m.more[ctx][..n - 1] {
                enc.bit(p, true);
            }
            enc.bit(&mut m.more[ctx][n - 1], false);
            let learned = (n - 1).min(6);
            let tree = &mut m.digits[n];
            let (mut node, mut k) = (1, n - 1);
            for _ in 0..learned {
                k -= 1;
                let b = ((size >> k) & 1) as usize;
                enc.bit(&mut tree[node], b != 0);
                node = node * 2 + b;
            }
            let rest = (n - 1 - learned) as u32;
            if rest > 0 {
                enc.direct(size & ((1u64 << rest) - 1), rest);
            }
        }
        e2 = e1;
        e1 = e;
    }
}

fn size(parts: &[(&[i64], Option<&[u8]>)]) -> usize {
    let mut enc = Encoder::new();
    for (errors, extra) in parts {
        code(&mut enc, errors, *extra, if extra.is_some() { 4 } else { 1 });
    }
    enc.finish().len()
}

/// Errors of "same change as last time".
fn slope(v: &[i64]) -> Vec<i64> {
    let at = |i: usize, back: usize| if i >= back { v[i - back] } else { 0 };
    (0..v.len()).map(|i| v[i] - 2 * at(i, 1) + at(i, 2)).collect()
}

/// Errors of "same acceleration as last time".
fn third(v: &[i64]) -> Vec<i64> {
    let s = slope(v);
    (0..s.len()).map(|i| s[i] - if i >= 3 { s[i - 1] } else { 0 }).collect()
}

/// Errors of "same speed, same turn as last time": the last move, rotated by the angle between
/// the last two moves (times `share`). Uses floating point: a first look only.
fn turn(lat: &[i64], lng: &[i64], share: f64) -> (Vec<i64>, Vec<i64>) {
    let n = lat.len();
    let (mut elat, mut elng) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n {
        let at = |v: &[i64], back: usize| if i >= back { v[i - back] } else { 0 };
        let (dlat1, dlng1) = (at(lat, 1) - at(lat, 2), at(lng, 1) - at(lng, 2));
        let (dlat2, dlng2) = (at(lat, 2) - at(lat, 3), at(lng, 2) - at(lng, 3));
        let (mut glat, mut glng) = (dlat1, dlng1);
        if i >= 3 && (dlat1, dlng1) != (0, 0) && (dlat2, dlng2) != (0, 0) && dlat1.abs() < 5000 && dlng1.abs() < 5000 {
            let c = (lat[i - 1] as f64 / 60_000.0).to_radians().cos().max(0.01);
            let (x1, y1, x2, y2) = (dlng1 as f64 * c, dlat1 as f64, dlng2 as f64 * c, dlat2 as f64);
            let angle = (x2 * y1 - y2 * x1).atan2(x2 * x1 + y2 * y1) * share;
            let (sin, cos) = angle.sin_cos();
            glng = ((x1 * cos - y1 * sin) / c).round() as i64;
            glat = (x1 * sin + y1 * cos).round() as i64;
        }
        elat.push(lat[i] - at(lat, 1) - glat);
        elng.push(lng[i] - at(lng, 1) - glng);
    }
    (elat, elng)
}

/// Errors of the whole-number half-turn guess of the library.
fn turn_int(lat: &[i64], lng: &[i64], time: Option<&[i64]>) -> (Vec<i64>, Vec<i64>) {
    let n = lat.len();
    let (mut elat, mut elng) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n {
        let at = |v: &[i64], back: usize| if i >= back { v[i - back] } else { 0 };
        let d1 = (at(lat, 1) - at(lat, 2), at(lng, 1) - at(lng, 2));
        let d2 = (at(lat, 2) - at(lat, 3), at(lng, 2) - at(lng, 3));
        let steady = time
            .is_none_or(|t| at(t, 0) - at(t, 1) == at(t, 1) - at(t, 2) && at(t, 1) - at(t, 2) == at(t, 2) - at(t, 3));
        let guess = if i >= 3 && steady { igcz::arith::turn_guess(d1, d2, at(lat, 1)) } else { d1 };
        elat.push(lat[i] - at(lat, 1) - guess.0);
        elng.push(lng[i] - at(lng, 1) - guess.1);
    }
    (elat, elng)
}

const VARIANTS: [&str; 19] = [
    "lat+lng: format v6 (two independent columns)",
    "lat+lng: lng context also uses the size of this fix's lat error",
    "lat+lng: same, and lat context also uses the size of the last lng error",
    "lat+lng: both contexts also use the size of this fix's pressure alt error",
    "lat+lng: guess 'same acceleration' on each axis",
    "lat+lng: guess 'same speed, same turn' (2-vector rotated by the last turn)",
    "lat+lng: guess 'same speed, half the last turn'",
    "lat+lng: 'same turn' guess + lng context uses this fix's lat error",
    "lat+lng: guess 'same speed, 0.25 of the last turn'",
    "lat+lng: guess 'same speed, 0.35 of the last turn'",
    "lat+lng: guess 'same speed, 0.65 of the last turn'",
    "lat+lng: 'half turn' guess + lng context uses this fix's lat error",
    "lat+lng: half turn, whole numbers only",
    "lat+lng: half turn, whole numbers, only when the last three time steps are equal",
    "alts: format v6 (two independent columns)",
    "alts: gnss alt error minus this fix's pressure alt error",
    "alts: gnss alt context also uses the size of this fix's pressure alt error",
    "alts: pressure alt context also uses the size of this fix's lat+lng errors",
    "alts: both of the last two",
];

fn measure(igc: &[u8]) -> Option<[usize; VARIANTS.len()]> {
    let columns = research::columns(igc).ok()?;
    let [lat, lng, palt, galt] = [1, 2, 3, 4].map(|i| &columns[i].1);
    let (elat, elng, epalt, egalt) = (slope(lat), slope(lng), slope(palt), slope(galt));
    let n = elat.len();
    let b = |v: &[i64]| v.iter().map(|&e| bucket(e)).collect::<Vec<u8>>();
    let previous = |v: &[u8]| (0..n).map(|i| if i > 0 { v[i - 1] } else { 0 }).collect::<Vec<u8>>();
    let (blat, blng, bpalt) = (b(&elat), b(&elng), b(&epalt));
    let bprev_lng = previous(&blng);
    let bhoriz: Vec<u8> = (0..n).map(|i| bucket(elat[i].abs().saturating_add(elng[i].abs()))).collect();
    let (tlat, tlng) = turn(lat, lng, 1.0);
    let (hlat, hlng) = turn(lat, lng, 0.5);
    let btlat = b(&tlat);
    let diff: Vec<i64> = (0..n).map(|i| egalt[i] - epalt[i]).collect();
    Some([
        size(&[(&elat, None), (&elng, None)]),
        size(&[(&elat, None), (&elng, Some(&blat))]),
        size(&[(&elat, Some(&bprev_lng)), (&elng, Some(&blat))]),
        size(&[(&elat, Some(&bpalt)), (&elng, Some(&bpalt))]),
        size(&[(&third(lat), None), (&third(lng), None)]),
        size(&[(&tlat, None), (&tlng, None)]),
        size(&[(&hlat, None), (&hlng, None)]),
        size(&[(&tlat, None), (&tlng, Some(&btlat))]),
        {
            let (a, o) = turn(lat, lng, 0.25);
            size(&[(&a, None), (&o, None)])
        },
        {
            let (a, o) = turn(lat, lng, 0.35);
            size(&[(&a, None), (&o, None)])
        },
        {
            let (a, o) = turn(lat, lng, 0.65);
            size(&[(&a, None), (&o, None)])
        },
        size(&[(&hlat, None), (&hlng, Some(&b(&hlat)))]),
        {
            let (a, o) = turn_int(lat, lng, None);
            size(&[(&a, None), (&o, None)])
        },
        {
            let (a, o) = turn_int(lat, lng, Some(&columns[0].1));
            size(&[(&a, None), (&o, None)])
        },
        size(&[(&epalt, None), (&egalt, None)]),
        size(&[(&epalt, None), (&diff, None)]),
        size(&[(&epalt, None), (&egalt, Some(&bpalt))]),
        size(&[(&epalt, Some(&bhoriz)), (&egalt, None)]),
        size(&[(&epalt, Some(&bhoriz)), (&egalt, Some(&bpalt))]),
    ])
}

fn sample(folder: &Path, count: usize, mut seed: u64) -> std::io::Result<Vec<PathBuf>> {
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
    Ok(files)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let folder = args.get(1).expect("usage: joint <folder of .igcz> [count] [seed]");
    let count = args.get(2).map_or(500, |s| s.parse().expect("count"));
    let seed = args.get(3).map_or(20_261_218, |s| s.parse().expect("seed"));
    let files = sample(Path::new(folder), count, seed).expect("readable folder");
    let flights: Vec<(usize, [usize; VARIANTS.len()])> = files
        .par_iter()
        .filter_map(|path| {
            let igc = igcz::decode(&std::fs::read(path).ok()?).ok()?;
            Some((igcz::encode(&igc).ok()?.len(), measure(&igc)?))
        })
        .collect();
    let file: usize = flights.iter().map(|f| f.0).sum();
    println!("{} flights (seed {seed}), IGCZ {file} bytes", flights.len());
    let mut base = 0;
    for (v, name) in VARIANTS.iter().enumerate() {
        let bytes: usize = flights.iter().map(|f| f.1[v]).sum();
        if name.contains("format v6") {
            base = v;
        }
        let reference: usize = flights.iter().map(|f| f.1[base]).sum();
        let wins = flights.iter().filter(|f| f.1[v] < f.1[base]).count();
        println!(
            "{bytes:>9} {:>+7.2}%  file {:>+6.2}%  wins {wins:>3}  {name}",
            100.0 * (bytes as f64 / reference as f64 - 1.0),
            100.0 * (bytes as f64 - reference as f64) / file as f64
        );
    }
}
