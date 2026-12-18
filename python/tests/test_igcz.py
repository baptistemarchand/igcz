import gzip
import importlib.util
import os
import pickle
import sys
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import igcz

ROOT = Path(__file__).resolve().parents[2]
CORPUS = Path(os.environ.get("IGC_CORPUS", ROOT.parent / "open_igc_database/igc_gz"))


def load_reference():
    """The Python reference implementation, under another name since it is also called igcz."""
    experiments = ROOT / "experiments"
    sys.path.append(str(experiments))  # for its own imports
    spec = importlib.util.spec_from_file_location("igcz_reference", experiments / "igcz.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def synthetic():
    lines = ["AXXX001", "HFDTE010120", "HFPLTPILOTINCHARGE:Test Pilot"]
    for i in range(200):
        time = 120000 + i // 60 * 100 + i % 60
        lines.append(f"B{time}47{30000 + i * 3:05d}N008{30000 + i * 3:05d}EA{1000 + i:05d}{1000 + i:05d}")
    lines.append("LXXXtrailing note")
    return ("\r\n".join(lines) + "\r\n").encode()


def corpus_flights(count):
    return [gzip.decompress(p.read_bytes()) for p in sorted(CORPUS.glob("*.igc.gz"))[:count]]


class IgczTest(unittest.TestCase):
    def test_round_trip_is_byte_exact(self):
        igc = synthetic()
        packed = igcz.encode(igc)
        self.assertLess(len(packed), len(igc) / 2)
        self.assertEqual(igcz.decode(packed), igc)

    def test_the_research_version_7_round_trips_and_is_smaller(self):
        igc = synthetic()
        packed = igcz.encode_v7(igc)
        self.assertEqual(packed[4], 7)
        self.assertLess(len(packed), len(igcz.encode(igc)))
        self.assertEqual(igcz.decode(packed), igc)

    def test_any_bytes_survive(self):
        for igc in (b"", b"not an igc file", b"B\n\n\r\nB1", b"nul \0 inside", bytes(range(256))):
            self.assertEqual(igcz.decode(igcz.encode(igc)), igc)

    def test_accepts_bytes_like_only(self):
        igc = synthetic()
        self.assertEqual(igcz.decode(bytearray(igcz.encode(memoryview(igc)))), igc)
        for wrong in ("text", 42, None):
            with self.assertRaises(TypeError):
                igcz.encode(wrong)

    def test_errors_carry_the_zig_error_name(self):
        packed = igcz.encode(synthetic())
        rollover = b"B2359594730000N00830000EA0100001000\nB0000014730000N00830000EA0100001000\n"
        for code, fn, data in (
            ("NotIgcz", igcz.decode, b"hello"),
            ("UnsupportedVersion", igcz.decode, b"IGCZ\xff" + packed[5:]),
            ("Corrupt", igcz.decode, packed[:40]),
            ("MidnightRollover", igcz.encode, rollover),
        ):
            with self.subTest(code), self.assertRaises(igcz.IgczError) as caught:
                fn(data)
            self.assertEqual(caught.exception.code, code)
        self.assertEqual(pickle.loads(pickle.dumps(igcz.IgczError("Corrupt"))).code, "Corrupt")

    def test_threads(self):
        flights = [synthetic() + b"%d" % i for i in range(200)]
        with ThreadPoolExecutor(8) as pool:
            self.assertEqual(list(pool.map(lambda f: igcz.decode(igcz.encode(f)), flights)), flights)

    def test_cross_decodes_with_the_reference(self):
        reference = load_reference()
        self.assertEqual(igcz.FORMAT_VERSION, reference.VERSION)
        for igc in [synthetic(), b"", *corpus_flights(10)]:
            self.assertEqual(reference.decode(igcz.encode(igc)), igc)
            self.assertEqual(igcz.decode(reference.encode(igc)), igc)
            # The same two ways with the research version 7.
            self.assertEqual(reference.decode(igcz.encode_v7(igc)), igc)
            self.assertEqual(igcz.decode(reference.encode_v7(igc)), igc)


if __name__ == "__main__":
    unittest.main()
