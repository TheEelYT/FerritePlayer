use std::io::{self, Cursor, Read};

use crate::{Error, Result, TrackTags};

pub(crate) const MAX_TAG_BLOCK: usize = 64 * 1024;
const MAX_TAG_CHARS: usize = 256;

pub(crate) fn display_text(value: &str) -> Option<String> {
    let clean: String = value
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(MAX_TAG_CHARS)
        .collect();
    let trimmed = clean.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn set_tag(target: &mut Option<String>, value: &str) {
    if target.is_none() {
        *target = display_text(value);
    }
}

pub(crate) fn id3_text(version: u8, flags: u8, mut data: &[u8]) -> TrackTags {
    let mut tags = TrackTags::default();
    // Only ordinary ID3v2.3/2.4 tags. Skip transformed containers and frames.
    if !matches!(version, 3 | 4) || flags & 0xe0 != 0 {
        return tags;
    }
    while let Some((header, tail)) = data.split_first_chunk::<10>() {
        if header[0] == 0 {
            break;
        }
        let bytes = [header[4], header[5], header[6], header[7]];
        let size = if version == 3 {
            u32::from_be_bytes(bytes)
        } else if bytes.iter().all(|&byte| byte < 128) {
            bytes
                .into_iter()
                .fold(0_u32, |value, byte| (value << 7) | u32::from(byte))
        } else {
            break;
        };
        let Some((value, rest)) = tail.split_at_checked(size as usize) else {
            break;
        };
        data = rest;
        if header[9] != 0 || value.len() > 4_096 {
            continue;
        }
        let target = match &header[..4] {
            b"TIT2" => &mut tags.title,
            b"TPE1" => &mut tags.artist,
            b"TALB" => &mut tags.album,
            _ => continue,
        };
        if target.is_none()
            && let Some(text) = id3_string(value)
        {
            set_tag(target, &text);
        }
    }
    tags
}

fn id3_string(bytes: &[u8]) -> Option<String> {
    let (&encoding, text) = bytes.split_first()?;
    let value = match encoding {
        0 => text.iter().map(|&byte| char::from(byte)).collect(),
        3 => std::str::from_utf8(text).ok()?.to_owned(),
        1 | 2 => {
            let (little_endian, text) = match (encoding, text) {
                (1, [0xff, 0xfe, rest @ ..]) => (true, rest),
                (1, [0xfe, 0xff, rest @ ..]) => (false, rest),
                (2, rest) => (false, rest),
                _ => return None,
            };
            let code_units = text
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&bytes| {
                    if little_endian {
                        u16::from_le_bytes(bytes)
                    } else {
                        u16::from_be_bytes(bytes)
                    }
                })
                .take_while(|&code| code != 0);
            char::decode_utf16(code_units)
                .collect::<std::result::Result<String, _>>()
                .ok()?
        }
        _ => return None,
    };
    Some(value.split('\0').next()?.to_owned())
}

pub(crate) type FlacInput<R> = io::Chain<Cursor<[u8; 42]>, R>;

pub(crate) fn flac_header<R: Read>(mut reader: R) -> Result<(FlacInput<R>, TrackTags)> {
    let mut prelude = [0; 42];
    reader.read_exact(&mut prelude).map_err(flac_read)?;
    if prelude[4] & 0x7f != 0 || prelude[5..8] != [0, 0, 34] {
        return Err(Error::Decode(
            "FLAC requires a 34-byte STREAMINFO block".into(),
        ));
    }
    let mut last = prelude[4] & 0x80 != 0;
    let mut tags = TrackTags::default();
    let mut seen_comments = false;
    while !last {
        let mut block = [0; 4];
        reader.read_exact(&mut block).map_err(flac_read)?;
        last = block[0] & 0x80 != 0;
        let kind = block[0] & 0x7f;
        let length = u32::from_be_bytes([0, block[1], block[2], block[3]]) as usize;
        if matches!(kind, 0 | 127) {
            return Err(Error::Decode("invalid FLAC metadata block type".into()));
        }
        if kind == 4 && !seen_comments && length <= MAX_TAG_BLOCK {
            let mut data = vec![0; length];
            reader.read_exact(&mut data).map_err(flac_read)?;
            tags = vorbis_text(&data).unwrap_or_default();
        } else if io::copy(&mut (&mut reader).take(length as u64), &mut io::sink())
            .map_err(flac_read)?
            != length as u64
        {
            return Err(Error::Decode("truncated FLAC metadata block".into()));
        }
        seen_comments |= kind == 4;
    }

    // Claxon needs STREAMINFO for decoding. Pass only that block to it and
    // leave all other metadata behind so declared lengths cannot allocate in it.
    prelude[4] |= 0x80;
    Ok((Cursor::new(prelude).chain(reader), tags))
}

fn flac_read(error: io::Error) -> Error {
    Error::Decode(format!("FLAC metadata: {error}"))
}

pub(crate) fn vorbis_text(data: &[u8]) -> Option<TrackTags> {
    fn integer(data: &mut &[u8]) -> Option<usize> {
        let (bytes, rest) = data.split_first_chunk::<4>()?;
        *data = rest;
        Some(u32::from_le_bytes(*bytes) as usize)
    }

    let mut data = data;
    let vendor = integer(&mut data)?;
    data = data.get(vendor..)?;
    let entries = integer(&mut data)?;
    if entries > data.len() / 4 {
        return None;
    }
    let mut tags = TrackTags::default();
    for _ in 0..entries {
        let length = integer(&mut data)?;
        let (value, rest) = data.split_at_checked(length)?;
        data = rest;
        if let Ok(entry) = std::str::from_utf8(value)
            && let Some((name, value)) = entry.split_once('=')
        {
            if name.eq_ignore_ascii_case("title") {
                set_tag(&mut tags.title, value);
            } else if name.eq_ignore_ascii_case("artist") {
                set_tag(&mut tags.artist, value);
            } else if name.eq_ignore_ascii_case("album") {
                set_tag(&mut tags.album, value);
            }
        }
    }
    Some(tags)
}
