//! Inspect bounded container headers without decoding or executing media.
//! Never infer an audio-only format from an extension or a substring inside
//! compressed data. Parsing has a fixed depth and always consumes input.

pub(super) fn mp3(mut data: &[u8]) -> bool {
    if data.starts_with(b"ID3") {
        let Some(header) = data.get(..10) else {
            return false;
        };
        if !(2..=4).contains(&header[3]) || header[6..].iter().any(|byte| byte & 0x80 != 0) {
            return false;
        }
        let size = header[6..]
            .iter()
            .fold(0_usize, |n, b| (n << 7) | usize::from(*b));
        let footer = usize::from(header[3] == 4 && header[5] & 0x10 != 0) * 10;
        let Some(after) = data.get(10 + size + footer..) else {
            return false;
        };
        data = after;
    }
    // MPEG layer III, real bitrate and sampling frequency.
    data.len() > 4
        && data[0] == 0xff
        && data[1] & 0xe6 == 0xe2
        && data[1] & 0x18 != 0x08
        && !matches!(data[2] >> 4, 0 | 15)
        && data[2] & 0x0c != 0x0c
}

pub(super) fn ogg(mut data: &[u8]) -> bool {
    let mut streams = 0;
    while !data.is_empty() {
        if data.len() < 27 || !data.starts_with(b"OggS\0") {
            return false;
        }
        let start = 27 + usize::from(data[26]);
        let Some(lacing) = data.get(27..start) else {
            return false;
        };
        let size: usize = lacing.iter().copied().map(usize::from).sum();
        let Some(packet) = data.get(start..start + size) else {
            return false;
        };
        if data[5] & 2 != 0 {
            if ![
                b"OpusHead".as_slice(),
                b"\x01vorbis",
                b"\x7fFLAC",
                b"Speex   ",
            ]
            .iter()
            .any(|head| packet.starts_with(head))
            {
                return false;
            }
            streams += 1;
        } else if streams == 0 {
            return false;
        }
        data = &data[start + size..];
    }
    streams != 0
}

// An ISO-BMFF box length includes the header. An extended size is a
// big-endian u64 and a zero size occupies all remaining bytes.
fn atom<'a>(input: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let header = input.get(..8)?;
    let kind = &header[4..];
    let (start, end) = match u32::from_be_bytes(header[..4].try_into().ok()?) {
        0 => (8, input.len()),
        1 => (
            16,
            usize::try_from(u64::from_be_bytes(input.get(8..16)?.try_into().ok()?)).ok()?,
        ),
        n => (8, n as usize),
    };
    let value = input.get(start..end)?;
    *input = &input[end..];
    Some((kind, value))
}

fn member<'a>(mut atoms: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    while !atoms.is_empty() {
        let (kind, value) = atom(&mut atoms)?;
        if kind == key {
            return Some(value);
        }
    }
    None
}

/// An M4V suffix can also mean a raw elementary stream. Require a known
/// MPEG-4 video or generic major brand and reject conflicting audio, still
/// image and QuickTime brands before inspecting the actual tracks.
pub(super) fn mp4_video(input: &[u8]) -> bool {
    let mut remaining = input;
    let Some((b"ftyp", brands)) = atom(&mut remaining) else {
        return false;
    };
    brands.len() >= 8
        && brands.len().is_multiple_of(4)
        && matches!(
            &brands[..4],
            b"M4V "
                | b"M4VH"
                | b"M4VP"
                | b"mp41"
                | b"mp42"
                | b"avc1"
                | b"isom"
                | b"iso2"
                | b"iso3"
                | b"iso4"
                | b"iso5"
                | b"iso6"
                | b"dash"
                | b"MSNV"
                | b"msnv"
        )
        && !brands[8..].chunks_exact(4).any(|brand| {
            matches!(
                brand,
                b"qt  "
                    | b"M4A "
                    | b"M4B "
                    | b"M4P "
                    | b"F4A "
                    | b"F4B "
                    | b"avif"
                    | b"heic"
                    | b"mif1"
            )
        })
        && iso(input) == Some("video/mp4")
}

pub(super) fn iso(mut input: &[u8]) -> Option<&'static str> {
    let mut qt = None;
    let mut samples = false;
    let mut audio = false;
    let mut video = false;
    while !input.is_empty() {
        let (kind, mut payload) = atom(&mut input)?;
        match kind {
            b"ftyp" if qt.is_none() && payload.len() >= 8 => {
                qt = Some(payload.starts_with(b"qt  "));
            }
            b"ftyp" => return None,
            b"mdat" => samples |= !payload.is_empty(),
            b"moov" => {
                while !payload.is_empty() {
                    let (kind, track) = atom(&mut payload)?;
                    if kind == b"trak" {
                        let media = member(track, b"mdia")?;
                        let handler = member(media, b"hdlr")?.get(8..12)?;
                        audio |= handler == b"soun";
                        video |= handler == b"vide";
                    }
                }
            }
            _ => {}
        }
    }
    if !samples {
        return None;
    }
    match (qt?, audio, video) {
        (true, _, true) => Some("video/quicktime"),
        (false, _, true) => Some("video/mp4"),
        (false, true, false) => Some("audio/mp4"),
        _ => None,
    }
}

// A variable-length EBML integer has a width marker in its first byte.
// Keep the marker for element IDs and strip it for lengths.
fn number(input: &mut &[u8], id: bool) -> Option<u64> {
    let first = *input.first()?;
    let width = first.leading_zeros() as usize + 1;
    if width > if id { 4 } else { 8 } {
        return None;
    }
    let bytes = input.get(..width)?;
    *input = &input[width..];
    let value = bytes.iter().fold(0_u64, |n, b| (n << 8) | u64::from(*b));
    Some(if id {
        value
    } else {
        value & ((1 << (width * 7)) - 1)
    })
}

fn element<'a>(input: &mut &'a [u8]) -> Option<(u64, &'a [u8])> {
    let id = number(input, true)?;
    let start = input.len();
    let size = number(input, false)?;
    let unknown = (1_u64 << (7 * (start - input.len()))) - 1;
    let end = if size == unknown && matches!(id, 0x18538067 | 0x1f43b675) {
        input.len()
    } else {
        usize::try_from(size).ok()?
    };
    let content = input.get(..end)?;
    *input = &input[end..];
    Some((id, content))
}

fn entry(mut input: &[u8], key: u64) -> Option<&[u8]> {
    while !input.is_empty() {
        let (id, content) = element(&mut input)?;
        if id == key {
            return Some(content);
        }
    }
    None
}

pub(super) fn webm(mut input: &[u8]) -> Option<&'static str> {
    let (0x1a45dfa3, header) = element(&mut input)? else {
        return None;
    };
    if entry(header, 0x4282)? != b"webm" {
        return None;
    }
    let mut segment = entry(input, 0x18538067)?;
    let mut audio = false;
    let mut video = false;
    let mut samples = false;
    while !segment.is_empty() {
        let (id, mut payload) = element(&mut segment)?;
        match id {
            0x1654ae6b => {
                while !payload.is_empty() {
                    let (kind, track) = element(&mut payload)?;
                    if kind == 0xae {
                        let track_type = entry(track, 0x83)?;
                        if track_type.is_empty() || track_type.len() > 8 {
                            return None;
                        }
                        match track_type
                            .iter()
                            .fold(0_u64, |n, b| (n << 8) | u64::from(*b))
                        {
                            1 => video = true,
                            2 => audio = true,
                            0x11 => {}
                            _ => return None,
                        }
                    }
                }
            }
            0x1f43b675 => samples |= !payload.is_empty(),
            _ => {}
        }
    }
    match (samples, video, audio) {
        (true, true, _) => Some("video/webm"),
        (true, false, true) => Some("audio/webm"),
        _ => None,
    }
}
