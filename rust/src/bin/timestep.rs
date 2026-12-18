//! Research: does the time between fixes help to guess the next move?
//!
//!     cargo run --release --features research --bin timestep -- <folder of .igcz> [count] [seed]
//!
//! "Scaled" guesses assume the same speed as before, not the same move: the last move times
//! (this time step / last time step). Sizes come from encoding only, with the coder of the format.

use std::path::{Path, PathBuf};

use igcz::arith::{Encoder, PROB_INIT, turn_guess};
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

fn round_div(a: i64, b: i64) -> i64 {
    (2 * a + b).div_euclid(2 * b)
}

/// The two time steps around fix `i`, when both are usable: positive, at most `cap`, and different.
fn steps(time: &[i64], i: usize, cap: i64) -> Option<(i64, i64)> {
    if i < 2 {
        return None;
    }
    let (s0, s1) = (time[i] - time[i - 1], time[i - 1] - time[i - 2]);
    (s0 > 0 && s1 > 0 && s0 <= cap && s1 <= cap && s0 != s1).then_some((s0, s1))
}

/// Errors of "same speed as before" on one column.
fn scaled(v: &[i64], time: &[i64], cap: i64) -> Vec<i64> {
    let at = |i: usize, back: usize| if i >= back { v[i - back] } else { 0 };
    (0..v.len())
        .map(|i| {
            let d1 = at(i, 1) - at(i, 2);
            let guess = steps(time, i, cap).map_or(d1, |(s0, s1)| round_div(d1 * s0, s1));
            v[i] - at(i, 1) - guess
        })
        .collect()
}

/// Errors of the half-turn guess, with the move scaled by the time steps if `cap` is given.
fn turn(lat: &[i64], lng: &[i64], time: &[i64], cap: Option<i64>) -> (Vec<i64>, Vec<i64>) {
    let n = lat.len();
    let (mut elat, mut elng) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n {
        let at = |v: &[i64], back: usize| if i >= back { v[i - back] } else { 0 };
        let d1 = (at(lat, 1) - at(lat, 2), at(lng, 1) - at(lng, 2));
        let d2 = (at(lat, 2) - at(lat, 3), at(lng, 2) - at(lng, 3));
        let mut guess = if i >= 3 { turn_guess(d1, d2, at(lat, 1)) } else { d1 };
        if let Some((s0, s1)) = cap.and_then(|cap| steps(time, i, cap)) {
            guess = (round_div(guess.0 * s0, s1), round_div(guess.1 * s0, s1));
        }
        elat.push(lat[i] - at(lat, 1) - guess.0);
        elng.push(lng[i] - at(lng, 1) - guess.1);
    }
    (elat, elng)
}

/// Half-turn guess in floating point, with both the move and the angle scaled by the time steps.
fn turn_angle(lat: &[i64], lng: &[i64], time: &[i64], cap: i64) -> (Vec<i64>, Vec<i64>) {
    let n = lat.len();
    let (mut elat, mut elng) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n {
        let at = |v: &[i64], back: usize| if i >= back { v[i - back] } else { 0 };
        let (dlat1, dlng1) = (at(lat, 1) - at(lat, 2), at(lng, 1) - at(lng, 2));
        let (dlat2, dlng2) = (at(lat, 2) - at(lat, 3), at(lng, 2) - at(lng, 3));
        let ratio = steps(time, i, cap).map_or(1.0, |(s0, s1)| s0 as f64 / s1 as f64);
        let (mut glat, mut glng) = ((dlat1 as f64 * ratio).round() as i64, (dlng1 as f64 * ratio).round() as i64);
        if i >= 3 && (dlat1, dlng1) != (0, 0) && (dlat2, dlng2) != (0, 0) && dlat1.abs() < 5000 && dlng1.abs() < 5000 {
            let c = (lat[i - 1] as f64 / 60_000.0).to_radians().cos().max(0.01);
            let (x1, y1, x2, y2) = (dlng1 as f64 * c, dlat1 as f64, dlng2 as f64 * c, dlat2 as f64);
            let angle = (x2 * y1 - y2 * x1).atan2(x2 * x1 + y2 * y1) * 0.5 * ratio;
            let (sin, cos) = angle.sin_cos();
            glng = ((x1 * cos - y1 * sin) * ratio / c).round() as i64;
            glat = ((x1 * sin + y1 * cos) * ratio).round() as i64;
        }
        elat.push(lat[i] - at(lat, 1) - glat);
        elng.push(lng[i] - at(lng, 1) - glng);
    }
    (elat, elng)
}

/// Time step before each fix, in four classes: 1 s or less, 2-3 s, 4-9 s, 10 s and more.
fn step_classes(time: &[i64]) -> Vec<u8> {
    (0..time.len())
        .map(|i| match if i > 0 { time[i] - time[i - 1] } else { 1 } {
            ..=1 => 0,
            2..=3 => 1,
            4..=9 => 2,
            _ => 3,
        })
        .collect()
}

struct Flight {
    file: usize,
    fixes: usize,
    changed: usize,
    sizes: Vec<(&'static str, usize)>,
}

fn measure(igc: &[u8]) -> Option<Flight> {
    let columns = research::columns(igc).ok()?;
    let [time, lat, lng, palt, galt] = [0, 1, 2, 3, 4].map(|i| &columns[i].1[..]);
    let n = time.len();
    let changed = (0..n).filter(|&i| steps(time, i, i64::MAX).is_some()).count();
    let classes = step_classes(time);
    let c = Some(&classes[..]);
    let pair = |(a, o): (Vec<i64>, Vec<i64>), extra: Option<&[u8]>| size(&[(&a, extra), (&o, extra)]);
    let both = |f: &dyn Fn(&[i64]) -> Vec<i64>, a: &[i64], b: &[i64], extra| pair((f(a), f(b)), extra);
    let plain = |v: &[i64]| scaled(v, time, 0);
    let sizes = vec![
        ("lat+lng: format v6 guess (same move as last time)", both(&plain, lat, lng, None)),
        ("lat+lng: same speed, steps up to 10 s", both(&|v| scaled(v, time, 10), lat, lng, None)),
        ("lat+lng: same speed, steps up to 60 s", both(&|v| scaled(v, time, 60), lat, lng, None)),
        ("lat+lng: same speed, any step", both(&|v| scaled(v, time, i64::MAX), lat, lng, None)),
        ("lat+lng: v6 guess, context also by the size of the time step", both(&plain, lat, lng, c)),
        ("lat+lng: same speed up to 60 s + context by time step", both(&|v| scaled(v, time, 60), lat, lng, c)),
        ("lat+lng: half-turn guess (v7)", pair(turn(lat, lng, time, None), None)),
        ("lat+lng: half-turn, move scaled, steps up to 10 s", pair(turn(lat, lng, time, Some(10)), None)),
        ("lat+lng: half-turn, move scaled, steps up to 60 s", pair(turn(lat, lng, time, Some(60)), None)),
        ("lat+lng: half-turn, move and angle scaled, up to 60 s (float)", pair(turn_angle(lat, lng, time, 60), None)),
        ("lat+lng: half-turn + context by time step", pair(turn(lat, lng, time, None), c)),
        ("lat+lng: half-turn, move scaled up to 60 s + context by time step", pair(turn(lat, lng, time, Some(60)), c)),
        ("alts: format v6 guess (same change as last time)", both(&plain, palt, galt, None)),
        ("alts: same climb rate, steps up to 10 s", both(&|v| scaled(v, time, 10), palt, galt, None)),
        ("alts: same climb rate, steps up to 60 s", both(&|v| scaled(v, time, 60), palt, galt, None)),
        ("alts: same climb rate, any step", both(&|v| scaled(v, time, i64::MAX), palt, galt, None)),
        ("alts: v6 guess, context also by the size of the time step", both(&plain, palt, galt, c)),
        ("alts: same climb rate up to 60 s + context by time step", both(&|v| scaled(v, time, 60), palt, galt, c)),
    ];
    Some(Flight { file: igcz::encode(igc).ok()?.len(), fixes: n, changed, sizes })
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
    let folder = args.get(1).expect("usage: timestep <folder of .igcz> [count] [seed]");
    let count = args.get(2).map_or(500, |s| s.parse().expect("count"));
    let seed = args.get(3).map_or(20_261_218, |s| s.parse().expect("seed"));
    let files = sample(Path::new(folder), count, seed).expect("readable folder");
    let flights: Vec<Flight> =
        files.par_iter().filter_map(|path| measure(&igcz::decode(&std::fs::read(path).ok()?).ok()?)).collect();
    let file: usize = flights.iter().map(|f| f.file).sum();
    let fixes: usize = flights.iter().map(|f| f.fixes).sum();
    let changed: usize = flights.iter().map(|f| f.changed).sum();
    let share = |limit: f64| flights.iter().filter(|f| f.changed as f64 > limit * f.fixes as f64).count();
    println!("{} flights (seed {seed}), {fixes} fixes, IGCZ {file} bytes", flights.len());
    println!(
        "fixes whose time step differs from the one before: {changed} ({:.2}%); flights with any: {}, over 1% of fixes: {}, over 10%: {}",
        100.0 * changed as f64 / fixes as f64,
        share(0.0),
        share(0.01),
        share(0.1)
    );
    let mut base = 0;
    for (v, (name, _)) in flights[0].sizes.iter().enumerate() {
        let total = |v: usize| flights.iter().map(|f| f.sizes[v].1).sum::<usize>();
        if name.contains("format v6") {
            base = v;
        }
        let (wins, losses) = (
            flights.iter().filter(|f| f.sizes[v].1 < f.sizes[base].1).count(),
            flights.iter().filter(|f| f.sizes[v].1 > f.sizes[base].1).count(),
        );
        println!(
            "{:>9} {:>+7.2}%  file {:>+6.2}%  smaller {wins:>3}  larger {losses:>3}  {name}",
            total(v),
            100.0 * (total(v) as f64 / total(base) as f64 - 1.0),
            100.0 * (total(v) as f64 - total(base) as f64) / file as f64
        );
    }
}
