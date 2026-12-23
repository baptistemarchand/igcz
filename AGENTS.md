# AGENTS.md

IGCZ: a compact, byte-exact encoding of IGC flight logs (paragliding GPS tracks).

## Layout

- `docs/`: `b-record-coding.html`, the coding of the fixes in version 6 explained with diagrams, and `v7-changes.html`, what the research version 7 changes (self-contained pages, no build). Shared by all implementations: update them when the coding changes.
- `experiments/`: Python reference implementation and analysis tools. `igcz.py` defines the format.
- `src/`: Zig library (`igcz.zig`) and CLI (`main.zig`). Must read and write the same files as the Python one.
- `rust/`: Rust library (`src/lib.rs`, one file per Zig module) and CLI (`src/main.rs`), a port of `src/`. Must read and write the same files as the other two. Deflate is `miniz_oxide`; `decode` has a memory limit (1 GB by default) in place of the Zig allocator cap. Experiments live behind the `research` feature (`src/research.rs`, `src/bin/`).
- `web/`: static converter page for GitHub Pages, runs `src/wasm.zig` (built by `zig build wasm`, not committed).
- `npm/`: the `@baptistemrchnd/igcz` npm package, a JS wrapper around the same wasm (`npm run build` there embeds it, `npm test` cross-checks with the Zig CLI). Its `version` must equal the release tag.
- `python/`: the `igcz` PyPI package, a `ctypes` wrapper around `src/capi.zig`. `hatch_build.py` builds one wheel per platform (`IGCZ_TARGET`). Its `version` must equal the release tag. Wheels only, no sdist.
- `experiments/primer.txt`: deflate preset dictionary, shared by both (embedded in Zig via `build.zig`).

## Commands

```sh
zig build test                                   # Zig tests (Zig 0.16, std.Io API)
zig build -Doptimize=ReleaseFast                 # CLI in zig-out/bin/igcz
./zig-out/bin/igcz check <files or folders>      # round trip + sizes + speed, reads .gz
zig build wasm                                   # web/igcz.wasm for the browser converter
zig build python && PYTHONPATH=python/src python3 python/tests/test_igcz.py   # PyPI package, cross-checked with experiments/
cd rust && cargo test && cargo clippy --all-targets   # Rust tests (ports of the Zig ones)
cd rust && cargo build --release                 # CLI in rust/target/release/igcz, same commands as the Zig one
cd experiments && python3 -m unittest            # Python tests (no -I: it breaks local imports)
cd experiments && python3 bench.py --corpus --sample 1000   # results/corpus/summary.md
```

## Corpus

- `../open_igc_database/igc_gz/`: about 186k gzipped flights (override with `IGC_CORPUS`).
- `corpus.py` splits by filename hash: 1% `train` (only for building the primer), 99% `test` (benchmarks).
- Full corpus run: 53 min in Python on 11 processes (measured), about 11 min single-threaded in Zig (estimated from 100 MB/s).

## Format rules

- On the `v7-research` branch every implementation also reads version 7 and writes it on request (`encodeV7`, `encode_v7`, `encode --v7`); `encode` stays on version 6. Its starting odds are `experiments/prefill_v7.bin`: part of the format, embedded by Zig (`build.zig`), Rust and Python. `cd rust && cargo run --release --features research --bin prefill_alt` writes it, then `--bin corpus_v7` must be run again.
- Version 7 must give the same coded bytes in the three implementations: the test "same bytes in every implementation" exists in each, on the same flight. A Zig, Rust or Python round trip alone does not show a difference between them.
- Decoding must give back the exact input bytes, whatever the input. Anything not a regular B-line is kept as raw text.
- Any change to the format or to `primer.txt` needs a new `VERSION` in `igcz.py` and `version` in `src/igcz.zig`.
- A change goes into the three implementations (Python, Zig, Rust), then gets a cross-check: Python files decode in Zig and Zig files decode in Python, on a corpus sample.
- Encoded files are not byte-identical between implementations: the deflate of Zig and of Rust (`miniz_oxide`) differ from zlib (Zig about 0.1% bigger, Rust under 0.01%). Compare by decoding, not by bytes.
- The clock may jump back, by a few seconds or past midnight UTC: no flight is refused for its times. Negative altitudes are supported.
- The Zig encoder mirrors Python's lenient `int()` (`pyInt`) so both pick the same extension layout.

## Workflow

- Measure every compression idea on a corpus sample before keeping it, and revert ideas that don't pay.
- Commits: English `type(scope): description`, no tool signature or Co-Authored-By line. Never push.
