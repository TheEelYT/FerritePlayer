use std::{io::Read, ops::Range};

use ogg::reading::{BasePacketReader, PageParser};
use opus::{Channels, Decoder, packet};

use crate::{
    Error, Result, TrackTags,
    tags::{MAX_TAG_BLOCK, vorbis_text},
};

pub(crate) const SAMPLE_RATE: u32 = 48_000;
pub(crate) const MAX_PACKET_FRAMES: usize = 5_760;
pub(crate) const MAX_PACKET_BYTES: usize = 61_440;
const PASSTHROUGH_FRAMES: usize = 960;
const PASSTHROUGH_PACKET_BYTES: usize = 1_275;
const MAX_PASSTHROUGH_PACKETS: usize = 3_000;
const MAX_PASSTHROUGH_BYTES: usize = 1024 * 1024;

pub(crate) struct OpusReader<R> {
    pages: OggReader<R>,
    decoder: Decoder,
    channels: usize,
    skip: usize,
    gain: i32,
    granule: Option<u64>,
    finished: bool,
    packets: std::vec::IntoIter<Vec<u8>>,
    page_frames_left: usize,
    pcm: Vec<f32>,
    available: Range<usize>,
}

impl<R: Read> OpusReader<R> {
    pub(crate) fn open(input: R) -> Result<(Self, u16, TrackTags)> {
        let mut pages = OggReader::new(input);
        let header = pages.read_page(MAX_TAG_BLOCK)?;
        let [head] = header.packets.as_slice() else {
            return Err(invalid("expected a separate Ogg Opus identification page"));
        };
        if !head.starts_with(b"OpusHead") {
            return Err(Error::UnsupportedFormat);
        }
        let Some(head) = head.first_chunk::<19>() else {
            return Err(invalid("truncated OpusHead"));
        };
        if header.granule != Some(0) || header.end || pages.partial_bytes != 0 {
            return Err(invalid("invalid OpusHead page"));
        }
        if head[8] > 15 || head[18] != 0 || !matches!(head[9], 1 | 2) {
            return Err(Error::UnsupportedStream(
                "Ogg Opus requires mono or stereo channel mapping family 0",
            ));
        }
        let channels = usize::from(head[9]);
        let skip = usize::from(u16::from_le_bytes([head[10], head[11]]));
        let gain = i32::from(i16::from_le_bytes([head[16], head[17]]));
        let tags = loop {
            let page = pages.read_page(MAX_TAG_BLOCK)?;
            if page.packets.is_empty() {
                continue;
            }
            let [comment] = page.packets.as_slice() else {
                return Err(invalid("OpusTags must finish on a separate page"));
            };
            if page.granule != Some(0) || page.end || pages.partial_bytes != 0 {
                return Err(invalid("invalid OpusTags page"));
            }
            let data = comment
                .strip_prefix(b"OpusTags")
                .ok_or_else(|| invalid("missing OpusTags"))?;
            break vorbis_text(data).ok_or_else(|| invalid("malformed OpusTags"))?;
        };
        let layout = if channels == 1 {
            Channels::Mono
        } else {
            Channels::Stereo
        };
        let mut decoder = Decoder::new(SAMPLE_RATE, layout).map_err(opus_error)?;
        decoder.set_gain(gain).map_err(opus_error)?;

        Ok((
            Self {
                pages,
                decoder,
                channels,
                skip,
                gain,
                granule: None,
                finished: false,
                packets: Vec::new().into_iter(),
                page_frames_left: 0,
                pcm: vec![0.0; MAX_PACKET_FRAMES * channels],
                available: 0..0,
            },
            channels as u16,
            tags,
        ))
    }

    pub(crate) fn read(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let mut remaining = frames * self.channels;
        while remaining != 0 {
            if self.available.is_empty() && !self.decode_next()? {
                break;
            }
            let count = remaining.min(self.available.len());
            let end = self.available.start + count;
            output.extend_from_slice(&self.pcm[self.available.start..end]);
            self.available.start = end;
            remaining -= count;
        }
        Ok(())
    }

    // Called on a fresh reader. Read through EOS before reporting eligibility
    // so late changes in packet duration or trimming still take the PCM path.
    pub(crate) fn collect_stereo_packets(&mut self) -> Result<Option<Vec<Vec<u8>>>> {
        if self.channels != 2 || self.skip != 0 || self.gain != 0 {
            return Ok(None);
        }
        let mut packets = Vec::new();
        let mut bytes = 0;
        while self.load_audio_page()? {
            if self.page_frames_left != self.packets.len() * PASSTHROUGH_FRAMES {
                return Ok(None);
            }
            for packet in self.packets.by_ref() {
                bytes += packet.len();
                if bytes > MAX_PASSTHROUGH_BYTES
                    || packets.len() == MAX_PASSTHROUGH_PACKETS
                    || packet.len() > PASSTHROUGH_PACKET_BYTES
                    || packet::get_nb_samples(&packet, SAMPLE_RATE).map_err(opus_error)?
                        != PASSTHROUGH_FRAMES
                    || packet::get_nb_channels(&packet).map_err(opus_error)? != Channels::Stereo
                {
                    return Ok(None);
                }
                packet::parse(&packet).map_err(opus_error)?;
                packets.push(packet);
            }
        }
        Ok(Some(packets))
    }

    fn decode_next(&mut self) -> Result<bool> {
        if self.packets.len() == 0 && !self.load_audio_page()? {
            return Ok(false);
        }

        let packet = self.packets.next().expect("audio page contains a packet");
        let frames = self
            .decoder
            .decode_float(&packet, &mut self.pcm, false)
            .map_err(opus_error)?;
        let keep = frames.min(self.page_frames_left);
        self.page_frames_left -= keep;
        let skip = frames.min(self.skip);
        self.skip -= skip;
        self.available = skip.min(keep) * self.channels..keep * self.channels;
        Ok(true)
    }

    fn load_audio_page(&mut self) -> Result<bool> {
        if self.finished {
            return Ok(false);
        }
        let page = loop {
            let page = self.pages.read_page(MAX_PACKET_BYTES)?;
            if !page.packets.is_empty() {
                break page;
            }
        };
        let frames = page.packets.iter().try_fold(0_u64, |total, packet| {
            if packet.is_empty() {
                return Err(invalid("empty Opus packet"));
            }
            let frames = packet::get_nb_samples(packet, SAMPLE_RATE).map_err(opus_error)?;
            Ok(total + frames as u64)
        })?;
        let end = page
            .granule
            .expect("page with complete packets has a granule");
        // The first page can begin at a nonzero granule. On an EOS page
        // only, the granule can fall within the decoded samples on the page.
        let start = self.granule.unwrap_or_else(|| end.saturating_sub(frames));
        let keep = end
            .checked_sub(start)
            .filter(|&keep| keep == frames || (page.end && keep < frames))
            .ok_or_else(|| invalid("Ogg Opus granule does not match packet durations"))?;
        if self.granule.is_none() && page.end && end < self.skip as u64 {
            return Err(invalid("final Ogg Opus granule precedes pre-skip"));
        }
        self.granule = Some(end);
        self.finished = page.end;
        self.page_frames_left = keep as usize;
        self.packets = page.packets.into_iter();
        Ok(true)
    }
}

struct Page {
    packets: Vec<Vec<u8>>,
    granule: Option<u64>,
    end: bool,
}

struct OggReader<R> {
    input: R,
    packets: BasePacketReader,
    stream: Option<(u32, u32)>,
    partial_bytes: usize,
}

impl<R: Read> OggReader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            packets: BasePacketReader::new(),
            stream: None,
            partial_bytes: 0,
        }
    }

    fn read_page(&mut self, packet_limit: usize) -> Result<Page> {
        let mut header = [0; 27];
        self.read_exact(&mut header)?;
        let flags = header[5];
        if &header[..4] != b"OggS" || flags & !0b111 != 0 {
            return Err(invalid("invalid Ogg page header"));
        }
        let continued = flags & 0b001 != 0;
        let begin = flags & 0b010 != 0;
        let end = flags & 0b100 != 0;
        let serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
        let sequence = u32::from_le_bytes(header[18..22].try_into().unwrap());
        match self.stream {
            None if !begin || sequence != 0 => return Err(invalid("missing first Ogg page")),
            Some((expected_serial, _)) if serial != expected_serial => {
                return Err(Error::UnsupportedStream("multiplexed Ogg streams"));
            }
            Some((_, expected_sequence)) if begin || sequence != expected_sequence => {
                return Err(invalid("out of sequence Ogg page"));
            }
            _ => {}
        }
        self.stream = Some((serial, sequence.wrapping_add(1)));
        if continued != (self.partial_bytes != 0) {
            return Err(invalid("invalid continued Ogg packet"));
        }
        let (mut parser, segment_count) = PageParser::new(header).map_err(ogg_error)?;
        if segment_count == 0 {
            return Err(invalid("empty Ogg page"));
        }
        let mut segments = vec![0; segment_count];
        self.read_exact(&mut segments)?;
        let mut completed = 0;
        // Check aggregate packet lengths before handing each page to ogg,
        // including packets spanning multiple pages.
        for &segment in &segments {
            self.partial_bytes += usize::from(segment);
            if self.partial_bytes > packet_limit {
                return Err(invalid("Ogg Opus packet exceeds its size limit"));
            }
            if segment < 255 {
                self.partial_bytes = 0;
                completed += 1;
            }
        }
        let raw_granule = i64::from_le_bytes(header[6..14].try_into().unwrap());
        let granule = match (completed, raw_granule) {
            (0, -1) if !end => None,
            (1.., 0..) if !end || self.partial_bytes == 0 => Some(raw_granule as u64),
            _ => return Err(invalid("invalid Ogg page granule or final packet")),
        };
        let body_size = parser.parse_segments(segments);
        let mut body = vec![0; body_size];
        self.read_exact(&mut body)?;
        let page = parser.parse_packet_data(body).map_err(ogg_error)?;
        self.packets.push_page(page).map_err(ogg_error)?;
        let packets =
            std::iter::from_fn(|| self.packets.read_packet().map(|packet| packet.data)).collect();
        Ok(Page {
            packets,
            granule,
            end,
        })
    }

    fn read_exact(&mut self, buffer: &mut [u8]) -> Result<()> {
        self.input
            .read_exact(buffer)
            .map_err(|error| Error::Decode(format!("Ogg page read failed: {error}")))
    }
}

fn invalid(message: &str) -> Error {
    Error::Decode(message.into())
}

fn ogg_error(error: ogg::OggReadError) -> Error {
    Error::Decode(format!("Ogg page failed validation: {error}"))
}

fn opus_error(error: opus::Error) -> Error {
    Error::Decode(format!("Opus packet failed to decode: {error}"))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ogg::{PacketWriteEndInfo, PacketWriter};
    use opus::{Application, Encoder};

    use super::*;

    fn headers(
        vendor_size: usize,
        skip: u16,
        gain: i16,
        channels: u8,
    ) -> PacketWriter<'static, Vec<u8>> {
        let mut writer = PacketWriter::new(Vec::new());
        let mut head = b"OpusHead\x01".to_vec();
        head.push(channels);
        head.extend(skip.to_le_bytes());
        head.extend(44_100_u32.to_le_bytes());
        head.extend(gain.to_le_bytes());
        head.push(0);
        writer
            .write_packet(head, 7, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        let mut tags = b"OpusTags".to_vec();
        tags.extend((vendor_size as u32).to_le_bytes());
        tags.resize(tags.len() + vendor_size, b'a');
        tags.extend(0_u32.to_le_bytes());
        writer
            .write_packet(tags, 7, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        writer
    }

    #[test]
    fn varied_packet_lengths_apply_gain_preskip_and_end_trim() {
        let skip = 575;
        let gain = -1_536;
        let mut writer = headers(0, skip, gain, 1);
        let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Audio).unwrap();
        let mut decoder = Decoder::new(SAMPLE_RATE, Channels::Mono).unwrap();
        decoder.set_gain(i32::from(gain)).unwrap();
        let mut decoded = Vec::new();
        let mut position = 1_234_u64;
        let final_trim = 400;
        for (frames, end, trim) in [
            (480, PacketWriteEndInfo::EndPage, 0),
            (960, PacketWriteEndInfo::NormalPacket, 0),
            (1_920, PacketWriteEndInfo::EndStream, final_trim),
        ] {
            let samples: Vec<_> = (0..frames)
                .map(|index| (index as f32 * 0.065).sin() * 0.4)
                .collect();
            let packet = encoder.encode_vec_float(&samples, 1_275).unwrap();
            let mut pcm = vec![0.0; frames];
            assert_eq!(
                decoder.decode_float(&packet, &mut pcm, false).unwrap(),
                frames
            );
            decoded.extend(pcm);
            position += (frames - trim) as u64;
            writer.write_packet(packet, 7, end, position).unwrap();
        }
        let (mut reader, channels, _) = OpusReader::open(Cursor::new(writer.into_inner())).unwrap();
        assert_eq!(channels, 1);
        let mut pcm = Vec::new();
        for _ in 0..9 {
            reader.read(512, &mut pcm).unwrap();
        }
        assert_eq!(pcm, decoded[usize::from(skip)..decoded.len() - final_trim]);
    }

    #[test]
    fn handles_continued_comments_and_rejects_an_oversized_packet() {
        let allowed = headers(65_030, 0, 0, 1).into_inner();
        assert!(OpusReader::open(Cursor::new(allowed)).is_ok());
        let oversized = headers(MAX_TAG_BLOCK, 0, 0, 1).into_inner();
        assert!(matches!(
            OpusReader::open(Cursor::new(oversized)),
            Err(Error::Decode(message)) if message.contains("size limit")
        ));
    }

    #[test]
    fn source_opus_declines_late_packet_changes_and_final_trim() {
        for (last_frames, last_trim) in [(480, 0), (960, 1)] {
            let mut writer = headers(0, 0, 0, 2);
            let mut encoder =
                Encoder::new(SAMPLE_RATE, Channels::Stereo, Application::Audio).unwrap();
            encoder.set_bitrate(opus::Bitrate::Bits(128_000)).unwrap();
            let first = encoder.encode_vec_float(&[0.1; 960 * 2], 1_275).unwrap();
            let last = encoder
                .encode_vec_float(&vec![0.1; last_frames * 2], 1_275)
                .unwrap();
            assert_eq!(packet::get_nb_channels(&first).unwrap(), Channels::Stereo);
            assert_eq!(packet::get_nb_channels(&last).unwrap(), Channels::Stereo);
            writer
                .write_packet(first, 7, PacketWriteEndInfo::EndPage, 960)
                .unwrap();
            writer
                .write_packet(
                    last,
                    7,
                    PacketWriteEndInfo::EndStream,
                    (960 + last_frames - last_trim) as u64,
                )
                .unwrap();
            let bytes = writer.into_inner();
            let (mut packet_reader, _, _) = OpusReader::open(Cursor::new(&bytes)).unwrap();
            assert!(packet_reader.collect_stereo_packets().unwrap().is_none());

            let (mut pcm_reader, _, _) = OpusReader::open(Cursor::new(&bytes)).unwrap();
            let mut pcm = Vec::new();
            pcm_reader.read(2_000, &mut pcm).unwrap();
            assert_eq!(pcm.len(), (960 + last_frames - last_trim) * 2);
        }
    }

    #[test]
    fn rejects_a_nonfinal_granule_smaller_than_its_packet_duration() {
        let mut writer = headers(0, 0, 0, 1);
        let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Audio).unwrap();
        let packet = encoder.encode_vec_float(&[0.0; 960], 1_275).unwrap();
        writer
            .write_packet(packet, 7, PacketWriteEndInfo::EndPage, 959)
            .unwrap();
        let (mut reader, _, _) = OpusReader::open(Cursor::new(writer.into_inner())).unwrap();
        assert!(matches!(
            reader.read(1, &mut Vec::new()),
            Err(Error::Decode(message)) if message.contains("granule")
        ));
    }
}
