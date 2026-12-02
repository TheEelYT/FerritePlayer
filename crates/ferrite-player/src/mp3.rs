use std::io::{self, Read};

use nanomp3::{Decoder, MAX_SAMPLES_PER_FRAME, VbrTag};

use crate::{
    AudioFormat, Error, Result, TrackTags,
    tags::{self, MAX_TAG_BLOCK},
};

const MAX_ID3V2_BYTES: usize = 1024 * 1024;
const MAX_FRAME_BYTES: usize = 1_441;
const DECODER_DELAY: u16 = 529;

pub(crate) fn matches_magic(header: &[u8; 4]) -> bool {
    header.starts_with(b"ID3") || (header[0] == 0xff && header[1] & 0xe0 == 0xe0)
}

#[derive(Clone, Copy)]
struct Header {
    format: AudioFormat,
    sample_frames: usize,
    bytes: usize,
}

impl Header {
    fn parse(header: [u8; 4]) -> Result<Self> {
        let [sync, version_layer, rate, mode] = header;
        let version = (version_layer >> 3) & 3;
        let layer = (version_layer >> 1) & 3;
        let bit_rate_index = (rate >> 4) as usize;
        let rate_index = usize::from((rate >> 2) & 3);
        if sync != 0xff
            || version_layer & 0xe0 != 0xe0
            || version == 1
            || layer == 0
            || bit_rate_index == 15
            || rate_index == 3
            || mode & 3 == 2
        {
            return Err(Error::Decode("invalid MPEG audio frame header".into()));
        }
        if layer != 1 || bit_rate_index == 0 {
            return Err(Error::UnsupportedStream(
                "expected MPEG Layer III with an explicit bitrate",
            ));
        }

        const MPEG1_KBPS: [usize; 15] = [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        const MPEG2_KBPS: [usize; 15] =
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let divisor = match version {
            3 => 1,
            2 => 2,
            _ => 4,
        };
        let sample_rate = [44_100, 48_000, 32_000][rate_index] / divisor;
        let (bitrate, sample_frames) = if version == 3 {
            (MPEG1_KBPS[bit_rate_index], 1_152)
        } else {
            (MPEG2_KBPS[bit_rate_index], 576)
        };
        let padding = usize::from((rate >> 1) & 1);
        let bytes = sample_frames / 8 * bitrate * 1_000 / sample_rate as usize + padding;
        Ok(Self {
            format: AudioFormat {
                sample_rate,
                channels: if mode >> 6 == 3 { 1 } else { 2 },
            },
            sample_frames,
            bytes,
        })
    }
}

pub(crate) struct Mp3Reader<R> {
    reader: R,
    decoder: Decoder,
    packet: [u8; MAX_FRAME_BYTES],
    pcm: [f32; MAX_SAMPLES_PER_FRAME],
    offset: usize,
    end: usize,
    format: AudioFormat,
    tags: TrackTags,
    declared_frames: Option<u32>,
    frames_decoded: u64,
    total_samples: Option<u64>,
    samples_left: Option<u64>,
    skip: usize,
    eof: bool,
}

impl<R: Read> Mp3Reader<R> {
    pub(crate) fn open(mut reader: R) -> Result<Self> {
        let initial = frame_prefix(&mut reader)?
            .ok_or_else(|| Error::Decode("MP3 stream has no audio frames".into()))?;
        let (prefix, tags) = if initial.starts_with(b"ID3") {
            let tags = read_id3v2(&mut reader, initial)?;
            let prefix = frame_prefix(&mut reader)?
                .ok_or_else(|| Error::Decode("ID3v2 tag is not followed by MP3 audio".into()))?;
            (prefix, tags)
        } else {
            (initial, TrackTags::default())
        };

        let header = Header::parse(prefix)?;
        let mut packet = [0; MAX_FRAME_BYTES];
        read_packet(&mut reader, &mut packet, prefix, header)?;
        let tag = VbrTag::parse(&packet[..header.bytes]);
        let declared_frames = tag.and_then(|tag| tag.frames).filter(|&count| count != 0);
        let raw_samples =
            declared_frames.map(|count| u64::from(count) * header.sample_frames as u64);
        let (delay, padding) = gapless_trim(tag, raw_samples);
        let total_samples = raw_samples.map(|samples| samples - delay as u64 - u64::from(padding));
        let mut stream = Self {
            reader,
            decoder: Decoder::new(),
            packet,
            pcm: [0.0; MAX_SAMPLES_PER_FRAME],
            offset: 0,
            end: 0,
            format: header.format,
            tags,
            declared_frames,
            frames_decoded: 0,
            total_samples,
            samples_left: total_samples,
            skip: delay,
            eof: false,
        };
        if tag.is_some() {
            if !stream.read_frame()? {
                return Err(Error::Decode(
                    "MP3 timing header has no following audio".into(),
                ));
            }
        } else {
            stream.decode_packet(header)?;
        }
        Ok(stream)
    }

    pub(crate) fn format(&self) -> AudioFormat {
        self.format
    }

    pub(crate) fn take_tags(&mut self) -> TrackTags {
        std::mem::take(&mut self.tags)
    }

    pub(crate) fn total_samples(&self) -> Option<u64> {
        self.total_samples
    }

    pub(crate) fn read(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let target = output.len() + frames * usize::from(self.format.channels);
        while output.len() < target {
            if self.offset == self.end && !self.read_frame()? {
                break;
            }
            let count = (target - output.len()).min(self.end - self.offset);
            output.extend_from_slice(&self.pcm[self.offset..self.offset + count]);
            self.offset += count;
        }
        Ok(())
    }

    fn read_frame(&mut self) -> Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let prefix = frame_prefix(&mut self.reader)?;
        let prefix = match prefix {
            Some(prefix) if prefix.starts_with(b"TAG") => {
                // ID3v1 has a fixed 128-byte size and is supported at the end of audio.
                read_exact(&mut self.reader, &mut [0; 124], "truncated ID3v1 tag")?;
                if frame_prefix(&mut self.reader)?.is_some() {
                    return Err(Error::Decode("unexpected bytes after ID3v1 tag".into()));
                }
                None
            }
            other => other,
        };
        let Some(prefix) = prefix else {
            if self
                .declared_frames
                .is_some_and(|count| self.frames_decoded != u64::from(count))
            {
                return Err(Error::Decode(
                    "MP3 ended before its declared frame count".into(),
                ));
            }
            self.eof = true;
            return Ok(false);
        };

        let header = Header::parse(prefix)?;
        if header.format != self.format {
            return Err(Error::Decode(
                "MP3 sample rate or channel count changed within the stream".into(),
            ));
        }
        read_packet(&mut self.reader, &mut self.packet, prefix, header)?;
        self.decode_packet(header)?;
        Ok(true)
    }

    fn decode_packet(&mut self, header: Header) -> Result<()> {
        if self
            .declared_frames
            .is_some_and(|count| self.frames_decoded == u64::from(count))
        {
            return Err(Error::Decode("MP3 exceeds its declared frame count".into()));
        }
        let (consumed, decoded) = self
            .decoder
            .decode(&self.packet[..header.bytes], &mut self.pcm);
        let info = decoded.map_err(|error| Error::Decode(format!("MP3: {error}")))?;
        if consumed != header.bytes
            || info.layer != 3
            || info.samples_produced != header.sample_frames
            || info.sample_rate != header.format.sample_rate
            || u16::from(info.channels.num()) != header.format.channels
        {
            return Err(Error::Decode(
                "MP3 decoded frame does not match its header".into(),
            ));
        }

        self.frames_decoded += 1;
        let skip = header.sample_frames.min(self.skip);
        self.skip -= skip;
        let available = header.sample_frames - skip;
        let count = match &mut self.samples_left {
            Some(remaining) => {
                let count = (*remaining).min(available as u64);
                *remaining -= count;
                count as usize
            }
            None => available,
        };
        let channels = usize::from(self.format.channels);
        self.offset = skip * channels;
        self.end = self.offset + count * channels;
        Ok(())
    }
}

fn gapless_trim(tag: Option<VbrTag>, raw_samples: Option<u64>) -> (usize, u16) {
    let Some((delay, padding)) = tag.and_then(|tag| tag.encoder_delay_padding) else {
        return (0, 0);
    };
    // The decoder introduces 529 samples of its own latency. Transfer that
    // amount from the trailing padding to the leading skip.
    let delay = delay + DECODER_DELAY;
    if let Some(padding) = padding.checked_sub(DECODER_DELAY)
        && raw_samples.is_some_and(|samples| samples > u64::from(delay) + u64::from(padding))
    {
        return (usize::from(delay), padding);
    }
    (0, 0)
}

fn read_id3v2(reader: &mut impl Read, prefix: [u8; 4]) -> Result<TrackTags> {
    let mut header = [0; 10];
    header[..4].copy_from_slice(&prefix);
    read_exact(reader, &mut header[4..], "truncated ID3v2 header")?;
    let length = nanomp3::id3v2_len(&header);
    if length == 0 || !matches!(header[3], 2..=4) || (header[3] != 4 && header[5] & 0x10 != 0) {
        return Err(Error::Decode("invalid ID3v2 header".into()));
    }
    if length > MAX_ID3V2_BYTES {
        return Err(Error::Decode("ID3v2 tag exceeds 1 MiB".into()));
    }
    let body = length - header.len();
    if body <= MAX_TAG_BLOCK {
        let mut data = vec![0; body];
        read_exact(reader, &mut data, "truncated ID3v2 tag")?;
        let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
        return Ok(tags::id3_text(header[3], header[5], &data[..body - footer]));
    }
    if io::copy(&mut reader.take(body as u64), &mut io::sink())? != body as u64 {
        return Err(Error::Decode("truncated ID3v2 tag".into()));
    }
    Ok(TrackTags::default())
}

fn frame_prefix(reader: &mut impl Read) -> Result<Option<[u8; 4]>> {
    let mut prefix = [0; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    read_exact(reader, &mut prefix[1..], "truncated MP3 frame header")?;
    Ok(Some(prefix))
}

fn read_packet(
    reader: &mut impl Read,
    packet: &mut [u8; MAX_FRAME_BYTES],
    prefix: [u8; 4],
    header: Header,
) -> Result<()> {
    packet[..4].copy_from_slice(&prefix);
    read_exact(reader, &mut packet[4..header.bytes], "truncated MP3 frame")
}

fn read_exact(reader: &mut impl Read, output: &mut [u8], truncated: &'static str) -> Result<()> {
    reader.read_exact(output).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            Error::Decode(truncated.into())
        } else {
            error.into()
        }
    })
}
