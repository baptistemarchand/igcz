"""Unit tests. Run with: python3 -m unittest -v"""

import math
import unittest

import arith
from bits import BitReader, BitWriter, read_column, write_column
from codec import decode_number, encode_number
from igcz import VERSION_7, UnsupportedFlight, decode, encode, encode_v7

HEADER = "AXSR\nHFDTE130621\nI023638TAS3940SIU"


def flight(*lines, eol="\n", final_eol=True):
    text = eol.join(lines)
    return (text + eol if final_eol else text).encode("latin-1")


class CodecTest(unittest.TestCase):
    def test_round_trip(self):
        for n in [0, 1, -1, 63, -64, 64, -65, 127, 128, 10**9, -(10**9)]:
            data = encode_number(n)
            self.assertEqual(decode_number(data, 0), (n, len(data)), n)

    def test_small_numbers_take_one_byte(self):
        for n in range(-64, 64):
            self.assertEqual(len(encode_number(n)), 1, n)


class BitsTest(unittest.TestCase):
    def test_columns_round_trip(self):
        cases = [
            [],
            [0],
            [5] * 40,  # whole blocks of exact guesses
            [2_749_164, 2_749_168, 2_749_171, -5_000_000, 0, 3],  # huge jumps use the escape
            [(i * 7919) % 1000 - 500 for i in range(1000)],
        ]
        for values in cases:
            for slope in (True, False):
                bw = BitWriter()
                write_column(bw, values, slope)
                bw.write(1, 1)  # a marker right after, to check the reader stops at the right bit
                br = BitReader(bw.finish(), 0)
                self.assertEqual(read_column(br, len(values), slope), values)
                self.assertEqual(br.read(1), 1)

    def test_steady_flight_costs_well_under_a_byte_per_number(self):
        bw = BitWriter()
        write_column(bw, list(range(0, 3000, 3)), slope=True)
        self.assertLess(bw.bit_length() / 1000, 1)


class ArithTest(unittest.TestCase):
    CASES = [
        [],
        [0],
        [5] * 200,
        [2_749_164, 2_749_168, 2_749_171, -5_000_000, 0, 3, 2**40, -(2**40)],
        [(i * 7919) % 1000 - 500 for i in range(3000)],
    ]

    def test_columns_round_trip(self):
        enc = arith.RangeEncoder()
        for values in self.CASES:
            for slope in (True, False):
                arith.write_column(enc, values, slope)
        enc.direct(0b1011, 4)  # a marker right after, to check the decoder stays in step
        data = enc.finish()

        dec = arith.RangeDecoder(data, 0)
        for values in self.CASES:
            for slope in (True, False):
                self.assertEqual(arith.read_column(dec, len(values), slope), values)
        self.assertEqual(dec.direct(4), 0b1011)

    def test_carry_heavy_stream(self):
        # Answers that go against the learned odds push carries through runs of 0xFF bytes.
        probs = [arith.PROB_INIT]
        answers = [(i * 2654435761 >> 7) % 97 == 0 for i in range(50_000)] + [True] * 3000
        enc = arith.RangeEncoder()
        for a in answers:
            enc.bit(probs, 0, a)
        dec = arith.RangeDecoder(enc.finish(), 0)
        probs = [arith.PROB_INIT]
        self.assertEqual([bool(dec.bit(probs, 0)) for _ in answers], answers)

    def test_exact_guesses_are_nearly_free(self):
        enc = arith.RangeEncoder()
        arith.write_column(enc, list(range(0, 30_000, 3)), slope=True)
        self.assertLess(len(enc.finish()), 100)  # 10,000 numbers in under 100 bytes


class FormatTest(unittest.TestCase):
    def assertRoundTrip(self, raw):
        self.assertEqual(decode(encode(raw)), raw)
        packed = encode_v7(raw)
        self.assertEqual(packed[4], VERSION_7)
        self.assertEqual(decode(packed), raw)

    def test_basic_flight(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B1159214549168N00614909EA011680130602607",
        ))

    def test_crlf_and_no_final_newline(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            eol="\r\n",
            final_eol=False,
        ))

    def test_south_west_and_invalid_fix(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159203349164S07014910WV011700130802507",
            "B1159213349168S07014909WA011680130602607",
        ))

    def test_lines_between_fixes_stay_in_place(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "E115920PEV",
            "LXSRsome comment",
            "B1159214549168N00614909EA011680130602607",
            "GABCDEF",
        ))

    def test_malformed_b_lines_are_kept_as_text(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B11592",
            "B1159214569999N00614909EA011680130602607",  # 69.999 minutes, not rebuildable
            "B1159224549168N00614909EX011680130602607",  # unknown validity char
        ))

    def test_non_digit_extensions(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA0117001308ab507",
            "B1159214549168N00614909EA011680130602607",
        ))

    def test_signed_extension_field(self):
        raw = flight(
            "I023638VAT3940SIU",
            "B1159204549164N00614910EA0117001308-0207",
            "B1159214549168N00614909EA01168013060.2607",  # "0.26" is not a number field value
        )
        self.assertRoundTrip(raw)
        signed_only = flight(
            "I023638VAT3940SIU",
            "B1159204549164N00614910EA0117001308-0207",
            "B1159214549168N00614909EA0116801306+0207",  # "+02" would not rebuild: stays text
            "B1159224549168N00614909EA0116801306-1107",
        )
        self.assertRoundTrip(signed_only)

    def test_fixes_missing_their_last_fields(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B1159214549168N00614909EA011680130602",
            "B1159224549168N00614909EA0116801306",
            "B1159234549168N00614909EA011680130602508",
        ))

    def test_tail_longer_than_the_i_record(self):
        self.assertRoundTrip(flight(
            "I023638FXA3940SIU",
            "B1045174501032N00104240EA002250022500500600200010813508801234",
            "B1045184501032N00104240EA002250022500500400320001081023744",
        ))

    def test_many_blank_lines_are_cheap(self):
        fixes = [f"B11{m:02d}{s:02d}4549164N00614910EA0117001308" for m in range(10) for s in range(60)]
        raw = flight(*[line for fix in fixes for line in (fix, "", "", "")])
        self.assertRoundTrip(raw)
        self.assertLess(len(encode(raw)), 300)  # 600 fixes and 1,800 blank lines

    def test_tails_that_fit_no_field_layout(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B1159214549168N00614909EA0116801306025",
            "B1159224549168N00614909EA01168013060",
        ))

    def test_extensions_of_different_lengths(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B1159214549168N00614909EA0116801306",
        ))

    def test_no_fixes(self):
        self.assertRoundTrip(flight(HEADER))
        self.assertRoundTrip(b"")

    def test_lone_line_feed_inside_a_crlf_file(self):
        self.assertRoundTrip(flight(
            HEADER,
            "LXSRcomment with a lone\nline feed",
            "B1159204549164N00614910EA011700130802507",
            "",
            eol="\r\n",
        ))

    def test_common_headers_compress_well(self):
        headers = flight("HFDTM100GPSDATUM:WGS-1984", "HFFXA035", "HFPLTPILOTINCHARGE:", "HFGIDGLIDERID:")
        self.assertLess(len(encode(headers)), len(headers) // 2)

    def test_non_ascii_header(self):
        self.assertRoundTrip(flight("HFPLTPILOT:Jérôme", "B1159204549164N00614910EA0117001308"))

    def test_small_step_back_in_time_is_kept(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159204549164N00614910EA011700130802507",
            "B1159084549168N00614909EA011680130602607",
        ))

    def test_midnight_rollover_is_refused(self):
        with self.assertRaises(UnsupportedFlight):
            encode(flight(
                "B2359594549164N00614910EA0117001308",
                "B0000004549168N00614909EA0116801306",
            ))

    def test_negative_altitudes(self):
        self.assertRoundTrip(flight(
            HEADER,
            "B1159202109191S05516887EA-0001-000302507",
            "B1159212109191S05516884EA00002-000102607",
        ))


def circling_flight(fixes=1200):
    """Circles drifting east while climbing, then a straight glide."""
    lines = ["AXSR", "HFDTE130621"]
    for i in range(fixes):
        if i < 900:
            a = i * math.tau / 24
            north, east = 40 * math.sin(a), 40 * math.cos(a) + i * 0.8
        else:
            north, east = i - 900, 720 + (i - 900) * 6
        lat = 45 * 60_000 + 49_164 + round(north)
        lng = 6 * 60_000 + 14_910 + round(east / 0.7)
        alt = 1200 + i // 2 + (i * 7 % 3)
        lines.append(
            f"B{11 + i // 3600:02}{i // 60 % 60:02}{i % 60:02}{lat // 60_000:02}{lat % 60_000:05}N"
            f"{lng // 60_000:03}{lng % 60_000:05}EA{alt:05}{alt + 48 + (i * 5 % 2):05}"
        )
    return flight(*lines)


def shared_flight():
    """Whole numbers only, so that every implementation builds the same flight."""
    lines, t = ["AXSR", "HFDTE130621"], 11 * 3600
    for i in range(400):
        t += 1 + i % 3
        lat = 45 * 60_000 + 49_164 + i * 3 + (i * 7919) % 23
        lng = 6 * 60_000 + 14_910 + i * 2 + (i * 104_729) % 31
        alt = 1200 + (i // 50 % 3 - 1) * (i % 50) + (i * 31) % 3
        lines.append(
            f"B{t // 3600:02}{t // 60 % 60:02}{t % 60:02}{lat // 60_000:02}{lat % 60_000:05}N"
            f"{lng // 60_000:03}{lng % 60_000:05}EA{alt:05}{alt + 48 + (i * 5 % 2):05}"
        )
    return flight(*lines)


class Version7Test(unittest.TestCase):
    def test_same_bytes_in_every_implementation(self):
        # The end of the coded part depends on every answer before it. The Zig and Rust tests
        # expect the same bytes for the same flight.
        packed = encode_v7(shared_flight())
        self.assertEqual(packed[-12:].hex(), "ea686c6215802b38cf608000")
        self.assertEqual(encode(shared_flight())[-12:].hex(), "214b0525fa00d474a7800000")

    def test_smaller_on_a_circling_flight(self):
        raw = circling_flight()
        v6, v7 = encode(raw), encode_v7(raw)
        self.assertEqual(decode(v7), raw)
        self.assertLess(len(v7) * 100, len(v6) * 95)

    def test_starts_from_learned_odds(self):
        # A minute of flight: too short to learn much, so the starting odds decide.
        raw = circling_flight(60)
        header = len(encode(flight("AXSR", "HFDTE130621")))
        v6, v7 = len(encode(raw)) - header, len(encode_v7(raw)) - header
        self.assertEqual(decode(encode_v7(raw)), raw)
        self.assertLess(v7 * 100, v6 * 90)

    def test_uneven_time_steps(self):
        lines, t = ["AXSR", "HFDTE130621"], 11 * 3600
        for i in range(600):
            t += -2 if i == 200 else 900 if i == 400 else 1 + i % 4
            lat, lng = 45 * 60_000 + 49_164 + (t - 11 * 3600) * 3, 6 * 60_000 + 14_910 + (t - 11 * 3600) * 4
            lines.append(
                f"B{t // 3600:02}{t // 60 % 60:02}{t % 60:02}{lat // 60_000:02}{lat % 60_000:05}N"
                f"{lng // 60_000:03}{lng % 60_000:05}EA{1200 + i:05}{1250 + i:05}"
            )
        raw = flight(*lines)
        v6, v7 = encode(raw), encode_v7(raw)
        self.assertEqual(decode(v7), raw)
        self.assertLess(len(v7) * 100, len(v6) * 80)

    def test_odds_learn_fast_then_at_the_usual_pace(self):
        state = arith.learn(arith.PROB_INIT, 0)
        self.assertEqual((state & arith.PROB_MASK, state >> arith.PROB_BITS), (1536, 1))
        state = arith.learn(state, 1)
        self.assertEqual((state & arith.PROB_MASK, state >> arith.PROB_BITS), (1024, 2))
        for _ in range(100):
            state = arith.learn(state, 0)
        self.assertEqual((state & arith.PROB_MASK, state >> arith.PROB_BITS), (arith.PROB_MAX, arith.SETTLED))
        for _ in range(200):
            state = arith.learn(state, 1)
        self.assertEqual(state & arith.PROB_MASK, arith.PROB_MIN)

    def test_turn_guess(self):
        # The same values as the Rust tests: every implementation must find the same guess.
        self.assertEqual(arith.turn_guess((7, -3), (7, -3), 2_700_000), (7, -3))
        self.assertEqual(arith.turn_guess((7, -3), (0, 0), 2_700_000), (7, -3))
        self.assertEqual(arith.turn_guess((7, -3), (-7, 3), 0), (7, -3))  # U-turn
        self.assertEqual(arith.turn_guess((6000, 1), (5, 5), 0), (6000, 1))
        self.assertEqual(arith.turn_guess((30, 40), (40, 30), 2_700_000), (26, 45))
        self.assertEqual(arith.turn_guess((-12, 5), (3, -9), -1_200_000), (-1, 14))

    def test_same_speed_follows_the_time_step(self):
        cases = [((10, 2, 1), 20), ((10, 1, 3), 3), ((-10, 1, 4), -2), ((10, 3, 3), 10), ((10, 0, 1), 10)]
        cases += [((10, -2, 1), 10), ((10, 61, 1), 10), ((1 << 40, 2, 1), 1 << 40)]
        for args, expected in cases:
            self.assertEqual(arith._at_same_speed(*args), expected, args)

    def test_the_table_gives_usable_odds(self):
        self.assertEqual(len(arith.PREFILL), 33_152)
        for table, contexts in arith.TABLES.items():
            m = arith.Model(contexts, table)
            for state in [*m.exact, *m.negative, *(p for row in m.more_digits for p in row), *(p for t in m.digits for p in t)]:
                self.assertTrue(arith.PROB_MIN <= state & arith.PROB_MASK <= arith.PROB_MAX)
            self.assertEqual(m.more_digits[0][arith.TABLE_DIGITS], arith.PROB_INIT)
            self.assertEqual(m.exact[0] >> arith.PROB_BITS, arith.TABLE_SEEN)


if __name__ == "__main__":
    unittest.main()
