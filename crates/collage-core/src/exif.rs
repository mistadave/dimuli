//! The one EXIF value the platform readers cannot supply: the lens name, which says whether a photo was
//! taken with the front camera (`android.media.ExifInterface` does not know the tag `LensModel`).
//!
//! All offsets and lengths come from the file and are not trusted: every access is checked, and only the
//! first IFD and the EXIF IFD it points to are read, so no file can cause a loop.

/// How many bytes from the start of an image file [`front_camera`] needs at most.
pub const EXIF_HEAD_BYTES: usize = 128 * 1024;

/// Whether the lens name in `head` names the front camera or the back camera.
///
/// `head` is the start of a JPEG, PNG or HEIC file (at most [`EXIF_HEAD_BYTES`] are needed) or an EXIF
/// block on its own. A name with "front" or "selfie" gives `Some(true)`, else one with "back" or "rear"
/// gives `Some(false)`, ignoring ASCII case. `None` means unknown: any other name (it does not say which
/// way the camera points), no EXIF, no lens name, or damaged or cut off data.
pub fn front_camera(head: &[u8]) -> Option<bool> {
    let tiff = Tiff::new(locate_tiff(head)?)?;
    let first = tiff.u32(4)?;
    let (mut lens, child) = tiff.read_ifd(usize::try_from(first).ok()?)?;
    if let Some((from_child, _)) = child.and_then(|offset| tiff.read_ifd(offset)) {
        lens = from_child.or(lens);
    }
    let name = lens?.split(|&byte| byte == 0).next()?.trim_ascii();
    let contains = |word: &[u8]| {
        name.windows(word.len())
            .any(|part| part.eq_ignore_ascii_case(word))
    };
    if contains(b"front") || contains(b"selfie") {
        Some(true)
    } else {
        (contains(b"back") || contains(b"rear")).then_some(false)
    }
}

/// The TIFF block that holds the EXIF data, from its byte order mark on.
fn locate_tiff(head: &[u8]) -> Option<&[u8]> {
    if starts_tiff(head) {
        Some(head)
    } else if head.starts_with(b"\xff\xd8") {
        jpeg_exif(head)
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        png_exif(head)
    } else {
        // HEIC keeps the block as an item somewhere in the file; an `Exif` marker introduces it.
        head.windows(EXIF_MARKER.len() + 2)
            .position(|part| {
                part.strip_prefix(EXIF_MARKER)
                    .is_some_and(|order| order == b"II" || order == b"MM")
            })
            .and_then(|at| head.get(at + EXIF_MARKER.len()..))
    }
}

const EXIF_MARKER: &[u8] = b"Exif\0\0";

fn starts_tiff(bytes: &[u8]) -> bool {
    bytes.starts_with(b"II") || bytes.starts_with(b"MM")
}

/// The payload of the APP1 Exif segment; a cut off segment yields what is there.
fn jpeg_exif(head: &[u8]) -> Option<&[u8]> {
    let mut at: usize = 2;
    loop {
        if *head.get(at)? != 0xff {
            return None;
        }
        let marker = *head.get(at.checked_add(1)?)?;
        match marker {
            // Fill byte before a marker.
            0xff => at = at.checked_add(1)?,
            // Markers without a length.
            0x01 | 0xd0..=0xd7 => at = at.checked_add(2)?,
            // Image data or end of image: no EXIF follows.
            0xd9 | 0xda => return None,
            _ => {
                let length = head.get(at.checked_add(2)?..at.checked_add(4)?)?;
                let length = usize::from(u16::from_be_bytes(length.try_into().ok()?));
                if length < 2 {
                    return None;
                }
                let end = at.checked_add(2)?.checked_add(length)?;
                let payload = head.get(at.checked_add(4)?..end.min(head.len()))?;
                if marker == 0xe1
                    && let Some(tiff) = payload.strip_prefix(EXIF_MARKER)
                {
                    return Some(tiff);
                }
                at = end;
            }
        }
    }
}

/// The data of the PNG `eXIf` chunk.
fn png_exif(head: &[u8]) -> Option<&[u8]> {
    let mut at: usize = 8;
    loop {
        let data_at = at.checked_add(8)?;
        let (length, name) = head.get(at..data_at)?.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        let end = data_at.checked_add(length)?;
        match name {
            b"eXIf" => return head.get(data_at..end.min(head.len())),
            b"IEND" => return None,
            // Skip the data and its checksum.
            _ => at = end.checked_add(4)?,
        }
    }
}

/// More entries than any camera writes; bounds the work for a damaged count.
const MAX_IFD_ENTRIES: u16 = 512;
/// Longest lens name that is looked at.
const MAX_LENS_BYTES: usize = 256;

/// A TIFF block with its byte order.
struct Tiff<'a> {
    raw: &'a [u8],
    little: bool,
}

impl<'a> Tiff<'a> {
    fn new(raw: &'a [u8]) -> Option<Self> {
        let little = match raw.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff = Self { raw, little };
        (tiff.u16(2)? == 42).then_some(tiff)
    }

    fn bytes<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.raw.get(at..at.checked_add(N)?)?.try_into().ok()
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.bytes(at)?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.bytes(at)?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// The lens name bytes and the offset of the EXIF IFD, as far as the IFD at `offset` has them.
    fn read_ifd(&self, offset: usize) -> Option<(Option<&'a [u8]>, Option<usize>)> {
        // The first eight bytes are the header.
        if offset < 8 {
            return None;
        }
        let entries = self.u16(offset)?;
        if entries > MAX_IFD_ENTRIES {
            return None;
        }
        let mut lens = None;
        let mut child = None;
        let mut at = offset.checked_add(2)?;
        for _ in 0..entries {
            let next = at.checked_add(12)?;
            if next > self.raw.len() {
                break;
            }
            let tag = self.u16(at)?;
            let kind = self.u16(at + 2)?;
            let count = usize::try_from(self.u32(at + 4)?).ok()?;
            match (tag, kind, count) {
                (0x8769, 4, 1) => child = usize::try_from(self.u32(at + 8)?).ok(),
                (0xa434, 2, 1..=MAX_LENS_BYTES) => {
                    // Up to four bytes are stored in the entry itself.
                    let start = if count <= 4 {
                        Some(at + 8)
                    } else {
                        usize::try_from(self.u32(at + 8)?).ok()
                    };
                    lens = start.and_then(|start| self.raw.get(start..start.checked_add(count)?));
                }
                _ => {}
            }
            at = next;
        }
        Some((lens, child))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENS_TAG: u16 = 0xa434;
    const EXIF_IFD_TAG: u16 = 0x8769;

    fn u16_bytes(little: bool, value: u16) -> [u8; 2] {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    fn u32_bytes(little: bool, value: u32) -> [u8; 4] {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    fn entry(little: bool, tag: u16, kind: u16, count: u32, value: [u8; 4]) -> Vec<u8> {
        [
            u16_bytes(little, tag).as_slice(),
            &u16_bytes(little, kind),
            &u32_bytes(little, count),
            &value,
        ]
        .concat()
    }

    /// TIFF block: IFD0 (at 8) points to the EXIF IFD (at 26), which holds `tag` with the text `lens`
    /// (at 44).
    fn tiff_with(little: bool, tag: u16, lens: &str) -> Vec<u8> {
        let count = u32::try_from(lens.len()).unwrap() + 1;
        let mut raw = if little {
            b"II".to_vec()
        } else {
            b"MM".to_vec()
        };
        raw.extend(u16_bytes(little, 42));
        raw.extend(u32_bytes(little, 8));
        raw.extend(u16_bytes(little, 1));
        raw.extend(entry(little, EXIF_IFD_TAG, 4, 1, u32_bytes(little, 26)));
        raw.extend(u32_bytes(little, 0));
        raw.extend(u16_bytes(little, 1));
        // Up to four bytes are stored in the entry itself.
        let mut value = [0; 4];
        let inline = lens.len() < value.len();
        if inline {
            value[..lens.len()].copy_from_slice(lens.as_bytes());
        } else {
            value = u32_bytes(little, 44);
        }
        raw.extend(entry(little, tag, 2, count, value));
        raw.extend(u32_bytes(little, 0));
        if !inline {
            raw.extend(lens.as_bytes());
            raw.push(0);
        }
        raw
    }

    fn tiff(little: bool, lens: &str) -> Vec<u8> {
        tiff_with(little, LENS_TAG, lens)
    }

    fn jpeg(tiff: &[u8]) -> Vec<u8> {
        let length = u16::try_from(tiff.len() + 8).unwrap();
        [
            // SOI, an APP0 segment, then APP1 and the start of the scan.
            &[0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xe1][..],
            &length.to_be_bytes(),
            b"Exif\0\0",
            tiff,
            &[0xff, 0xda, 0, 2],
        ]
        .concat()
    }

    fn png(tiff: &[u8]) -> Vec<u8> {
        let chunk = |name: &[u8], data: &[u8]| {
            let length = u32::try_from(data.len()).unwrap();
            [&length.to_be_bytes()[..], name, data, &[0; 4]].concat()
        };
        [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            chunk(b"IHDR", &[0; 13]),
            chunk(b"eXIf", tiff),
            chunk(b"IEND", &[]),
        ]
        .concat()
    }

    fn heic(tiff: &[u8]) -> Vec<u8> {
        [
            b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".as_slice(),
            &[0, 0, 0, 6],
            b"Exif\0\0",
            tiff,
        ]
        .concat()
    }

    #[test]
    fn front_lens_is_found_in_both_byte_orders_and_all_containers() {
        for little in [true, false] {
            let raw = tiff(little, "OnePlus 9 Pro front camera 3.74mm f/2.5");
            let prefixed = [b"Exif\0\0".as_slice(), &raw].concat();
            for file in [raw.clone(), prefixed, jpeg(&raw), png(&raw), heic(&raw)] {
                assert_eq!(front_camera(&file), Some(true));
            }
        }
    }

    #[test]
    fn lens_name_decides_between_front_back_and_unknown() {
        for (lens, expected) in [
            ("iPhone FRONT camera", Some(true)),
            ("SELFIE", Some(true)),
            ("Front Camera", Some(true)),
            ("Pixel back camera 6.81mm", Some(false)),
            ("BACK", Some(false)),
            ("Rear Wide Camera", Some(false)),
            ("abc", None),
            ("EF50mm f/1.8 STM", None),
            ("   ", None),
            ("", None),
        ] {
            assert_eq!(front_camera(&tiff(true, lens)), expected, "{lens}");
        }
    }

    #[test]
    fn lens_name_in_the_first_ifd_is_read() {
        let mut raw = b"II\x2a\0\x08\0\0\0\x01\0".to_vec();
        raw.extend(entry(true, LENS_TAG, 2, 6, u32_bytes(true, 26)));
        raw.extend([0; 4]);
        raw.extend(b"front\0");
        assert_eq!(front_camera(&raw), Some(true));
    }

    #[test]
    fn missing_lens_tag_means_unknown() {
        // 0x010f is Make: a manufacturer name says nothing about the camera.
        assert_eq!(front_camera(&jpeg(&tiff_with(true, 0x010f, "front"))), None);
        for file in [&b""[..], b"\xff\xd8\xff\xd9", b"\x89PNG\r\n\x1a\n", b"II"] {
            assert_eq!(front_camera(file), None);
        }
    }

    #[test]
    fn truncated_data_means_unknown() {
        for file in [tiff(true, "front"), tiff(false, "front")] {
            // Without the NUL the text is still whole.
            for length in 0..file.len() - 1 {
                assert_eq!(front_camera(file.get(..length).unwrap()), None);
            }
        }
        let file = jpeg(&tiff(true, "front"));
        for length in 0..file.len() {
            let _ = front_camera(file.get(..length).unwrap());
        }
    }

    #[test]
    fn damaged_offsets_lengths_and_cycles_are_rejected_without_panic() {
        let good = tiff(true, "front");
        // EXIF IFD pointer to itself, to IFD0 and far outside; huge entry and value counts.
        for (at, value) in [
            (18, 8),
            (18, u32::MAX),
            (4, u32::MAX),
            (32, u32::MAX),
            (36, u32::MAX),
        ] {
            let mut raw = good.clone();
            raw.get_mut(at..at + 4)
                .unwrap()
                .copy_from_slice(&u32::to_le_bytes(value));
            assert_eq!(front_camera(&raw), None, "offset {at} value {value}");
        }
        // Every single damaged byte, in every container: no panic.
        for file in [jpeg(&good), png(&good), heic(&good), good] {
            for at in 0..file.len() {
                for value in [0, 1, 0x7f, 0xff] {
                    let mut raw = file.clone();
                    *raw.get_mut(at).unwrap() = value;
                    let _ = front_camera(&raw);
                }
            }
        }
    }
}
