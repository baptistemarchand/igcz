//! B-records (one GPS fix per line) to numbers and back.
//!
//! Layout: B HHMMSS DDMMmmm N|S DDDMMmmm E|W A|V PPPPP GGGGG <extensions>
//! Coordinates are kept in thousandths of a minute, exactly as written, so nothing is lost.

/// Index in a B-line where the extension fields begin.
pub const TAIL_START: usize = 35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fix<'a> {
    /// Seconds since midnight.
    pub time: i64,
    /// Thousandths of a minute, negative = south.
    pub lat: i64,
    /// Thousandths of a minute, negative = west.
    pub lng: i64,
    /// b'A' (3D fix) or b'V' (2D fix or no GPS).
    pub valid: u8,
    /// Metres.
    pub pressure_alt: i64,
    /// Metres.
    pub gnss_alt: i64,
    /// Extension fields, as raw text.
    pub tail: &'a [u8],
}

/// Where the formatted text goes: a `Vec`, or a small buffer on the stack.
pub trait Sink {
    fn push_byte(&mut self, byte: u8);
}

impl Sink for Vec<u8> {
    fn push_byte(&mut self, byte: u8) {
        self.push(byte);
    }
}

/// Enough for a head: 'B', 2 letters, a validity char and 9 numbers of at most 20 characters.
struct Small {
    buf: [u8; 192],
    len: usize,
}

impl Sink for Small {
    fn push_byte(&mut self, byte: u8) {
        self.buf[self.len] = byte;
        self.len += 1;
    }
}

/// The fix for a regular B-line, or `None` if the line must be kept as raw text: anything that
/// would not come back identical once formatted again (odd validity char, minutes >= 60...).
pub fn parse(line: &[u8]) -> Option<Fix<'_>> {
    if line.len() < TAIL_START || line[0] != b'B' {
        return None;
    }
    let fix = Fix {
        time: int(&line[1..3])? * 3600 + int(&line[3..5])? * 60 + int(&line[5..7])?,
        lat: signed(int(&line[7..9])? * 60_000 + int(&line[9..14])?, line[14] == b'S'),
        lng: signed(int(&line[15..18])? * 60_000 + int(&line[18..23])?, line[23] == b'W'),
        valid: line[24],
        pressure_alt: int(&line[25..30])?,
        gnss_alt: int(&line[30..35])?,
        tail: &line[TAIL_START..],
    };
    if fix.valid != b'A' && fix.valid != b'V' {
        return None;
    }
    let mut head = Small { buf: [0; 192], len: 0 };
    write_head(&mut head, &fix);
    if head.buf[..head.len] != line[..TAIL_START] {
        return None;
    }
    Some(fix)
}

fn signed(value: i64, negative: bool) -> i64 {
    if negative { -value } else { value }
}

/// Digits with an optional leading minus: the only shapes `write_padded` produces. At most 5
/// characters here, so the value always fits.
fn int(s: &[u8]) -> Option<i64> {
    let negative = s.first() == Some(&b'-');
    let digits = if negative { &s[1..] } else { s };
    if digits.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    for &c in digits {
        if !c.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(c - b'0');
    }
    Some(if negative { -value } else { value })
}

/// Writes the whole B-line.
pub fn write(w: &mut Vec<u8>, fix: &Fix) {
    write_head(w, fix);
    w.extend_from_slice(fix.tail);
}

/// Everything before the extensions: 35 characters for any fix read from a regular B-line.
fn write_head(w: &mut impl Sink, fix: &Fix) {
    let hours = fix.time.div_euclid(3600);
    let rest = fix.time.rem_euclid(3600);
    w.push_byte(b'B');
    write_padded(w, hours, 2);
    write_padded(w, rest / 60, 2);
    write_padded(w, rest % 60, 2);
    write_coord(w, fix.lat, 2, b"NS");
    write_coord(w, fix.lng, 3, b"EW");
    w.push_byte(fix.valid);
    write_padded(w, fix.pressure_alt, 5);
    write_padded(w, fix.gnss_alt, 5);
}

fn write_coord(w: &mut impl Sink, value: i64, degree_width: usize, hemispheres: &[u8; 2]) {
    let abs = value.unsigned_abs();
    write_digits(w, abs / 60_000, degree_width);
    write_digits(w, abs % 60_000, 5);
    w.push_byte(hemispheres[usize::from(value < 0)]);
}

/// Zero-padded to `width` characters, the sign included: -34 in 5 gives "-0034". Wider numbers
/// are written in full.
pub fn write_padded(w: &mut impl Sink, value: i64, width: usize) {
    if value < 0 {
        w.push_byte(b'-');
        write_digits(w, value.unsigned_abs(), width.saturating_sub(1));
    } else {
        write_digits(w, value.unsigned_abs(), width);
    }
}

fn write_digits(w: &mut impl Sink, mut value: u64, width: usize) {
    let mut buf = [0u8; 20];
    let mut start = buf.len();
    loop {
        start -= 1;
        buf[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let digits = &buf[start..];
    for _ in digits.len()..width {
        w.push_byte(b'0');
    }
    for &d in digits {
        w.push_byte(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_round_trip(line: &str) {
        let fix = parse(line.as_bytes()).expect("a regular B-line");
        let mut out = Vec::new();
        write(&mut out, &fix);
        assert_eq!(out, line.as_bytes());
    }

    #[test]
    fn regular_lines_round_trip() {
        expect_round_trip("B1159204549164N00614910EA011700130802507");
        expect_round_trip("B1159203349164S07014910WV011700130802507");
        expect_round_trip("B1159202109191S05516887EA-0001-000302507");
    }

    #[test]
    fn numbers() {
        let fix = parse(b"B1159203349164S07014910WV-00170130802507").unwrap();
        assert_eq!(fix.time, 11 * 3600 + 59 * 60 + 20);
        assert_eq!(fix.lat, -(33 * 60_000 + 49_164));
        assert_eq!(fix.lng, -(70 * 60_000 + 14_910));
        assert_eq!(fix.valid, b'V');
        assert_eq!(fix.pressure_alt, -17);
        assert_eq!(fix.gnss_alt, 1308);
        assert_eq!(fix.tail, b"02507");
    }

    #[test]
    fn lines_that_would_not_come_back_identical_are_refused() {
        let refused = [
            "B11592",
            "B1159214569999N00614909EA011680130602607", // 69.999 minutes
            "B1159224549168N00614909EX011680130602607", // unknown validity
            "B1159224549168X00614909EA011680130602607", // unknown hemisphere
            "B1159220000000S00614909EA011680130602607", // south of zero
            "B11 9224549168N00614909EA011680130602607",
            "B1159224549168N00614909EA+11680130602607",
            "B1159224549168N00614909EA-0000130602607",
            "H1159224549168N00614909EA011680130602607",
            "B9999994549168N00614909EA011680130602607", // 100 hours once added up
        ];
        for line in refused {
            assert_eq!(parse(line.as_bytes()), None, "{line}");
        }
    }

    #[test]
    fn padding_keeps_the_sign_inside_the_width() {
        let mut out = Vec::new();
        write_padded(&mut out, -34, 5);
        write_padded(&mut out, 7, 3);
        write_padded(&mut out, -5, 2);
        write_padded(&mut out, 123456, 2);
        assert_eq!(out, b"-0034007-5123456");
    }
}
