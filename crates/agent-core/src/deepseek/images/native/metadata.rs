//! Geometry of encoded images already admitted by the original attachment store.
//! Unrecognized containers and orientation/profile metadata stay with the original decoder.

pub(super) fn probe(data: &[u8]) -> Option<(&'static str, u64, u64)> {
    probe_image(data, false)
}

pub(super) fn probe_for_admission(data: &[u8]) -> Option<(&'static str, u64, u64)> {
    probe_image(data, true)
}

fn probe_image(data: &[u8], full: bool) -> Option<(&'static str, u64, u64)> {
    let (media, size) = if let Some(chunks) = data.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        ("image/png", png(chunks)?)
    } else if let Some(markers) = data.strip_prefix(b"\xff\xd8") {
        ("image/jpeg", jpeg(markers, full)?)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        ("image/webp", webp(data)?)
    } else {
        return None;
    };
    (size.0 != 0 && size.1 != 0).then_some((media, size.0.into(), size.1.into()))
}

fn be_u32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn le_u32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn png(mut chunks: &[u8]) -> Option<(u32, u32)> {
    let mut size = None;
    let mut pixels = false;
    while !chunks.is_empty() {
        let length = be_u32(chunks.get(..4)?)? as usize;
        let kind = chunks.get(4..8)?;
        let data = chunks.get(8..8 + length)?;
        chunks = chunks.get(12 + length..)?; // Payload plus CRC.
        match kind {
            b"IHDR"
                if size.is_none()
                    && data.len() == 13
                    && data[8] == 8
                    && matches!(data[9], 2 | 6)
                    && data[10..12] == [0, 0]
                    && data[12] <= 1 =>
            {
                size = Some((be_u32(&data[..4])?, be_u32(&data[4..8])?));
            }
            b"IDAT" if size.is_some() => pixels = true,
            b"IEND" if pixels && data.is_empty() && chunks.is_empty() => return size,
            b"sRGB" | b"gAMA" | b"cHRM" | b"pHYs" | b"bKGD" | b"sBIT" | b"PLTE" | b"tRNS"
                if size.is_some() => {}
            _ => return None,
        }
    }
    None
}

fn jpeg(mut markers: &[u8], full: bool) -> Option<(u32, u32)> {
    if !markers.ends_with(b"\xff\xd9") {
        return None;
    }
    let mut size = None;
    let mut scan = false;
    let mut seen_scan = false;
    loop {
        if scan {
            markers = &markers[memchr::memchr(0xff, markers)?..];
        }
        if markers.first() != Some(&0xff) {
            return None;
        }
        let marker_at = markers.iter().position(|byte| *byte != 0xff)?;
        let marker = markers[marker_at];
        let rest = &markers[marker_at + 1..];
        if scan && matches!(marker, 0x00 | 0xd0..=0xd7) {
            markers = rest;
            continue;
        }
        if marker == 0xd9 {
            return (seen_scan && rest.is_empty()).then_some(size).flatten();
        }
        scan = false;
        let length = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
        let segment = rest.get(2..length)?;
        match marker {
            0xc0..=0xc2
                if size.is_none() && segment.len() == 15 && segment[0] == 8 && segment[5] == 3 =>
            {
                let height = u16::from_be_bytes(segment[1..3].try_into().ok()?);
                let width = u16::from_be_bytes(segment[3..5].try_into().ok()?);
                size = Some((width.into(), height.into()));
            }
            0xda if !full => return size,
            0xda if size.is_some() => {
                scan = true;
                seen_scan = true;
            }
            0xc4 | 0xdb | 0xdd => (),
            0xe0 if !seen_scan && segment.starts_with(b"JFIF\0") => (),
            0xee if !seen_scan && segment.starts_with(b"Adobe") => (),
            _ => return None,
        }
        markers = &rest[length..];
    }
}

fn webp(data: &[u8]) -> Option<(u32, u32)> {
    if le_u32(data.get(4..8)?)? as usize + 8 != data.len() {
        return None;
    }
    let mut chunks = &data[12..];
    let mut size = None;
    let mut canvas = None;
    while !chunks.is_empty() {
        let kind = chunks.get(..4)?;
        let length = le_u32(chunks.get(4..8)?)? as usize;
        let data = chunks.get(8..8 + length)?;
        chunks = chunks.get(8 + length + (length & 1)..)?;
        match kind {
            b"VP8X"
                if size.is_none()
                    && canvas.is_none()
                    && length == 10
                    && data[0] & !0x10 == 0
                    && data[1..4] == [0, 0, 0] =>
            {
                let width = u32::from_le_bytes([data[4], data[5], data[6], 0]) + 1;
                let height = u32::from_le_bytes([data[7], data[8], data[9], 0]) + 1;
                canvas = Some((width, height));
            }
            b"ALPH" if canvas.is_some() && size.is_none() => (),
            b"VP8 "
                if size.is_none()
                    && length > 10
                    && data[0] & 1 == 0
                    && data[3..6] == [0x9d, 0x01, 0x2a] =>
            {
                let width = u16::from_le_bytes(data[6..8].try_into().ok()?) & 0x3fff;
                let height = u16::from_le_bytes(data[8..10].try_into().ok()?) & 0x3fff;
                size = Some((width.into(), height.into()));
            }
            b"VP8L" if size.is_none() && length > 5 && data[0] == 0x2f => {
                let word = le_u32(&data[1..5])?;
                if word >> 29 != 0 {
                    return None;
                }
                size = Some(((word & 0x3fff) + 1, ((word >> 14) & 0x3fff) + 1));
            }
            _ => return None,
        }
    }
    size.filter(|size| canvas.is_none_or(|canvas| *size == canvas))
}
