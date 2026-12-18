# IGCZ

A compact file format for IGC flight logs (20x smaller than IGC). 

## How it works

- B-records become columns of numbers (time, lat, lng, altitudes, extension fields).
- Each column guesses the next value from the previous ones, and an adaptive arithmetic coder stores the errors (often well under one bit).
- Every other line (headers, events, signature) is deflated with a preset dictionary of common header text.

The layout is described at the top of [`src/igcz.zig`](src/igcz.zig). [`docs/b-record-coding.html`](docs/b-record-coding.html) explains the coding of the fixes with diagrams, for every implementation: the guess, the questions asked for one error, and how the answers become bits.

## Zig library

```zig
const igcz = @import("igcz");

const packed = try igcz.encode(gpa, igc_bytes);
defer gpa.free(packed);
const igc = try igcz.decode(gpa, packed);
defer gpa.free(igc);
```

Add it to your project:

```sh
zig fetch --save git+https://github.com/baptistemarchand/igcz#v0.3.2
```

```zig
// build.zig
const igcz = b.dependency("igcz", .{ .target = target, .optimize = optimize });
exe.root_module.addImport("igcz", igcz.module("igcz"));
```

Requires Zig 0.16. No C dependencies.

## Rust

```rust
let packed = igcz::encode(igc_bytes)?;
let igc = igcz::decode(&packed)?;
```

[`rust/`](rust) is a Rust implementation of the same format (pure Rust, no C dependencies), with the same command line tool:

```sh
cd rust && cargo build --release      # CLI in rust/target/release/igcz
```

```toml
# Cargo.toml: the library alone, without the dependencies of the tool
igcz = { git = "https://github.com/jujumo/igcz", branch = "rust", default-features = false }
```

About 150 MB of IGC per second to encode and 190 MB/s to decode, on one thread.

### Research: version 7

The `v7-research` branch adds an experimental version 7, written by `igcz::encode_v7` (or `igcz encode --v7`) and read by the Rust implementation only. The Zig, Python and JavaScript ones do not know it, and `encode` still writes version 6. Two changes, both in the coded part:

- latitude and longitude are guessed together: the last move, turned by half of the last turn (which follows a glider circling in a thermal) and scaled when the time between fixes changes (same speed, not same move), in whole numbers only. The encoder tries with and without each and keeps the smallest for the flight; the size of the time step also picks the learned odds;
- the GNSS altitude also learns from the size of the pressure altitude's error on the same fix.

On the 184,287 flights of the FFVL corpus, every file round trips and the total is 2.43% smaller (24.82x instead of 24.21x); 86% of the flights get smaller, 11% larger (4.9% at worst). Encoding takes about twice as long (the track is coded five times), decoding about 20% longer.

[`docs/b-record-coding.html`](docs/b-record-coding.html) marks what version 7 changes in the coding of the fixes. `cargo run --release --features research --bin corpus_v7 -- <folder of .igcz>` repeats the corpus test, and `--bin joint` and `--bin timestep` the measurements that led to these changes.

## JavaScript

```sh
npm install @baptistemrchnd/igcz
```

```js
import { encode, decode } from "@baptistemrchnd/igcz";

const packed = await encode(igcBytesOrString);
const igc = await decode(packed);
```

It is the same WebAssembly build as the web converter, packed in one ES module. See [`npm/`](npm/README.md).

## Python

```sh
pip install igcz
```

```python
import igcz

packed = igcz.encode(igc_bytes)
igc = igcz.decode(packed)
```

It is a native build of the Zig library, with wheels for Linux, macOS and Windows. See [`python/`](python/README.md).

## Command line

Install on Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/baptistemarchand/igcz/main/install.sh | sh
```

It installs to `~/.local/bin` (set `IGCZ_INSTALL_DIR` to change it, `IGCZ_VERSION` to pin a version) and checks the SHA-256 of the download. Windows builds are on the [releases page](https://github.com/baptistemarchand/igcz/releases). To build from source:

```sh
zig build -Doptimize=ReleaseFast
./zig-out/bin/igcz encode flight.igc flight.igcz
./zig-out/bin/igcz decode flight.igcz flight.igc
./zig-out/bin/igcz decode flights/ decoded/   # a whole folder, on all processors
./zig-out/bin/igcz check flights/              # round trip every file, print sizes and speed
```

About 100 MB of IGC per second to encode and 200 MB/s to decode, on one thread.

Decoding a folder recreates its tree in the output folder: each `x.igcz` becomes `x.igc`, any other file is copied. Files already there are overwritten. A file that fails is reported and the others go on; the exit code is then 1. The output folder cannot be the input folder or inside it.

## License

[0BSD](LICENSE): do whatever you want, no attribution required.

## Web converter

`web/` is a static page that converts files in the browser with a WebAssembly build of the library. It is deployed to GitHub Pages on every push to `main`.

```sh
zig build wasm                          # writes web/igcz.wasm
python3 -m http.server -d web           # then open http://localhost:8000
```

## Experiments

`experiments/` holds the Python reference implementation and the benchmarks used to design the format.

## References
For a lossy compression, see : https://github.com/jujumo/igz
