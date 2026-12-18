//! Research: converts every .igcz file of a folder to version 7 and back, and compares with version 6.
//!
//!     cargo run --release --features research --bin corpus_v7 -- <folder of .igcz> [list of flights]
//!
//! With a list of flights (the ones the table of version 7 was learned on, as `prefill_alt`
//! writes it), the other flights are also counted apart.
//!
//! Each file is decoded to its IGC text, encoded again as version 6 and as version 7, and the
//! version 7 file must decode to the same bytes. Nothing is written.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rayon::prelude::*;

#[derive(Default)]
struct Totals {
    files: usize,
    unreadable: usize,
    refused: usize,
    wrong: usize,
    igc: u64,
    v6: u64,
    v7: u64,
    smaller: usize,
    same: usize,
    larger: usize,
    worst: Option<(f64, PathBuf)>,
    times: [Duration; 4],
}

impl Totals {
    fn add(mut self, o: Totals) -> Totals {
        self.files += o.files;
        self.unreadable += o.unreadable;
        self.refused += o.refused;
        self.wrong += o.wrong;
        self.igc += o.igc;
        self.v6 += o.v6;
        self.v7 += o.v7;
        self.smaller += o.smaller;
        self.same += o.same;
        self.larger += o.larger;
        for (t, u) in self.times.iter_mut().zip(o.times) {
            *t += u;
        }
        if o.worst.as_ref().is_some_and(|w| self.worst.as_ref().is_none_or(|s| w.0 > s.0)) {
            self.worst = o.worst;
        }
        self
    }
}

fn timed<T>(slot: &mut Duration, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = f();
    *slot += start.elapsed();
    value
}

fn one(path: &Path) -> Totals {
    let mut t = Totals { files: 1, ..Totals::default() };
    let Some(igc) = std::fs::read(path).ok().and_then(|data| igcz::decode(&data).ok()) else {
        t.unreadable = 1;
        eprintln!("UNREADABLE {}", path.display());
        return t;
    };
    let v6 = timed(&mut t.times[0], || igcz::encode(&igc));
    let v7 = timed(&mut t.times[1], || igcz::encode_v7(&igc));
    let (Ok(v6), Ok(v7)) = (v6, v7) else {
        t.refused = 1;
        eprintln!("REFUSED {}", path.display());
        return t;
    };
    let back6 = timed(&mut t.times[2], || igcz::decode(&v6));
    let back7 = timed(&mut t.times[3], || igcz::decode(&v7));
    if back6.as_deref() != Ok(&igc[..]) || back7.as_deref() != Ok(&igc[..]) {
        t.wrong = 1;
        eprintln!("WRONG {}", path.display());
        return t;
    }
    (t.igc, t.v6, t.v7) = (igc.len() as u64, v6.len() as u64, v7.len() as u64);
    match v7.len().cmp(&v6.len()) {
        std::cmp::Ordering::Less => t.smaller = 1,
        std::cmp::Ordering::Equal => t.same = 1,
        std::cmp::Ordering::Greater => {
            t.larger = 1;
            t.worst = Some((v7.len() as f64 / v6.len() as f64, path.to_path_buf()));
        }
    }
    t
}

fn report(t: &Totals) {
    let ok = t.smaller + t.same + t.larger;
    let mb = t.igc as f64 / 1e6;
    let speed = |d: Duration| mb / d.as_secs_f64();
    println!(
        "{} files: {ok} round trips exact, {} unreadable, {} refused, {} wrong",
        t.files, t.unreadable, t.refused, t.wrong
    );
    println!("IGC  {:>14} bytes", t.igc);
    println!("v6   {:>14} bytes  {:.3}x", t.v6, t.igc as f64 / t.v6 as f64);
    println!(
        "v7   {:>14} bytes  {:.3}x  ({:+.2}% vs v6)",
        t.v7,
        t.igc as f64 / t.v7 as f64,
        100.0 * (t.v7 as f64 / t.v6 as f64 - 1.0)
    );
    println!(
        "v7 smaller on {} flights ({:.1}%), same on {}, larger on {}",
        t.smaller,
        100.0 * t.smaller as f64 / ok.max(1) as f64,
        t.same,
        t.larger
    );
    if let Some((ratio, path)) = &t.worst {
        println!("worst flight for v7: {:+.2}%  {}", 100.0 * (ratio - 1.0), path.display());
    }
    println!(
        "MB of IGC per second and per thread: encode v6 {:.0}, v7 {:.0}; decode v6 {:.0}, v7 {:.0}",
        speed(t.times[0]),
        speed(t.times[1]),
        speed(t.times[2]),
        speed(t.times[3])
    );
}

fn main() -> ExitCode {
    let Some(folder) = std::env::args().nth(1) else {
        eprintln!("usage: corpus_v7 <folder of .igcz> [list of flights]");
        return ExitCode::from(2);
    };
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::from(folder)];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("readable folder") {
            let path = entry.expect("readable folder").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "igcz") {
                files.push(path);
            }
        }
    }
    let learned: HashSet<PathBuf> = std::env::args()
        .nth(2)
        .map(|list| std::fs::read_to_string(list).expect("readable list").lines().map(PathBuf::from).collect())
        .unwrap_or_default();
    let start = Instant::now();
    let both = || [Totals::default(), Totals::default()];
    let [apart, known] = files
        .par_iter()
        .map(|p| if learned.contains(p) { [Totals::default(), one(p)] } else { [one(p), Totals::default()] })
        .reduce(both, |[a, b], [c, d]| [a.add(c), b.add(d)]);
    if !learned.is_empty() {
        println!("flights that the table of version 7 was not learned on");
        report(&apart);
        println!("\nall flights");
    }
    let t = apart.add(known);
    report(&t);
    println!("in {:.0} s", start.elapsed().as_secs_f64());
    if t.unreadable + t.refused + t.wrong > 0 { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
