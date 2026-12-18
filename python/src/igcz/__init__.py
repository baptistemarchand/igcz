"""Compact, byte-exact encoding of IGC flight logs."""

import ctypes
import sys
from pathlib import Path

__all__ = ["FORMAT_VERSION", "IgczError", "decode", "encode", "encode_v7"]

_MESSAGES = {
    "NotIgcz": "not an IGCZ file",
    "UnsupportedVersion": "IGCZ file from another format version",
    "Corrupt": "truncated or damaged IGCZ file",
    "MidnightRollover": "clock jumps back past midnight: not supported",
    "NumberTooLarge": "a value is too large to encode",
    "OutOfMemory": "out of memory",
}


class IgczError(ValueError):
    """Encoding or decoding failed. `code` is the Zig error name, for example "Corrupt"."""

    code: str

    def __init__(self, code: str):
        super().__init__(_MESSAGES.get(code, code))
        self.code = code

    def __reduce__(self):
        # The default rebuilds from the message, which would lose the code across processes.
        return type(self), (self.code,)


def _load():
    name = {"win32": "igcz.dll", "darwin": "libigcz.dylib"}.get(sys.platform, "libigcz.so")
    lib = ctypes.CDLL(str(Path(__file__).parent / name))
    for fn in (lib.igcz_encode, lib.igcz_encode_v7, lib.igcz_decode):
        fn.argtypes = [
            ctypes.c_char_p,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_size_t),
        ]
        fn.restype = ctypes.c_char_p
    lib.igcz_free.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
    lib.igcz_free.restype = None
    lib.igcz_version.argtypes = []
    lib.igcz_version.restype = ctypes.c_uint32
    return lib


_lib = _load()

#: The IGCZ format version this build reads and writes.
FORMAT_VERSION: int = _lib.igcz_version()


def _run(fn, data):
    if not isinstance(data, bytes):
        data = bytes(memoryview(data))  # refuses str and int, which bytes() alone would not
    result, size = ctypes.c_void_p(), ctypes.c_size_t()
    error = fn(data, len(data), ctypes.byref(result), ctypes.byref(size))
    if error is not None:
        raise IgczError(error.decode("ascii"))
    try:
        return ctypes.string_at(result, size.value)
    finally:
        _lib.igcz_free(result, size)


def encode(igc: "bytes | bytearray | memoryview") -> bytes:
    """Encode the bytes of an IGC file to IGCZ. Decoding gives back the exact same bytes."""
    return _run(_lib.igcz_encode, igc)


def encode_v7(igc: "bytes | bytearray | memoryview") -> bytes:
    """Research format (version 7): like `encode`, with a smaller file that `decode` also reads."""
    return _run(_lib.igcz_encode_v7, igc)


def decode(igcz: "bytes | bytearray | memoryview") -> bytes:
    """Decode an IGCZ file back to the exact IGC bytes it was made from."""
    return _run(_lib.igcz_decode, igcz)
