use super::*;

const HEADER: &str = "AXSR\nHFDTE130621\nI023638TAS3940SIU";

fn expect_round_trip(igc: impl AsRef<[u8]>) {
    let igc = igc.as_ref();
    let encoded = encode(igc).unwrap();
    let decoded = decode(&encoded).unwrap();
    assert_eq!(String::from_utf8_lossy(&decoded), String::from_utf8_lossy(igc));
    assert_eq!(decoded, igc);
    let encoded = encode_v7(igc).unwrap();
    assert_eq!(encoded[MAGIC.len()], VERSION_7);
    assert_eq!(decode(&encoded).unwrap(), igc);
}

fn with_header(lines: &str) -> String {
    format!("{HEADER}{lines}")
}

#[test]
fn basic_flight() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB1159214549168N00614909EA011680130602607\n",
    ));
}

#[test]
fn crlf_and_no_final_newline() {
    expect_round_trip("AXSR\r\nHFDTE130621\r\nI023638TAS3940SIU\r\nB1159204549164N00614910EA011700130802507");
}

#[test]
fn south_west_and_invalid_fix() {
    expect_round_trip(with_header(
        "\nB1159203349164S07014910WV011700130802507\
         \nB1159213349168S07014909WA011680130602607\n",
    ));
}

#[test]
fn lines_between_fixes_stay_in_place() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nE115920PEV\nLXSRsome comment\
         \nB1159214549168N00614909EA011680130602607\
         \nGABCDEF\n",
    ));
}

#[test]
fn malformed_b_lines_are_kept_as_text() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB11592\
         \nB1159214569999N00614909EA011680130602607\
         \nB1159224549168N00614909EX011680130602607\n",
    ));
}

#[test]
fn non_digit_extensions() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA0117001308ab507\
         \nB1159214549168N00614909EA011680130602607\n",
    ));
}

#[test]
fn signed_extension_field() {
    // "0.26" is not a number field value
    expect_round_trip(
        "I023638VAT3940SIU\
         \nB1159204549164N00614910EA0117001308-0207\
         \nB1159214549168N00614909EA01168013060.2607\n",
    );
    // "+02" would not rebuild: stays text
    expect_round_trip(
        "I023638VAT3940SIU\
         \nB1159204549164N00614910EA0117001308-0207\
         \nB1159214549168N00614909EA0116801306+0207\
         \nB1159224549168N00614909EA0116801306-1107\n",
    );
}

#[test]
fn fixes_missing_their_last_fields() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB1159214549168N00614909EA011680130602\
         \nB1159224549168N00614909EA0116801306\
         \nB1159234549168N00614909EA011680130602508\n",
    ));
}

#[test]
fn tail_longer_than_the_i_record() {
    expect_round_trip(
        "I023638FXA3940SIU\
         \nB1045174501032N00104240EA002250022500500600200010813508801234\
         \nB1045184501032N00104240EA002250022500500400320001081023744\n",
    );
}

#[test]
fn many_blank_lines_are_cheap() {
    let mut igc = String::new();
    for m in 0..10 {
        for s in 0..60 {
            igc += &format!("B11{m:02}{s:02}4549164N00614910EA0117001308\n\n\n\n");
        }
    }
    expect_round_trip(&igc);
    assert!(encode(igc.as_bytes()).unwrap().len() < 300); // 600 fixes and 1,800 blank lines
}

#[test]
fn tails_that_fit_no_field_layout() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB1159214549168N00614909EA0116801306025\
         \nB1159224549168N00614909EA01168013060\n",
    ));
}

#[test]
fn extensions_of_different_lengths() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB1159214549168N00614909EA0116801306\n",
    ));
}

#[test]
fn no_fixes() {
    expect_round_trip(with_header("\n"));
    expect_round_trip("");
}

#[test]
fn lone_line_feed_inside_a_crlf_file() {
    expect_round_trip(
        "AXSR\r\nHFDTE130621\r\nI023638TAS3940SIU\
         \r\nLXSRcomment with a lone\nline feed\
         \r\nB1159204549164N00614910EA011700130802507\r\n\r\n",
    );
}

#[test]
fn odd_line_endings() {
    for igc in ["\n", "\r\n", "\r", "\n\r\n", "\r\r\n\n\r", "A\rB\r\n\nC\n\r\nD", "\n\n\n"] {
        expect_round_trip(igc);
    }
}

#[test]
fn common_headers_compress_well() {
    let headers = "HFDTM100GPSDATUM:WGS-1984\nHFFXA035\nHFPLTPILOTINCHARGE:\nHFGIDGLIDERID:\n";
    assert!(encode(headers.as_bytes()).unwrap().len() < headers.len() / 2);
}

#[test]
fn non_ascii_header() {
    expect_round_trip(b"HFPLTPILOT:J\xe9r\xf4me\nB1159204549164N00614910EA0117001308\n");
}

#[test]
fn small_step_back_in_time_is_kept() {
    expect_round_trip(with_header(
        "\nB1159204549164N00614910EA011700130802507\
         \nB1159084549168N00614909EA011680130602607\n",
    ));
}

#[test]
fn midnight_rollover_is_refused() {
    let igc = "B2359594549164N00614910EA0117001308\nB0000004549168N00614909EA0116801306\n";
    assert_eq!(encode(igc.as_bytes()), Err(EncodeError::MidnightRollover));
}

#[test]
fn negative_altitudes() {
    expect_round_trip(with_header(
        "\nB1159202109191S05516887EA-0001-000302507\
         \nB1159212109191S05516884EA00002-000102607\n",
    ));
}

#[test]
fn not_an_igcz_file() {
    assert_eq!(decode(b"B115920"), Err(DecodeError::NotIgcz));
    assert_eq!(decode(b"IGCZ\x05"), Err(DecodeError::UnsupportedVersion));
    assert_eq!(decode(b"IGCZ\x08"), Err(DecodeError::UnsupportedVersion));
}

#[test]
fn damaged_files_are_errors_not_crashes() {
    let flights = [
        with_header(
            "\nB1159204549164N00614910EA011700130802507\
             \nB1159214549168N00614909EA011680130602607\n",
        ),
        // Text fields, and tails with no layout.
        with_header(
            "\nB1159204549164N00614910EA0117001308ab507\
             \nB1159214549168N00614909EA011680130602607\n",
        ),
        with_header(
            "\nB1159204549164N00614910EA011700130802507\
             \nB1159214549168N00614909EA0116801306025\r\n",
        ),
    ];
    let both = flights.iter().flat_map(|igc| [encode(igc.as_bytes()).unwrap(), encode_v7(igc.as_bytes()).unwrap()]);
    for encoded in both {
        // Every truncation and every single-byte change must decode or fail cleanly.
        for n in MAGIC.len() + 1..encoded.len() {
            let _ = decode_with_limit(&encoded[..n], 1 << 24);
        }
        let mut copy = encoded.clone();
        for i in MAGIC.len() + 1..copy.len() {
            let saved = copy[i];
            for b in [0x00, 0x01, 0x7F, 0x80, 0xFF, saved ^ 0x01, saved ^ 0x10, saved.wrapping_add(1)] {
                copy[i] = b;
                let _ = decode_with_limit(&copy, 1 << 24);
            }
            copy[i] = saved;
        }
    }
}

#[test]
fn a_damaged_file_cannot_take_all_the_memory() {
    let encoded = encode(b"B1159204549164N00614910EA0117001308\n").unwrap();
    // The fix count (1, so 0x02 as a varint) comes right after the deflated text, before "no invalid fixes".
    let at = encoded.windows(2).rposition(|w| w == [0x02, 0x00]).unwrap();
    let mut damaged = encoded[..at].to_vec();
    damaged.extend_from_slice(&[0xFE, 0xFF, 0xFF, 0xFF, 0x7F]);
    damaged.extend_from_slice(&encoded[at + 1..]);
    assert_eq!(decode(&damaged), Err(DecodeError::OutOfMemory));
}

#[test]
fn the_memory_limit_can_be_changed() {
    let igc = "B1159204549164N00614910EA0117001308\n".repeat(1000);
    let encoded = encode(igc.as_bytes()).unwrap();
    assert_eq!(decode_with_limit(&encoded, 10_000), Err(DecodeError::OutOfMemory));
    assert_eq!(decode_with_limit(&encoded, 1 << 20).unwrap(), igc.as_bytes());
}

#[test]
fn python_int() {
    assert_eq!(py_int(b"02"), Some(2));
    assert_eq!(py_int(b" 7\t"), Some(7));
    assert_eq!(py_int(b"-12"), Some(-12));
    assert_eq!(py_int(b"+3"), Some(3));
    assert_eq!(py_int(b"1_0"), Some(10));
    assert_eq!(py_int(b"\xa05\x85"), Some(5));
    for refused in
        [&b""[..], b" ", b"-", b"1_", b"_1", b"1__0", b"+-1", b"- 1", b"1 2", b"0.2", b"ab", b"99999999999999999999"]
    {
        assert_eq!(py_int(refused), None, "{}", String::from_utf8_lossy(refused));
    }
}

#[test]
fn i_record() {
    assert_eq!(i_record_widths(&[b"AXSR", b"I023638TAS3940SIU"]), Some(vec![3, 2]));
    assert_eq!(i_record_widths(&[b"I00"]), Some(vec![]));
    assert_eq!(i_record_widths(&[b"AXSR"]), None);
    assert_eq!(i_record_widths(&[b"I023638TAS4041SIU"]), None); // a gap between the fields
    assert_eq!(i_record_widths(&[b"I023638TAS"]), None); // fewer fields than declared
    assert_eq!(i_record_widths(&[b"IXX3638TAS"]), None);
}

/// A glider circling in a thermal, then gliding straight, one fix per second.
fn circling_flight() -> String {
    let mut igc = String::from("AXSR\nHFDTE130621\n");
    for i in 0..1200u32 {
        let t = f64::from(i);
        let (north, east) = if i < 900 {
            let a = t * std::f64::consts::TAU / 24.0;
            (40.0 * a.sin(), 40.0 * a.cos() + t * 0.8)
        } else {
            (t - 900.0, 720.0 + (t - 900.0) * 6.0)
        };
        let lat = 45 * 60_000 + 49_164 + north.round() as i64;
        let lng = 6 * 60_000 + 14_910 + (east / 0.7).round() as i64;
        let alt = 1200 + i / 2 + (i * 7 % 3);
        igc += &format!(
            "B{:02}{:02}{:02}{:02}{:05}N{:03}{:05}EA{:05}{:05}\n",
            11 + i / 3600,
            i / 60 % 60,
            i % 60,
            lat / 60_000,
            lat % 60_000,
            lng / 60_000,
            lng % 60_000,
            alt,
            alt + 48 + (i * 5 % 2)
        );
    }
    igc
}

#[test]
fn version_7_round_trips_and_is_smaller_on_a_circling_flight() {
    let igc = circling_flight();
    expect_round_trip(&igc);
    let (v6, v7) = (encode(igc.as_bytes()).unwrap(), encode_v7(igc.as_bytes()).unwrap());
    assert!(v7.len() * 100 < v6.len() * 95, "v6 {} bytes, v7 {} bytes", v6.len(), v7.len());
}

#[test]
fn version_7_starts_from_learned_odds() {
    // A minute of flight: too short to learn much, so the starting odds decide.
    let igc: String = circling_flight().lines().take(62).map(|l| format!("{l}\n")).collect();
    expect_round_trip(&igc);
    let coded = |packed: Vec<u8>| packed.len() - encode(b"AXSR\nHFDTE130621\n").unwrap().len();
    let (v6, v7) = (coded(encode(igc.as_bytes()).unwrap()), coded(encode_v7(igc.as_bytes()).unwrap()));
    assert!(v7 * 100 < v6 * 90, "v6 {v6} bytes, v7 {v7} bytes for the fixes");
}

/// Whole numbers only, so that every implementation builds the same flight.
fn shared_flight() -> String {
    let mut igc = String::from("AXSR\nHFDTE130621\n");
    let mut t = 11 * 3600;
    for i in 0..400i64 {
        t += 1 + i % 3;
        let lat = 45 * 60_000 + 49_164 + i * 3 + (i * 7919) % 23;
        let lng = 6 * 60_000 + 14_910 + i * 2 + (i * 104_729) % 31;
        let alt = 1200 + (i / 50 % 3 - 1) * (i % 50) + (i * 31) % 3;
        igc += &format!(
            "B{:02}{:02}{:02}{:02}{:05}N{:03}{:05}EA{:05}{:05}\n",
            t / 3600,
            t / 60 % 60,
            t % 60,
            lat / 60_000,
            lat % 60_000,
            lng / 60_000,
            lng % 60_000,
            alt,
            alt + 48 + (i * 5 % 2)
        );
    }
    igc
}

#[test]
fn same_bytes_in_every_implementation() {
    // The end of the coded part depends on every answer before it. The Zig and Python tests
    // expect the same bytes for the same flight.
    let igc = shared_flight();
    let v7 = encode_v7(igc.as_bytes()).unwrap();
    assert_eq!(v7[v7.len() - 12..], [0xea, 0x68, 0x6c, 0x62, 0x15, 0x80, 0x2b, 0x38, 0xcf, 0x60, 0x80, 0x00]);
    let v6 = encode(igc.as_bytes()).unwrap();
    assert_eq!(v6[v6.len() - 12..], [0x21, 0x4b, 0x05, 0x25, 0xfa, 0x00, 0xd4, 0x74, 0xa7, 0x80, 0x00, 0x00]);
}

#[test]
fn version_7_changes_only_the_coded_part() {
    let igc = with_header("\nB1159204549164N00614910EA011700130802507\nB1159214549168N00614909EA011680130602607\n");
    let (v6, v7) = (encode(igc.as_bytes()).unwrap(), encode_v7(igc.as_bytes()).unwrap());
    let same = v6.iter().zip(&v7).skip(MAGIC.len() + 1).take_while(|(a, b)| a == b).count();
    assert!(same > 20, "only {same} bytes in common after the version");
    // A version 7 file read as version 6 gives other bytes or an error, never the flight.
    let mut relabelled = v7.clone();
    relabelled[MAGIC.len()] = VERSION;
    assert_ne!(decode(&relabelled).ok().as_deref(), Some(igc.as_bytes()));
}

#[test]
fn version_7_with_uneven_time_steps() {
    // Fixes every 1 to 4 s, one step back in time, one long gap.
    let mut igc = String::from("AXSR\nHFDTE130621\n");
    let mut t = 11 * 3600;
    for i in 0..600i64 {
        t += match i {
            200 => -2,
            400 => 900,
            _ => 1 + i % 4,
        };
        let (lat, lng) = (45 * 60_000 + 49_164 + (t - 11 * 3600) * 3, 6 * 60_000 + 14_910 + (t - 11 * 3600) * 4);
        igc += &format!(
            "B{:02}{:02}{:02}{:02}{:05}N{:03}{:05}EA{:05}{:05}\n",
            t / 3600,
            t / 60 % 60,
            t % 60,
            lat / 60_000,
            lat % 60_000,
            lng / 60_000,
            lng % 60_000,
            1200 + i,
            1250 + i
        );
    }
    expect_round_trip(&igc);
    let (v6, v7) = (encode(igc.as_bytes()).unwrap(), encode_v7(igc.as_bytes()).unwrap());
    assert!(v7.len() * 100 < v6.len() * 80, "v6 {} bytes, v7 {} bytes", v6.len(), v7.len());
}
