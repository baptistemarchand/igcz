//! Research helpers, behind the `research` feature: not part of the format.

use crate::bline::{self, Fix};
use crate::{EncodeError, Lines, Out, is_midnight_rollover, write_tail};

/// Name, values, and whether the guess is "same change as last time".
pub type Column = (&'static str, Vec<i64>, bool);
type Field = fn(&Fix) -> i64;

/// The number columns of a flight as `encode` hands them to the coder, with a name and whether
/// the guess is "same change as last time".
pub fn columns(igc: &[u8]) -> Result<Vec<Column>, EncodeError> {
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
    let tail_columns = write_tail(&mut Out(Vec::new()), &fixes, &others);
    let fields: [(&str, Field); 5] = [
        ("time", |f| f.time),
        ("lat", |f| f.lat),
        ("lng", |f| f.lng),
        ("pressure alt", |f| f.pressure_alt),
        ("gnss alt", |f| f.gnss_alt),
    ];
    let mut columns: Vec<_> =
        fields.into_iter().map(|(name, field)| (name, fixes.iter().map(field).collect(), true)).collect();
    columns.extend(tail_columns.into_iter().map(|c| ("tail", c, false)));
    columns.push(("positions", positions, false));
    Ok(columns)
}
