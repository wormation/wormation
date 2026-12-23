//! The part of BER that LDAP uses. Readers borrow from one bounded message and never recurse, so
//! the depth or the claimed length of a reply cannot exhaust the worker.
pub(super) const INTEGER: u8 = 0x02;
pub(super) const OCTETS: u8 = 0x04;
pub(super) const ENUMERATED: u8 = 0x0a;
pub(super) const BOOLEAN: u8 = 0x01;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;

#[derive(Debug)]
pub(super) struct Malformed;

pub(super) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let length = content.len();
    let mut out = Vec::with_capacity(length + 6);
    out.push(tag);
    if length < 128 {
        out.push(length as u8);
    } else {
        let bytes = (length as u32).to_be_bytes();
        let skip = bytes.iter().take_while(|byte| **byte == 0).count();
        out.push(0x80 | (4 - skip) as u8);
        out.extend(&bytes[skip..]);
    }
    out.extend(content);
    out
}

pub(super) fn sequence(tag: u8, parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(tag, &parts.concat())
}

/// A non-negative integer or enumeration.
pub(super) fn number(tag: u8, value: u32) -> Vec<u8> {
    let bytes = u64::from(value).to_be_bytes();
    // Keep one leading zero bit, so that the number stays positive.
    let skip = (0..7)
        .take_while(|&i| bytes[i] == 0 && bytes[i + 1] < 128)
        .count();
    tlv(tag, &bytes[skip..])
}

/// Splits a tag and length off `data`. `None` means that the header is incomplete.
pub(super) fn header(data: &[u8]) -> Result<Option<(u8, usize, usize)>, Malformed> {
    let (Some(&tag), Some(&first)) = (data.first(), data.get(1)) else {
        return Ok(None);
    };
    if tag & 0x1f == 0x1f {
        return Err(Malformed);
    }
    if first < 128 {
        return Ok(Some((tag, 2, first.into())));
    }
    let count = usize::from(first & 0x7f);
    if !(1..=4).contains(&count) {
        return Err(Malformed);
    }
    let Some(bytes) = data.get(2..2 + count) else {
        return Ok(None);
    };
    let length = bytes
        .iter()
        .fold(0, |sum, byte| sum << 8 | usize::from(*byte));
    Ok(Some((tag, 2 + count, length)))
}

#[derive(Clone, Copy)]
pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn next(&mut self) -> Result<(u8, &'a [u8]), Malformed> {
        let (tag, start, length) = header(self.0)?.ok_or(Malformed)?;
        let end = start.checked_add(length).ok_or(Malformed)?;
        let content = self.0.get(start..end).ok_or(Malformed)?;
        self.0 = &self.0[end..];
        Ok((tag, content))
    }

    pub fn expect(&mut self, expected: u8) -> Result<&'a [u8], Malformed> {
        let (tag, content) = self.next()?;
        if tag == expected {
            Ok(content)
        } else {
            Err(Malformed)
        }
    }

    pub fn open(&mut self, expected: u8) -> Result<Reader<'a>, Malformed> {
        self.expect(expected).map(Reader)
    }

    pub fn number(&mut self, expected: u8) -> Result<u32, Malformed> {
        let bytes = self.expect(expected)?;
        if bytes.is_empty() || bytes.len() > 5 || bytes[0] & 0x80 != 0 {
            return Err(Malformed);
        }
        let value = bytes
            .iter()
            .fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        value.try_into().map_err(|_| Malformed)
    }

    pub fn text(&mut self, expected: u8) -> Result<String, Malformed> {
        self.expect(expected)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_lengths_round_trip() {
        for value in [0, 1, 127, 128, 255, 256, 32_767, 32_768, 1 << 24, u32::MAX] {
            let data = number(INTEGER, value);
            assert_eq!(Reader(&data).number(INTEGER).unwrap(), value);
        }
        assert_eq!(number(INTEGER, 128), [2, 2, 0, 128]);
        for length in [0, 127, 128, 255, 256, 65_536] {
            let content = vec![7; length];
            let data = tlv(OCTETS, &content);
            assert_eq!(Reader(&data).expect(OCTETS).unwrap(), content);
        }
    }

    #[test]
    fn malformed_data_fails() {
        for data in [
            &[][..],
            &[4],
            &[4, 5, 1],
            &[4, 0x80, 0, 0],
            &[4, 0x85, 0, 0, 0, 0, 1, 1],
            &[4, 0x84, 0xff, 0xff, 0xff, 0xff, 1],
            &[0x1f, 1, 1],
        ] {
            assert!(Reader(data).next().is_err(), "{data:?}");
        }
        assert!(Reader(&[2, 1, 0xff]).number(INTEGER).is_err());
        assert!(Reader(&[2, 0]).number(INTEGER).is_err());
    }
}
