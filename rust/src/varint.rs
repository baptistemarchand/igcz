//! Whole numbers in as few bytes as possible: zigzag folds the sign in (0, -1, 1, -2, 2... become
//! 0, 1, 2, 3, 4...), then 7 bits per byte with the high bit meaning "more bytes follow".

/// Truncated or damaged input.
#[derive(Debug, PartialEq, Eq)]
pub struct Corrupt;

pub fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

pub fn unzigzag(z: u64) -> i64 {
    ((z >> 1) as i64) ^ -((z & 1) as i64)
}

pub fn write(out: &mut Vec<u8>, n: i64) {
    let mut x = zigzag(n);
    while x >= 0x80 {
        out.push(x as u8 | 0x80);
        x >>= 7;
    }
    out.push(x as u8);
}

/// Reads numbers written by `write` from a byte slice.
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn num(&mut self) -> Result<i64, Corrupt> {
        let mut x: u64 = 0;
        let mut shift = 0;
        loop {
            if self.pos >= self.data.len() || shift >= 64 {
                return Err(Corrupt);
            }
            let byte = self.data[self.pos];
            self.pos += 1;
            x |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Ok(unzigzag(x));
            }
            shift += 7;
        }
    }

    /// A number that must fit in a count or a length.
    pub fn size(&mut self) -> Result<usize, Corrupt> {
        usize::try_from(self.num()?).map_err(|_| Corrupt)
    }

    pub fn bytes(&mut self, size: usize) -> Result<&'a [u8], Corrupt> {
        if size > self.data.len() - self.pos {
            return Err(Corrupt);
        }
        let bytes = &self.data[self.pos..self.pos + size];
        self.pos += size;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let cases = [0, 1, -1, 63, -64, 64, -65, 127, 128, 1_000_000_000, -1_000_000_000, i64::MAX, i64::MIN];
        for n in cases {
            let mut out = Vec::new();
            write(&mut out, n);
            let mut r = Reader { data: &out, pos: 0 };
            assert_eq!(r.num(), Ok(n));
            assert_eq!(r.pos, out.len());
        }
    }

    #[test]
    fn small_numbers_take_one_byte() {
        for n in -64..64 {
            let mut out = Vec::new();
            write(&mut out, n);
            assert_eq!(out.len(), 1);
        }
    }

    #[test]
    fn truncated_input_is_an_error() {
        let mut r = Reader { data: &[0x80], pos: 0 };
        assert_eq!(r.num(), Err(Corrupt));
    }
}
