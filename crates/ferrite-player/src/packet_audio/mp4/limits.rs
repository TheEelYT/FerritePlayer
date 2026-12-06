use std::io::{self, Cursor, Read};

use soundkit_audio_demux::inspect_mp4_top_level_box;

const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INDEX_ENTRIES: u32 = 262_144;
const MAX_BOX_DEPTH: usize = 8;

// SoundKit builds indexes from the declared sample counts, including fixed-size
// tables that can represent many samples in a few bytes. Check those counts and
// the nesting depth before forwarding the metadata to the demuxer.
pub(super) struct Mp4Input<R> {
    reader: R,
    pending: Cursor<Vec<u8>>,
    remaining: u64,
    offset: u64,
    index_entries: u32,
    fragmented: Option<bool>,
}

impl<R> Mp4Input<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Cursor::new(Vec::with_capacity(16)),
            remaining: 0,
            offset: 0,
            index_entries: 0,
            fragmented: None,
        }
    }
}

impl<R: Read> Mp4Input<R> {
    // Determine the layout from the bounded movie header alone. The upstream
    // automatic mode waits for at least 8 KiB even when the header is shorter.
    pub(super) fn prepare(mut self) -> io::Result<(Self, &'static str)> {
        let mut prefix = Vec::new();
        let mut buffer = [0; 8 * 1024];
        loop {
            let count = self.read(&mut buffer)?;
            if count == 0 {
                return Err(invalid("MP4 file is missing the movie header"));
            }
            prefix.extend_from_slice(&buffer[..count]);
            if let Some(fragmented) = self.fragmented {
                let format = if fragmented { "fmp4" } else { "mp4" };
                self.pending.read_to_end(&mut prefix)?;
                self.pending = Cursor::new(prefix);
                return Ok((self, format));
            }
        }
    }
}

impl<R: Read> Read for Mp4Input<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let available = self.pending.read(output)?;
        if available != 0 {
            return Ok(available);
        }
        if self.remaining != 0 {
            let limit = self.remaining.min(output.len() as u64) as usize;
            let count = self.reader.read(&mut output[..limit])?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated MP4 box",
                ));
            }
            self.remaining -= count as u64;
            return Ok(count);
        }

        let mut header = [0; 16];
        if self.reader.read(&mut header[..1])? == 0 {
            return Ok(0);
        }
        self.reader.read_exact(&mut header[1..8])?;
        let length = if header[..4] == [0, 0, 0, 1] {
            self.reader.read_exact(&mut header[8..])?;
            16
        } else {
            8
        };
        if header[..4] == [0; 4] {
            return Err(invalid("MP4 requires an explicit top-level box size"));
        }
        let atom =
            inspect_mp4_top_level_box(&header[..length], self.offset, u64::MAX).map_err(invalid)?;
        self.offset = atom.end;
        self.pending.set_position(0);
        let pending = self.pending.get_mut();
        pending.clear();
        pending.shrink_to(16);
        pending.extend_from_slice(&header[..length]);

        match &atom.box_type {
            b"moov" | b"moof" => {
                if atom.payload_size > MAX_METADATA_BYTES {
                    return Err(invalid("MP4 box exceeds the metadata limit"));
                }
                if atom.box_type == *b"moov" && self.fragmented.is_some() {
                    return Err(invalid("multiple MP4 movie headers"));
                }
                pending.resize(length + atom.payload_size as usize, 0);
                self.reader.read_exact(&mut pending[length..])?;
                let fragmented = check_index(&pending[length..], 0, &mut self.index_entries)?;
                if atom.box_type == *b"moov" {
                    self.fragmented = Some(fragmented);
                }
            }
            b"mdat" if self.fragmented.is_none() => {
                return Err(invalid("MP4 requires a movie header before media data"));
            }
            _ => self.remaining = atom.payload_size,
        }
        self.pending.read(output)
    }
}

fn check_index(mut bytes: &[u8], depth: usize, entries: &mut u32) -> io::Result<bool> {
    if depth > MAX_BOX_DEPTH {
        return Err(invalid("MP4 metadata exceeds the nesting limit"));
    }
    let mut fragmented = false;
    while !bytes.is_empty() {
        let atom = inspect_mp4_top_level_box(bytes, 0, bytes.len() as u64).map_err(invalid)?;
        let payload = &bytes[atom.payload_offset as usize..atom.end as usize];
        bytes = &bytes[atom.end as usize..];
        match &atom.box_type {
            b"moov" | b"trak" | b"edts" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"traf" => {
                fragmented |= atom.box_type == *b"mvex" && depth == 0;
                check_index(payload, depth + 1, entries)?;
            }
            b"stsz" | b"stz2" | b"trun" => {
                let offset = if atom.box_type == *b"trun" { 4 } else { 8 };
                let count = payload
                    .get(offset..)
                    .and_then(|field| field.first_chunk::<4>())
                    .copied()
                    .map(u32::from_be_bytes)
                    .ok_or_else(|| invalid("truncated MP4 sample count"))?;
                *entries = entries.saturating_add(count);
                if *entries > MAX_INDEX_ENTRIES {
                    return Err(invalid("MP4 sample index exceeds its entry limit"));
                }
            }
            _ => {}
        }
    }
    Ok(fragmented)
}

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
