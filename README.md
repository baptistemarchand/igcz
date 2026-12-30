# IGCZ

A compact file format for IGC flight logs (20x smaller than IGC). 

## How it works

- B-records become columns of numbers (time, lat, lng, altitudes, extension fields).
- Each column guesses the next value from the previous ones, and an adaptive arithmetic coder stores the errors (often well under one bit).
- Every other line (headers, events, signature) is deflated with a preset dictionary of common header text.

The layout is described at the top of [`src/igcz.zig`](src/igcz.zig).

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

[`rust/`](rust) is a Rust implementation of the same format: pure Rust, no C dependencies. It reads and writes the same files as the Zig one.

Add the library to your project (without the dependencies of the command line tool):

```toml
# Cargo.toml
igcz = { git = "https://github.com/jujumo/igcz", branch = "rust", default-features = false }
```

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let igc = std::fs::read("flight.igc")?;

    let packed = igcz::encode(&igc)?;     // Vec<u8>, or an igcz::EncodeError
    let back = igcz::decode(&packed)?;    // Vec<u8>, or an igcz::DecodeError
    assert_eq!(back, igc);
    Ok(())
}
```

`decode` refuses a file that needs more than 1 GB of memory. Use `igcz::decode_with_limit(&packed, bytes)` to set another limit, for example on files you do not trust:

```rust
match igcz::decode_with_limit(&packed, 64 << 20) {
    Ok(igc) => { /* the exact bytes of the .igc file */ }
    Err(igcz::DecodeError::OutOfMemory) => { /* needs more than 64 MB */ }
    Err(err) => { /* NotIgcz, UnsupportedVersion or Corrupt */ }
}
```

The command line tool has the same commands, messages and exit codes as the [Zig one](#command-line). Install it in `~/.cargo/bin`:

```sh
cargo install --git https://github.com/jujumo/igcz --branch rust igcz
```

Or build it from source:

```sh
cd rust && cargo build --release      # writes rust/target/release/igcz
./target/release/igcz encode flight.igc flight.igcz
./target/release/igcz decode flight.igcz flight.igc
./target/release/igcz decode - - < flight.igcz | grep ^HF   # - is the standard input or output
./target/release/igcz decode flights/ decoded/   # a whole folder, on all processors
./target/release/igcz check flights/              # round trip every file, print sizes and speed
```

Requires Rust 1.88 or later. About 150 MB of IGC per second to encode and 190 MB/s to decode, on one thread.

Files from the Rust and the Zig tools are not the same bytes (their deflate implementations differ, by less than 0.1% in size), but each one decodes the files of the other.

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
./zig-out/bin/igcz decode - - < flight.igcz | grep ^HF   # - is the standard input or output
./zig-out/bin/igcz decode flights/ decoded/   # a whole folder, on all processors
./zig-out/bin/igcz check flights/              # round trip every file, print sizes and speed
```

About 100 MB of IGC per second to encode and 200 MB/s to decode, on one thread.

The [Rust tool](#rust) has the same commands.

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
