//! Walks a tar as it passes, to see that it has its end: Incus 7.0.2 ends the
//! reply of a failed export cleanly, so only the archive tells.

const BLOCK: usize = 512;
/// Of the records of a PAX header.
const MAX_PAX: usize = 1 << 20;

#[derive(Default)]
pub struct TarEnd {
    /// The part of a header that has come.
    header: Vec<u8>,
    /// Bytes of an entry's data, and its padding, still to come.
    left: u64,
    /// The records of a PAX header that is being read, and how long they are.
    pax: Option<(Vec<u8>, usize)>,
    /// What those records say is the size of the next entry.
    size: Option<u64>,
    ended: bool,
    /// Not a tar that this can follow: it never counts as whole.
    lost: bool,
}

impl TarEnd {
    pub fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() && !self.ended && !self.lost {
            if self.left > 0 {
                let n = self.left.min(bytes.len() as u64) as usize;
                if let Some((records, len)) = &mut self.pax {
                    let wanted = (*len - records.len()).min(n);
                    records.extend_from_slice(&bytes[..wanted]);
                }
                self.left -= n as u64;
                bytes = &bytes[n..];
                if self.left == 0
                    && let Some((records, _)) = self.pax.take()
                {
                    self.size = pax_size(&records);
                }
            } else {
                let n = (BLOCK - self.header.len()).min(bytes.len());
                self.header.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if self.header.len() == BLOCK {
                    self.entry();
                    self.header.clear();
                }
            }
        }
    }

    /// Whether a zero header was reached between entries.
    pub fn complete(&self) -> bool {
        self.ended && !self.lost
    }

    fn entry(&mut self) {
        if self.header.iter().all(|byte| *byte == 0) {
            self.ended = true;
            return;
        }
        let pax = self.header[156] == b'x';
        let own = number(&self.header[124..136]);
        let size = match pax {
            true => own,
            false => self.size.take().or(own),
        };
        let Some(padded) = size.and_then(|s| s.checked_next_multiple_of(BLOCK as u64)) else {
            self.lost = true;
            return;
        };
        self.left = padded;
        if pax {
            match size.map(|s| s as usize).filter(|s| *s <= MAX_PAX) {
                Some(len) => self.pax = Some((Vec::new(), len)),
                None => self.lost = true,
            }
        }
    }
}

/// A header's number: octal digits, or with the first bit set, base-256.
fn number(field: &[u8]) -> Option<u64> {
    if field[0] & 0x80 != 0 {
        let first = u64::from(field[0] & 0x7f);
        return field[1..].iter().try_fold(first, |n, byte| {
            n.checked_mul(256)?.checked_add(u64::from(*byte))
        });
    }
    let text = std::str::from_utf8(field).ok()?;
    let digits = text.trim_matches(|c| c == ' ' || c == '\0');
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

/// The `size` among PAX records, each `<length> <key>=<value>\n`.
fn pax_size(mut records: &[u8]) -> Option<u64> {
    let mut size = None;
    while let Some(space) = records.iter().position(|byte| *byte == b' ') {
        let len: usize = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..len)?;
        if let Some(value) = record.strip_prefix(b"size=") {
            size = std::str::from_utf8(value).ok()?.trim_end().parse().ok();
        }
        records = &records[len..];
    }
    size
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(size: [u8; 12], kind: u8) -> Vec<u8> {
        let mut header = vec![0; BLOCK];
        header[..4].copy_from_slice(b"name");
        header[124..136].copy_from_slice(&size);
        header[156] = kind;
        header
    }

    fn octal(size: usize) -> [u8; 12] {
        format!("{size:011o}\0").into_bytes().try_into().unwrap()
    }

    fn padded(data: &[u8]) -> Vec<u8> {
        let mut data = data.to_vec();
        data.resize(data.len().next_multiple_of(BLOCK), 0);
        data
    }

    fn entry(data: &[u8]) -> Vec<u8> {
        [header(octal(data.len()), b'0'), padded(data)].concat()
    }

    fn end() -> Vec<u8> {
        vec![0; 2 * BLOCK]
    }

    fn whole(tar: &[u8]) -> bool {
        let all: Vec<bool> = [1, 511, 4096]
            .iter()
            .map(|piece| {
                let mut walk = TarEnd::default();
                tar.chunks(*piece).for_each(|bytes| walk.feed(bytes));
                walk.complete()
            })
            .collect();
        assert!(all.iter().all(|w| *w == all[0]), "{all:?}");
        all[0]
    }

    #[test]
    fn only_a_whole_archive_has_its_end() {
        // Zeros in the data, more than a block of them.
        let data = [vec![1; 100], vec![0; 2000], vec![2; 100]].concat();
        let tar = [entry(&data), entry(b""), entry(b"x"), end()].concat();
        assert!(whole(&tar));
        let first = entry(&data).len();
        for (cut, what) in [
            (0, "nothing"),
            (100, "inside a header"),
            (BLOCK + 50, "inside data"),
            (BLOCK + 1536, "after zeros inside data"),
            (first, "right after an entry"),
        ] {
            assert!(!whole(&tar[..cut]), "{what}");
        }
    }

    #[test]
    fn large_sizes_are_followed() {
        let data = vec![0; 1500];
        let mut base = [0; 12];
        base[0] = 0x80;
        base[10..].copy_from_slice(&1500u16.to_be_bytes());
        let tar = [header(base, b'0'), padded(&data)].concat();
        assert!(!whole(&tar) && whole(&[tar, end()].concat()));
        // A PAX record says the size of the next entry, whose own says 0.
        let pax = b"13 size=1500\n";
        let tar = [
            header(octal(pax.len()), b'x'),
            padded(pax),
            header(octal(0), b'0'),
            padded(&data),
        ]
        .concat();
        assert!(!whole(&tar) && whole(&[tar, end()].concat()));
    }
}
