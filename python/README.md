# igcz

A compact, byte-exact encoding of IGC flight logs, about 20x smaller than the IGC file. This is a native build of the [Zig library](https://github.com/baptistemarchand/igcz), with no Python dependency.

```sh
pip install igcz
```

```python
from pathlib import Path

import igcz

packed = igcz.encode(Path("flight.igc").read_bytes())
igc = igcz.decode(packed)  # the exact original bytes
```

- `encode(igc)` and `decode(igcz)` take `bytes`, `bytearray` or `memoryview` and return `bytes`. Text is refused: read the file in binary mode.
- `encode_v7(igc)` is `encode` in the research format (version 7): a file about 4% smaller, that `decode` also reads.
- Anything that is not a regular B-line is kept as raw text, so any input round trips. One exception: a flight whose clock jumps back past midnight is refused.
- `FORMAT_VERSION` is the IGCZ format version of this build. Files from another version are refused.
- Failures raise `IgczError` (a `ValueError`) whose `code` is `NotIgcz`, `UnsupportedVersion`, `Corrupt`, `MidnightRollover`, `NumberTooLarge` or `OutOfMemory`.
- The GIL is released while encoding and decoding, so a thread pool uses all processors.
- The format has no checksum: light damage to a file can decode to wrong data without an error. Keep your own hash if that matters.

Wheels exist for Linux (glibc and musl), macOS 11 or later and Windows, on x86_64 and arm64, for Python 3.10 or later.

Files made here decode with the Zig and JavaScript versions, and the other way around. The format is described at the top of [`src/igcz.zig`](https://github.com/baptistemarchand/igcz/blob/main/src/igcz.zig).

## License

0BSD
