#[derive(Clone, Copy)]
enum ByteOrder {
    Little,
    Big,
}

impl ByteOrder {
    fn u16(self, bytes: &[u8], offset: usize) -> Option<u16> {
        let value = bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
        Some(match self {
            Self::Little => u16::from_le_bytes(value),
            Self::Big => u16::from_be_bytes(value),
        })
    }

    fn u32(self, bytes: &[u8], offset: usize) -> Option<u32> {
        let value = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
        Some(match self {
            Self::Little => u32::from_le_bytes(value),
            Self::Big => u32::from_be_bytes(value),
        })
    }
}

struct Ifd {
    lens: Option<String>,
    next: Option<usize>,
}

fn read_ifd(raw: &[u8], order: ByteOrder, offset: usize) -> Option<Ifd> {
    let entries = usize::from(order.u16(raw, offset)?);
    if entries > 64 || offset < 8 {
        return None;
    }
    let start = offset.checked_add(2)?;
    let end = start.checked_add(entries.checked_mul(12)?)?;
    let mut lens = None;
    let mut child = None;
    for entry in raw.get(start..end)?.as_chunks::<12>().0 {
        let tag = order.u16(entry, 0)?;
        let kind = order.u16(entry, 2)?;
        let count = usize::try_from(order.u32(entry, 4)?).ok()?;
        match (tag, kind, count) {
            (0x8769, 4, 1) => child = Some(usize::try_from(order.u32(entry, 8)?).ok()?),
            (0xa434, 2, 1..=256) => {
                let value = if count <= 4 {
                    entry.get(8..8 + count)?
                } else {
                    let at = usize::try_from(order.u32(entry, 8)?).ok()?;
                    raw.get(at..at.checked_add(count)?)?
                };
                let text = std::str::from_utf8(value).ok()?.trim_matches('\0').trim();
                if !text.is_empty() {
                    lens = Some(text.to_owned());
                }
            }
            _ => {}
        }
    }
    let next = usize::try_from(order.u32(raw, end)?).ok()?;
    // A normal EXIF sub-IFD is preferred over a separate thumbnail IFD.
    Some(Ifd {
        lens,
        next: child.or((next != 0).then_some(next)),
    })
}

pub(crate) fn lens_model(raw: &[u8]) -> Option<String> {
    let raw = raw.strip_prefix(b"Exif\0\0").unwrap_or(raw);
    let order = match raw.get(..2)? {
        b"II" => ByteOrder::Little,
        b"MM" => ByteOrder::Big,
        _ => return None,
    };
    if order.u16(raw, 2)? != 42 {
        return None;
    }
    let first = usize::try_from(order.u32(raw, 4)?).ok()?;
    let ifd = read_ifd(raw, order, first)?;
    let Some(next) = ifd.next else {
        return ifd.lens;
    };
    if next == first {
        return None;
    }
    let child = read_ifd(raw, order, next)?;
    if child.next.is_some() {
        return None;
    }
    child.lens.or(ifd.lens)
}

pub(crate) fn is_front_lens(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("front") || model.contains("selfie")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(little: bool) -> Vec<u8> {
        let bytes = if little {
            [
                b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x34, 0xa4, 2, 0, 6, 0, 0, 0, 26, 0, 0, 0, 0,
                0, 0, 0,
            ]
        } else {
            [
                b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0xa4, 0x34, 0, 2, 0, 0, 0, 6, 0, 0, 0, 26, 0,
                0, 0, 0,
            ]
        };
        [bytes.as_slice(), b"front\0"].concat()
    }

    #[test]
    fn lens_model_is_read_from_both_byte_orders() {
        for little in [true, false] {
            assert_eq!(lens_model(&example(little)).as_deref(), Some("front"));
        }
    }

    #[test]
    fn truncated_or_cyclic_ifds_are_rejected() {
        let mut raw = example(true);
        assert_eq!(lens_model(raw.get(..30).unwrap_or_default()), None);
        if let Some(next) = raw.get_mut(22) {
            *next = 8;
        }
        assert_eq!(lens_model(&raw), None);
    }

    #[test]
    fn front_lens_matches_the_app() {
        assert!(is_front_lens("iPhone FRONT camera"));
        assert!(is_front_lens("SELFIE"));
        assert!(!is_front_lens("rear camera"));
    }
}
