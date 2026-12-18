//! IGCZ: a compact, byte-exact encoding of IGC flight logs (experiments/igcz.py is the reference,
//! src/igcz.zig the other implementation: all three read and write the same files).
//!
//! The first part is bytes, every number written as a varint (see varint.rs):
//!
//! ```text
//!     "IGCZ" version
//!     line ending              0 = "\n", 1 = "\r\n"
//!     other lines              count, then their texts: lengths flag (+ lengths), size,
//!                              texts joined by "\n" and deflated with the primer as a preset
//!                              dictionary (their positions are in the coded part)
//!     fix count
//!     invalid fixes            count, then their indexes (as changes)
//!     extension fields         mode 0 (fields from the I-record): field count, then per
//!                                      field: width, kind (0 = number, 1 = text)
//!                              mode 1 (no field layout fits): nothing
//!                              then size + deflated text: text fields (mode 0), or all
//!                              tails (mode 1)
//! ```
//!
//! The second part is one arithmetic-coded stream (see arith.rs), each column with its own
//! learned probabilities:
//!
//! ```text
//!     time, lat, lng, pressure_alt, gnss_alt     guess "same change as last time"
//!     mode 0: fields present on each fix,        guess "same value as last time"
//!             then each number field (only on the fixes that have it)
//!     mode 1: tail length of each fix
//!     position of each other line (index of the fix it comes before)
//! ```
//!
//! Version 7 is research, written by `encode_v7` (the Zig and Python implementations have it too). The first
//! part is the same. In the coded part the questions are the same, but every column starts from
//! odds learned on other flights (`arith::Table`) and its odds move faster on their first
//! answers. The five fix columns become:
//!
//! ```text
//!     time                     guess as in version 6
//!     pressure_alt             guess as in version 6; the context also has the last change of
//!                              the column (down 2+, down 1, level, up 1, up 2+)
//!     gnss_alt                 the same, and the context also has the size of the pressure_alt
//!                              error on the same fix
//!     track guess              two plain bits: 1 = half of the last turn, 2 = same speed
//!     lat and lng together     fix by fix; guess "same move as last time", turned by half of
//!                              the last turn (arith::turn_guess) and scaled by the change of
//!                              time step, as the two bits say; the context also has the size
//!                              of the time step and the direction of the last change of the
//!                              altitude (the pressure one, or the GNSS one when the pressure
//!                              one is always 0)
//! ```
//!
//! "Other lines" are every line that is not a regular B-line (headers, events, signature,
//! malformed B-lines), kept as raw text with the index of the fix they come before.
//!
//! ```
//! let igc = b"HFDTE130621\nB1159204549164N00614910EA0117001308\n";
//! let packed = igcz::encode(igc).unwrap();
//! assert_eq!(igcz::decode(&packed).unwrap(), igc);
//! ```

pub mod arith;
use arith::Table;
pub mod bline;
pub mod deflate;
#[cfg(feature = "research")]
pub mod research;
pub mod varint;

pub use bline::Fix;

use std::fmt;
use std::ops::Range;

pub const MAGIC: &[u8; 4] = b"IGCZ";
pub const VERSION: u8 = 6;
/// Research: version 6 with other odds and guesses in the coded part (see `encode_v7`).
pub const VERSION_7: u8 = 7;

/// What `decode` accepts to allocate for one file. A damaged file can claim billions of fixes:
/// it must fail, not take the machine's memory. A 7 MB flight needs about 30 MB.
pub const DEFAULT_MEMORY_LIMIT: usize = 1 << 30;

/// Wider fields stay text: their values could overflow the coder.
const MAX_NUMBER_WIDTH: usize = 12;
const FIELD_NUMBER: i64 = 0;
const FIELD_TEXT: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// The clock jumps back by more than 12 hours: the format refuses those flights.
    MidnightRollover,
    /// A value too large for the coder (cannot come from a B-line in practice).
    NumberTooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The file needs more than the memory limit.
    OutOfMemory,
    /// Does not start with "IGCZ".
    NotIgcz,
    /// An IGCZ file of another format version.
    UnsupportedVersion,
    /// Truncated or damaged.
    Corrupt,
}

// The names are the same as in the Zig implementation, and so are the messages of its tool.
impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for EncodeError {}
impl std::error::Error for DecodeError {}

impl From<arith::NumberTooLarge> for EncodeError {
    fn from(_: arith::NumberTooLarge) -> Self {
        EncodeError::NumberTooLarge
    }
}

impl From<varint::Corrupt> for DecodeError {
    fn from(_: varint::Corrupt) -> Self {
        DecodeError::Corrupt
    }
}

impl From<arith::Corrupt> for DecodeError {
    fn from(_: arith::Corrupt) -> Self {
        DecodeError::Corrupt
    }
}

impl From<deflate::Error> for DecodeError {
    fn from(e: deflate::Error) -> Self {
        match e {
            deflate::Error::Corrupt => DecodeError::Corrupt,
            deflate::Error::TooLarge => DecodeError::OutOfMemory,
        }
    }
}

/// Encodes the bytes of an .igc file.
pub fn encode(igc: &[u8]) -> Result<Vec<u8>, EncodeError> {
    encode_as(igc, VERSION)
}

/// Research: like `encode`, with a smaller file that `decode` also reads.
///
///   - every column starts from odds learned on other flights, and its odds move faster on their
///     first answers;
///   - latitude and longitude are coded together. The guess can follow half of the last turn
///     (`arith::turn_guess`) and can keep the speed, not the move, when the time between fixes
///     changes; the encoder tries the four combinations and says which in two bits;
///   - the contexts know more: the time step and the direction of the last altitude change for
///     the position, the last change of the column for the altitudes, and the size of the pressure
///     altitude's error on the same fix for the GNSS altitude.
pub fn encode_v7(igc: &[u8]) -> Result<Vec<u8>, EncodeError> {
    encode_as(igc, VERSION_7)
}

/// Version 7: the altitude whose changes the track looks at. Loggers without a pressure sensor
/// write 0 everywhere; the GNSS altitude then takes its place.
fn moving_altitude<'a>(pressure_alt: &'a [i64], gnss_alt: &'a [i64]) -> &'a [i64] {
    if pressure_alt.iter().any(|&a| a != 0) { pressure_alt } else { gnss_alt }
}

fn track_guess(mode: u64) -> arith::TrackGuess {
    arith::TrackGuess { turn: mode & 1 != 0, speed: mode & 2 != 0 }
}

fn encode_as(igc: &[u8], version: u8) -> Result<Vec<u8>, EncodeError> {
    let crlf = igc.windows(2).any(|w| w == b"\r\n");
    let mut fixes: Vec<Fix> = Vec::new();
    let mut others: Vec<&[u8]> = Vec::new();
    let mut positions: Vec<i64> = Vec::new();
    for line in Lines::new(igc, crlf) {
        let Some(fix) = bline::parse(line) else {
            others.push(line);
            positions.push(fixes.len() as i64);
            continue;
        };
        if let Some(last) = fixes.last()
            && is_midnight_rollover(last.time, fix.time)
        {
            return Err(EncodeError::MidnightRollover);
        }
        fixes.push(fix);
    }

    let mut out = Out(Vec::with_capacity(igc.len() / 16 + 64));
    out.0.extend_from_slice(MAGIC);
    out.0.push(version);
    out.num(i64::from(crlf));

    out.num(others.len() as i64);
    write_texts(&mut out, &others);

    out.num(fixes.len() as i64);

    let invalid: Vec<i64> = (0i64..).zip(&fixes).filter(|(_, f)| f.valid == b'V').map(|(i, _)| i).collect();
    out.num(invalid.len() as i64);
    out.changes(&invalid);

    let tail_columns = write_tail(&mut out, &fixes, &others);

    let mut enc = arith::Encoder::new();
    let fields: [fn(&Fix) -> i64; 5] = [|f| f.time, |f| f.lat, |f| f.lng, |f| f.pressure_alt, |f| f.gnss_alt];
    if version == VERSION_7 {
        let [time, lat, lng, pressure_alt, gnss_alt] =
            fields.map(|field| fixes.iter().map(field).collect::<Vec<i64>>());
        arith::write_prefilled(&mut enc, &time, true, Table::Time)?;
        arith::write_altitude(&mut enc, &pressure_alt, None)?;
        arith::write_altitude(&mut enc, &gnss_alt, Some(&pressure_alt))?;
        let alt = moving_altitude(&pressure_alt, &gnss_alt);
        // No guess wins on every track (the turn loses on coarse positions, for one): try the
        // four, and say which in two bits.
        let mut best = (usize::MAX, 0);
        for mode in 0..4 {
            let mut trial = arith::Encoder::new();
            arith::write_track(&mut trial, &time, &lat, &lng, alt, track_guess(mode))?;
            best = best.min((trial.finish().len(), mode));
        }
        enc.direct(best.1, 2);
        arith::write_track(&mut enc, &time, &lat, &lng, alt, track_guess(best.1))?;
    } else {
        let mut column: Vec<i64> = Vec::with_capacity(fixes.len());
        for field in fields {
            column.clear();
            column.extend(fixes.iter().map(field));
            arith::write_column(&mut enc, &column, true)?;
        }
    }
    let v7 = version == VERSION_7;
    for column in &tail_columns {
        write_plain(&mut enc, column, v7.then_some(Table::Tail))?;
    }
    write_plain(&mut enc, &positions, v7.then_some(Table::Positions))?;
    out.0.extend_from_slice(&enc.finish());
    Ok(out.0)
}

/// A column guessed "same value as last time": as version 6, or from a table of version 7.
fn write_plain(enc: &mut arith::Encoder, values: &[i64], table: Option<Table>) -> Result<(), arith::NumberTooLarge> {
    match table {
        Some(table) => arith::write_prefilled(enc, values, false, table),
        None => arith::write_column(enc, values, false),
    }
}

fn read_plain(dec: &mut arith::Decoder, count: usize, table: Option<Table>) -> Result<Vec<i64>, arith::Corrupt> {
    match table {
        Some(table) => arith::read_prefilled(dec, count, false, table),
        None => arith::read_column(dec, count, false),
    }
}

/// Rebuilds the exact bytes of the original .igc file, within `DEFAULT_MEMORY_LIMIT`.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, DecodeError> {
    decode_with_limit(data, DEFAULT_MEMORY_LIMIT)
}

/// Like `decode`, but fails with `OutOfMemory` for a file that needs more than about
/// `memory_limit` bytes to decode.
pub fn decode_with_limit(data: &[u8], memory_limit: usize) -> Result<Vec<u8>, DecodeError> {
    if data.len() < MAGIC.len() + 1 || !data.starts_with(MAGIC) {
        return Err(DecodeError::NotIgcz);
    }
    let version = data[MAGIC.len()];
    if version != VERSION && version != VERSION_7 {
        return Err(DecodeError::UnsupportedVersion);
    }
    let mut budget = Budget { left: memory_limit };

    let mut r = varint::Reader { data, pos: MAGIC.len() + 1 };
    let eol: &[u8] = if r.num()? == 1 { b"\r\n" } else { b"\n" };

    let other_count = r.size()?;
    budget.items(other_count, 40)?; // line ranges, lengths, positions
    let (other_text, other_lines) = read_texts(&mut r, other_count, &mut budget)?;

    let count = r.size()?;
    budget.items(count, 128)?; // five columns, the tail ranges and the output
    let mut invalid = vec![false; count];
    let mut index: i64 = 0;
    for _ in 0..r.size()? {
        index = index.checked_add(r.num()?).ok_or(DecodeError::Corrupt)?;
        let i = usize::try_from(index).map_err(|_| DecodeError::Corrupt)?;
        *invalid.get_mut(i).ok_or(DecodeError::Corrupt)? = true;
    }

    let (fields, raw_text) = read_tail(&mut r, &mut budget)?;

    let mut dec = arith::Decoder::new(data, r.pos);
    let mut columns: [Vec<i64>; 5] = Default::default();
    if version == VERSION_7 {
        columns[0] = arith::read_prefilled(&mut dec, count, true, Table::Time)?;
        columns[3] = arith::read_altitude(&mut dec, count, None)?;
        columns[4] = arith::read_altitude(&mut dec, count, Some(&columns[3]))?;
        let how = track_guess(dec.direct(2));
        let alt = moving_altitude(&columns[3], &columns[4]);
        (columns[1], columns[2]) = arith::read_track(&mut dec, &columns[0], alt, how)?;
    } else {
        for column in &mut columns {
            *column = arith::read_column(&mut dec, count, true)?;
        }
    }
    let v7 = version == VERSION_7;
    let (tail_text, tails) =
        decode_tails(&mut dec, count, fields.as_deref(), raw_text, v7.then_some(Table::Tail), &mut budget)?;
    let positions = read_plain(&mut dec, other_count, v7.then_some(Table::Positions))?;

    budget.take(tail_text.len())?;
    let mut out: Vec<u8> = Vec::with_capacity(count * 45 + other_text.len() + tail_text.len() + 1024);
    let mut k = 0;
    for i in 0..=count {
        while k < other_count && positions[k] == i as i64 {
            if k + i > 0 {
                out.extend_from_slice(eol);
            }
            out.extend_from_slice(&other_text[other_lines[k].clone()]);
            k += 1;
        }
        if i < count {
            if k + i > 0 {
                out.extend_from_slice(eol);
            }
            bline::write(
                &mut out,
                &Fix {
                    time: columns[0][i],
                    lat: columns[1][i],
                    lng: columns[2][i],
                    valid: if invalid[i] { b'V' } else { b'A' },
                    pressure_alt: columns[3][i],
                    gnss_alt: columns[4][i],
                    tail: &tail_text[tails[i].clone()],
                },
            );
        }
    }
    if k != other_count {
        return Err(DecodeError::Corrupt); // a position out of order or out of range
    }
    Ok(out)
}

pub fn is_midnight_rollover(previous_time: i64, time: i64) -> bool {
    // Loggers sometimes step back a few seconds; only a jump back of half a day is midnight.
    time < previous_time - 12 * 3600
}

/// The lines of a file: what is between two line endings, with the same pieces as a split
/// (a final line ending gives a last empty line).
struct Lines<'a> {
    rest: Option<&'a [u8]>,
    crlf: bool,
}

impl<'a> Lines<'a> {
    fn new(igc: &'a [u8], crlf: bool) -> Self {
        Lines { rest: Some(igc), crlf }
    }
}

impl<'a> Iterator for Lines<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = self.rest?;
        let mut from = 0;
        while let Some(found) = rest[from..].iter().position(|&b| b == b'\n') {
            let at = from + found;
            if !self.crlf {
                self.rest = Some(&rest[at + 1..]);
                return Some(&rest[..at]);
            }
            if at > 0 && rest[at - 1] == b'\r' {
                self.rest = Some(&rest[at + 1..]);
                return Some(&rest[..at - 1]);
            }
            from = at + 1; // a lone "\n" inside a "\r\n" file is part of its line
        }
        self.rest = None;
        Some(rest)
    }
}

/// The bytes part being written.
struct Out(Vec<u8>);

impl Out {
    fn num(&mut self, n: i64) {
        varint::write(&mut self.0, n);
    }

    fn changes(&mut self, values: &[i64]) {
        let mut previous = 0;
        for &v in values {
            self.num(v - previous);
            previous = v;
        }
    }

    fn blob(&mut self, bytes: &[u8]) {
        self.num(bytes.len() as i64);
        self.0.extend_from_slice(bytes);
    }
}

/// The memory a file may still ask for while it is decoded.
struct Budget {
    left: usize,
}

impl Budget {
    fn take(&mut self, bytes: usize) -> Result<(), DecodeError> {
        self.left = self.left.checked_sub(bytes).ok_or(DecodeError::OutOfMemory)?;
        Ok(())
    }

    fn items(&mut self, count: usize, size: usize) -> Result<(), DecodeError> {
        self.take(count.checked_mul(size).ok_or(DecodeError::OutOfMemory)?)
    }

    fn inflate(&mut self, data: &[u8]) -> Result<Vec<u8>, DecodeError> {
        let text = deflate::decompress(data, self.left)?;
        self.take(text.len())?;
        Ok(text)
    }
}

/// Lines joined by "\n" and deflated with the primer, so common header phrases cost almost nothing.
fn write_texts(out: &mut Out, lines: &[&[u8]]) {
    // With "\r\n" line endings a line may contain a lone "\n"; then joining is ambiguous, so store the lengths.
    let with_lengths = lines.iter().any(|line| line.contains(&b'\n'));
    out.num(i64::from(with_lengths));
    if with_lengths {
        for line in lines {
            out.num(line.len() as i64);
        }
    }
    out.blob(&deflate::compress(&lines.join(&b'\n')));
}

/// The inflated text and where each line is in it.
fn read_texts(
    r: &mut varint::Reader,
    count: usize,
    budget: &mut Budget,
) -> Result<(Vec<u8>, Vec<Range<usize>>), DecodeError> {
    let with_lengths = r.num()? == 1;
    let mut lengths = Vec::new();
    if with_lengths {
        for _ in 0..count {
            lengths.push(r.size()?);
        }
    }
    let size = r.size()?;
    let text = budget.inflate(r.bytes(size)?)?;
    let mut lines = Vec::with_capacity(count);
    if count == 0 {
        return Ok((text, lines));
    }
    if with_lengths {
        let mut offset: usize = 0;
        for n in lengths {
            // `offset` is one past the end after a line that ends the text with no "\n" behind it.
            if offset > text.len() || n > text.len() - offset {
                return Err(DecodeError::Corrupt);
            }
            lines.push(offset..offset + n);
            offset += n + 1;
        }
    } else {
        let mut start = 0;
        for (at, _) in text.iter().enumerate().filter(|&(_, &b)| b == b'\n') {
            if lines.len() == count {
                return Err(DecodeError::Corrupt);
            }
            lines.push(start..at);
            start = at + 1;
        }
        lines.push(start..text.len());
        if lines.len() != count {
            return Err(DecodeError::Corrupt);
        }
    }
    Ok((text, lines))
}

/// Writes the extension layout and raw text. Returns the columns for the coded part.
///
/// mode 0: the tails are made of fields (I-record). Each fix stores how many fields it has,
///         number fields go to the coded part, other fields to the deflated text.
/// mode 1: no such layout. Each fix stores its tail length, the text goes deflated.
fn write_tail(out: &mut Out, fixes: &[Fix], others: &[&[u8]]) -> Vec<Vec<i64>> {
    let mut columns: Vec<Vec<i64>> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();

    if let Some(widths) = tail_layout(others, fixes) {
        out.num(0);
        out.num(widths.len() as i64);

        // `tail_layout` checked that every tail is made of whole fields.
        let present: Vec<usize> =
            fixes.iter().map(|f| field_count(&widths, f.tail.len()).expect("whole fields")).collect();

        let mut offset = 0;
        let mut numbers = Vec::new();
        for (index, &width) in widths.iter().enumerate() {
            let values = || {
                fixes
                    .iter()
                    .zip(&present)
                    .filter(move |&(_, &n)| n > index)
                    .map(move |(f, _)| &f.tail[offset..offset + width])
            };
            out.num(width as i64);
            if number_field(values(), width, &mut numbers) {
                out.num(FIELD_NUMBER);
                columns.push(std::mem::take(&mut numbers));
            } else {
                out.num(FIELD_TEXT);
                values().for_each(|v| raw.extend_from_slice(v));
            }
            offset += width;
        }
        columns.insert(0, present.iter().map(|&n| n as i64).collect());
    } else {
        out.num(1);
        for f in fixes {
            raw.extend_from_slice(f.tail);
        }
        columns.push(fixes.iter().map(|f| f.tail.len() as i64).collect());
    }
    // Usually empty: skip deflate's own bytes then.
    if raw.is_empty() {
        out.blob(b"");
    } else {
        out.blob(&deflate::compress(&raw));
    }
    columns
}

struct Field {
    width: usize,
    kind: i64,
}

fn read_tail(r: &mut varint::Reader, budget: &mut Budget) -> Result<(Option<Vec<Field>>, Vec<u8>), DecodeError> {
    let mut fields = None;
    if r.num()? == 0 {
        let field_count = r.size()?;
        budget.items(field_count, 32)?;
        let mut list = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            list.push(Field { width: r.size()?, kind: r.num()? });
        }
        fields = Some(list);
    }
    let size = r.size()?;
    let raw = if size > 0 { budget.inflate(r.bytes(size)?)? } else { Vec::new() };
    Ok((fields, raw))
}

/// The text of all the tails and where the tail of each fix is in it.
fn decode_tails(
    dec: &mut arith::Decoder,
    count: usize,
    fields: Option<&[Field]>,
    raw: Vec<u8>,
    table: Option<Table>,
    budget: &mut Budget,
) -> Result<(Vec<u8>, Vec<Range<usize>>), DecodeError> {
    let mut tails = Vec::with_capacity(count);
    let Some(layout) = fields else {
        let mut offset = 0;
        for n in read_plain(dec, count, table)? {
            let len = usize::try_from(n).map_err(|_| DecodeError::Corrupt)?;
            if len > raw.len() - offset {
                return Err(DecodeError::Corrupt);
            }
            tails.push(offset..offset + len);
            offset += len;
        }
        return Ok((raw, tails));
    };

    // Each tail is its first `present` fields: give every fix its slot in one buffer, then fill field by field.
    let mut present = Vec::with_capacity(count);
    for n in read_plain(dec, count, table)? {
        present.push(usize::try_from(n).ok().filter(|&n| n <= layout.len()).ok_or(DecodeError::Corrupt)?);
    }
    let mut ends = Vec::with_capacity(layout.len() + 1); // where each field ends inside a tail
    ends.push(0usize);
    for f in layout {
        ends.push(ends[ends.len() - 1].checked_add(f.width).ok_or(DecodeError::Corrupt)?);
    }
    let mut total: usize = 0;
    for &n in &present {
        let end = total.checked_add(ends[n]).ok_or(DecodeError::Corrupt)?;
        tails.push(total..end);
        total = end;
    }
    budget.take(total)?;
    let mut buf = vec![0u8; total];

    let mut raw_offset = 0;
    let mut owners: Vec<usize> = Vec::new();
    let mut text: Vec<u8> = Vec::new();
    // Fields that no fix has hold nothing, in the file as well.
    let used = present.iter().copied().max().unwrap_or(0);
    for (index, f) in layout.iter().enumerate().take(used) {
        owners.clear();
        owners.extend(present.iter().enumerate().filter(|&(_, &n)| n > index).map(|(i, _)| i));
        if f.kind == FIELD_NUMBER {
            let numbers = read_plain(dec, owners.len(), table)?;
            for (&i, &v) in owners.iter().zip(&numbers) {
                text.clear();
                bline::write_padded(&mut text, v, f.width);
                if text.len() != f.width {
                    return Err(DecodeError::Corrupt);
                }
                let at = tails[i].start + ends[index];
                buf[at..at + f.width].copy_from_slice(&text);
            }
        } else {
            for &i in &owners {
                if f.width > raw.len() - raw_offset {
                    return Err(DecodeError::Corrupt);
                }
                let at = tails[i].start + ends[index];
                buf[at..at + f.width].copy_from_slice(&raw[raw_offset..raw_offset + f.width]);
                raw_offset += f.width;
            }
        }
    }
    Ok((buf, tails))
}

/// Field widths such that every tail is exactly its first few fields, or `None` if there is none.
fn tail_layout(others: &[&[u8]], fixes: &[Fix]) -> Option<Vec<usize>> {
    let longest = fixes.iter().map(|f| f.tail.len()).max().unwrap_or(0);

    let mut candidates: Vec<Vec<usize>> = Vec::new();
    if let Some(declared) = i_record_widths(others) {
        let sum: usize = declared.iter().sum();
        if longest > sum {
            // Some loggers write more than their I-record declares: one extra field for the rest.
            let mut extended = declared.clone();
            extended.push(longest - sum);
            candidates.push(declared);
            candidates.push(extended);
        } else {
            candidates.push(declared);
        }
    }
    candidates.push(if longest > 0 { vec![longest] } else { Vec::new() });

    candidates.into_iter().find(|widths| fixes.iter().all(|f| field_count(widths, f.tail.len()).is_some()))
}

/// How many whole fields make up `len` characters, or `None` if `len` ends inside a field.
fn field_count(widths: &[usize], len: usize) -> Option<usize> {
    let mut end = 0;
    for (i, w) in widths.iter().enumerate() {
        if end == len {
            return Some(i);
        }
        end += w;
    }
    (end == len).then_some(widths.len())
}

/// Widths of the extension fields declared by the I-record, or `None`.
fn i_record_widths(others: &[&[u8]]) -> Option<Vec<usize>> {
    let line = others.iter().find(|line| line.first() == Some(&b'I'))?;

    let mut widths = Vec::new();
    let field_count = py_int(slice(line, 1, 3))?;
    let mut expected_start = bline::TAIL_START as i64 + 1; // the I-record counts bytes from 1
    let mut k = 0;
    while (k as i64) < field_count {
        let field = slice(line, 3 + 7 * k, 10 + 7 * k);
        let start = py_int(slice(field, 0, 2))?;
        let end = py_int(slice(field, 2, 4))?;
        if start != expected_start || end < start {
            return None;
        }
        widths.push((end - start + 1) as usize);
        expected_start = end + 1;
        k += 1;
    }
    Some(widths)
}

/// Fills `numbers` with the values as numbers, if every one of them comes back identical once formatted.
fn number_field<'a>(values: impl Iterator<Item = &'a [u8]>, width: usize, numbers: &mut Vec<i64>) -> bool {
    numbers.clear();
    if width > MAX_NUMBER_WIDTH {
        return false;
    }
    let mut text: Vec<u8> = Vec::with_capacity(32);
    for v in values {
        let Some(n) = py_int(v) else { return false };
        text.clear();
        bline::write_padded(&mut text, n, width);
        if text != v {
            return false;
        }
        numbers.push(n);
    }
    true
}

/// `s[start..end]`, clamped to the string like a Python slice.
fn slice(s: &[u8], start: usize, end: usize) -> &[u8] {
    &s[start.min(s.len())..end.min(s.len())]
}

/// Python's int() on a latin-1 string (surrounding spaces, a sign, "_" between digits), so the
/// encoder picks the same layout as the reference implementation.
fn py_int(text: &[u8]) -> Option<i64> {
    const SPACES: &[u8] = b" \t\n\r\x0b\x0c\x1c\x1d\x1e\x1f\x85\xa0";
    let mut s = text;
    while let [first, rest @ ..] = s
        && SPACES.contains(first)
    {
        s = rest;
    }
    while let [rest @ .., last] = s
        && SPACES.contains(last)
    {
        s = rest;
    }
    let mut negative = false;
    if let [sign @ (b'+' | b'-'), rest @ ..] = s {
        negative = *sign == b'-';
        s = rest;
    }
    let mut value: i64 = 0;
    let mut after_digit = false;
    for &c in s {
        if c.is_ascii_digit() {
            value = value.checked_mul(10)?.checked_add(i64::from(c - b'0'))?;
            after_digit = true;
        } else if c == b'_' && after_digit {
            after_digit = false;
        } else {
            return None;
        }
    }
    after_digit.then_some(if negative { -value } else { value })
}

#[cfg(test)]
mod tests;
