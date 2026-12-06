use std::{
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use claxon::{FlacReader, frame::Block};
use tokio_util::sync::CancellationToken;

use crate::{
    AudioFormat, Container, Error, MediaStream, Result, TrackMetadata, TrackTags, duration,
    tags::{FlacInput, flac_header},
};

use crate::mp3::{self, Mp3Reader};
#[cfg(feature = "opus")]
use crate::ogg_opus::{self, OpusReader};
#[cfg(feature = "aac")]
use crate::packet_audio::Mp4AacReader;
#[cfg(feature = "webm")]
use crate::packet_audio::WebmOpusReader;

const READ_BUDGET: usize = 2 * 1024 * 1024;
const MAX_READ_TIME: Duration = Duration::from_secs(15);

pub(crate) fn open_local(path: &Path) -> Result<MediaStream> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::LocalFileDenied);
    }
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::LocalFileDenied);
    }
    Ok(MediaStream::from_file(file))
}

struct GuardedReader {
    stream: MediaStream,
    budget: Arc<AtomicUsize>,
    cancel: CancellationToken,
    started: Instant,
}

impl Read for GuardedReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("media read cancelled"));
        }
        let remaining = self.budget.load(Ordering::Relaxed);
        if remaining == READ_BUDGET {
            self.started = Instant::now();
        }
        if remaining == 0 || self.started.elapsed() > MAX_READ_TIME {
            return Err(io::Error::other(
                "media header or block exceeded its read budget",
            ));
        }
        let limit = output.len().min(remaining);
        let count = self.stream.read(&mut output[..limit])?;
        self.budget.fetch_sub(count, Ordering::Relaxed);
        Ok(count)
    }
}

impl Seek for GuardedReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("media seek cancelled"));
        }
        self.stream.seek(position)
    }
}

struct MediaReader {
    stream: BufReader<GuardedReader>,
    prefix: Cursor<[u8; 8]>,
}

impl Read for MediaReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.prefix.position() < self.prefix.get_ref().len() as u64 {
            self.prefix.read(output)
        } else {
            self.stream.read(output)
        }
    }
}

impl Seek for MediaReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        // The buffered reader has already consumed the eight detection bytes.
        let prefix_len = self.prefix.get_ref().len() as u64;
        let position = match position {
            SeekFrom::Current(offset) => {
                let unread = (prefix_len - self.prefix.position()) as i64;
                SeekFrom::Current(
                    offset
                        .checked_sub(unread)
                        .ok_or(io::ErrorKind::InvalidInput)?,
                )
            }
            other => other,
        };
        let offset = self.stream.seek(position)?;
        self.prefix.set_position(prefix_len);
        Ok(offset)
    }
}

enum Reader {
    Wav(Box<hound::WavReader<MediaReader>>),
    Flac(Box<FlacReader<FlacInput<MediaReader>>>),
    Mp3(Box<Mp3Reader<MediaReader>>),
    #[cfg(feature = "opus")]
    Opus(Box<OpusReader<MediaReader>>),
    #[cfg(feature = "webm")]
    Webm(Box<WebmOpusReader<MediaReader>>),
    #[cfg(feature = "aac")]
    Mp4(Box<Mp4AacReader<MediaReader>>),
}

pub(crate) struct Decoder {
    #[cfg(feature = "http")]
    pub(crate) http_budget: crate::http::TransferBudget,
    reader: Reader,
    budget: Arc<AtomicUsize>,
    pub(crate) metadata: TrackMetadata,
    expected: Option<u64>,
    processed: u64,
    flac_block: Block,
    flac_offset: u32,
    scale: f32,
}

pub(crate) fn validate_format(format: AudioFormat) -> Result<()> {
    if !(8_000..=192_000).contains(&format.sample_rate) || !(1..=2).contains(&format.channels) {
        return Err(Error::UnsupportedStream(
            "expected mono or stereo at 8–192 kHz",
        ));
    }
    Ok(())
}

impl Decoder {
    pub(crate) fn open(stream: MediaStream, cancel: CancellationToken) -> Result<Self> {
        #[cfg(feature = "http")]
        let http_budget = stream.http_budget.clone();
        let result = Self::read_headers(stream, cancel);
        #[cfg(feature = "http")]
        let result = result.map_err(|error| http_budget.classify(error));
        result
    }

    fn read_headers(stream: MediaStream, cancel: CancellationToken) -> Result<Self> {
        #[cfg(feature = "http")]
        let (http_budget, station) = (stream.http_budget.clone(), stream.station.clone());
        let budget = Arc::new(AtomicUsize::new(READ_BUDGET));
        let mut stream = BufReader::new(GuardedReader {
            stream,
            budget: budget.clone(),
            cancel,
            started: Instant::now(),
        });
        let mut prefix = [0; 8];
        stream.read_exact(&mut prefix)?;
        let magic = [prefix[0], prefix[1], prefix[2], prefix[3]];
        let mp4 = &prefix[4..] == b"ftyp";
        let reader = MediaReader {
            stream,
            prefix: Cursor::new(prefix),
        };
        let (reader, container, rate, channels, bits, expected, tags) = match &magic {
            b"RIFF" => {
                let wav = hound::WavReader::new(reader).map_err(decode_error)?;
                let spec = wav.spec();
                let supported = match spec.sample_format {
                    hound::SampleFormat::Int => matches!(spec.bits_per_sample, 8 | 16 | 24 | 32),
                    hound::SampleFormat::Float => spec.bits_per_sample == 32,
                };
                if !supported {
                    return Err(Error::UnsupportedStream(
                        "unsupported WAV sample representation",
                    ));
                }
                let frames = Some(u64::from(wav.duration()));
                (
                    Reader::Wav(Box::new(wav)),
                    Container::Wav,
                    spec.sample_rate,
                    spec.channels,
                    spec.bits_per_sample,
                    frames,
                    TrackTags::default(),
                )
            }
            b"fLaC" => {
                let (audio, tags) = flac_header(reader)?;
                let flac = FlacReader::new(audio).map_err(decode_error)?;
                let info = flac.streaminfo();
                (
                    Reader::Flac(Box::new(flac)),
                    Container::Flac,
                    info.sample_rate,
                    info.channels as u16,
                    info.bits_per_sample as u16,
                    info.samples,
                    tags,
                )
            }
            #[cfg(feature = "opus")]
            b"OggS" => {
                let (opus, channels, tags) = OpusReader::open(reader)?;
                (
                    Reader::Opus(Box::new(opus)),
                    Container::OggOpus,
                    ogg_opus::SAMPLE_RATE,
                    channels,
                    32,
                    None,
                    tags,
                )
            }
            #[cfg(not(feature = "opus"))]
            b"OggS" => {
                return Err(Error::UnsupportedStream(
                    "Ogg Opus requires the opus feature",
                ));
            }
            #[cfg(feature = "webm")]
            b"\x1a\x45\xdf\xa3" => {
                let (webm, channels) = WebmOpusReader::open(reader)?;
                (
                    Reader::Webm(Box::new(webm)),
                    Container::WebmOpus,
                    ogg_opus::SAMPLE_RATE,
                    channels,
                    32,
                    None,
                    TrackTags::default(),
                )
            }
            #[cfg(not(feature = "webm"))]
            b"\x1a\x45\xdf\xa3" => {
                return Err(Error::UnsupportedStream(
                    "WebM Opus requires the webm feature",
                ));
            }
            #[cfg(feature = "aac")]
            _ if mp4 => {
                let (mp4, format) = Mp4AacReader::open(reader)?;
                (
                    Reader::Mp4(Box::new(mp4)),
                    Container::Mp4Aac,
                    format.sample_rate,
                    format.channels,
                    32,
                    None,
                    TrackTags::default(),
                )
            }
            #[cfg(not(feature = "aac"))]
            _ if mp4 => {
                return Err(Error::UnsupportedStream(
                    "MP4 AAC-LC requires the aac feature",
                ));
            }
            _ if mp3::matches_magic(&magic) => {
                let mut mp3 = Box::new(Mp3Reader::open(reader)?);
                let tags = mp3.take_tags();
                let format = mp3.format();
                let expected = mp3.total_samples();
                (
                    Reader::Mp3(mp3),
                    Container::Mp3,
                    format.sample_rate,
                    format.channels,
                    32,
                    expected,
                    tags,
                )
            }
            _ => return Err(Error::UnsupportedFormat),
        };
        validate_format(AudioFormat {
            sample_rate: rate,
            channels,
        })?;
        if !(1..=32).contains(&bits) {
            return Err(Error::UnsupportedStream("invalid audio bit depth"));
        }
        #[cfg(feature = "http")]
        let tags = TrackTags { station, ..tags };
        Ok(Self {
            #[cfg(feature = "http")]
            http_budget,
            reader,
            budget,
            metadata: TrackMetadata {
                container,
                sample_rate: rate,
                channels,
                bits_per_sample: bits,
                duration: expected.map(|count| duration(count, rate)),
                tags,
            },
            expected,
            processed: 0,
            flac_block: Block::empty(),
            flac_offset: 0,
            scale: 2_f32.powi(1 - i32::from(bits)),
        })
    }

    pub(crate) fn output_position(&self, position: Duration, output_rate: u32) -> Result<u64> {
        if self
            .metadata
            .duration
            .is_some_and(|duration| position > duration)
        {
            return Err(Error::SeekOutOfRange);
        }
        // Start at the next output sample. This also preserves timestamps
        // rounded down to nanoseconds by the public position() method.
        let frames = (position.as_nanos() * u128::from(output_rate)).div_ceil(1_000_000_000);
        let frames = u64::try_from(frames).map_err(|_| Error::SeekOutOfRange)?;
        Ok(match self.expected {
            Some(total) => {
                let end = u128::from(total) * u128::from(output_rate)
                    / u128::from(self.metadata.sample_rate);
                u128::from(frames).min(end) as u64
            }
            None => frames,
        })
    }

    pub(crate) fn can_jump_to_sample(&self) -> bool {
        // Hound computes offsets from the valid bit depth. A 24-bit WAV can
        // store each sample in four bytes, so those files decode forward.
        self.metadata.container == Container::Wav && self.metadata.bits_per_sample != 24
    }

    pub(crate) fn seek_wav(&mut self, sample_frame: u64) -> Result<()> {
        let Reader::Wav(wav) = &mut self.reader else {
            return Err(Error::SeekUnsupported);
        };
        if sample_frame > u64::from(wav.duration()) {
            return Err(Error::SeekOutOfRange);
        }
        let result = wav.seek(sample_frame as u32).map_err(Error::from);
        #[cfg(feature = "http")]
        let result = result.map_err(|error| self.http_budget.classify(error));
        result?;
        self.processed = sample_frame;
        Ok(())
    }

    #[cfg(feature = "opus")]
    pub(crate) fn collect_stereo_opus_packets(&mut self) -> Result<Option<Vec<Vec<u8>>>> {
        let Reader::Opus(opus) = &mut self.reader else {
            return Ok(None);
        };
        self.budget.store(READ_BUDGET, Ordering::Relaxed);
        opus.collect_stereo_packets()
    }

    /// Append up to the requested number of interleaved sample frames.
    pub(crate) fn read(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let result = self.read_frames(frames, output);
        #[cfg(feature = "http")]
        let result = result.map_err(|error| self.http_budget.classify(error));
        result
    }

    fn read_frames(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let channels = usize::from(self.metadata.channels);
        let before = output.len();
        self.budget.store(READ_BUDGET, Ordering::Relaxed);
        match &mut self.reader {
            Reader::Wav(wav) => {
                let samples = frames * channels;
                if wav.spec().sample_format == hound::SampleFormat::Float {
                    for sample in wav.samples::<f32>().take(samples) {
                        let sample = sample.map_err(decode_error)?;
                        if !sample.is_finite() {
                            return Err(Error::Decode("non-finite WAV sample".into()));
                        }
                        output.push(sample);
                    }
                } else {
                    for sample in wav.samples::<i32>().take(samples) {
                        output.push(sample.map_err(decode_error)? as f32 * self.scale);
                    }
                }
            }
            Reader::Mp3(mp3) => mp3.read(frames, output)?,
            #[cfg(feature = "opus")]
            Reader::Opus(opus) => opus.read(frames, output)?,
            #[cfg(feature = "webm")]
            Reader::Webm(webm) => webm.read(frames, output)?,
            #[cfg(feature = "aac")]
            Reader::Mp4(mp4) => mp4.read(frames, output)?,
            Reader::Flac(flac) => {
                let mut remaining = frames as u32;
                while remaining != 0 {
                    if self.flac_offset == self.flac_block.duration() {
                        let previous = std::mem::replace(&mut self.flac_block, Block::empty());
                        let Some(block) = flac
                            .blocks()
                            .read_next_or_eof(previous.into_buffer())
                            .map_err(decode_error)?
                        else {
                            self.flac_offset = 0;
                            break;
                        };
                        if block.channels() != channels as u32 {
                            return Err(Error::Decode(
                                "FLAC channel count changed within the stream".into(),
                            ));
                        }
                        self.flac_block = block;
                        self.flac_offset = 0;
                    }
                    let count = remaining.min(self.flac_block.duration() - self.flac_offset);
                    for index in self.flac_offset..self.flac_offset + count {
                        for channel in 0..channels as u32 {
                            output.push(self.flac_block.sample(channel, index) as f32 * self.scale);
                        }
                    }
                    self.flac_offset += count;
                    remaining -= count;
                }
            }
        }
        let samples = output.len() - before;
        let actual = samples / channels;
        self.processed += actual as u64;
        if !samples.is_multiple_of(channels)
            || self.expected.is_some_and(|expected| {
                self.processed > expected || (actual < frames && self.processed != expected)
            })
        {
            return Err(Error::Decode(
                "sample count does not match the stream header".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn decode_error(error: impl std::fmt::Display) -> Error {
    Error::Decode(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutated_and_truncated_media_stay_within_the_decoder_error_boundary() {
        let mut wave = Vec::new();
        let mut writer = hound::WavWriter::new(
            Cursor::new(&mut wave),
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in 0..1_024_i16 {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let corpus: &[&[u8]] = &[
            &wave,
            include_bytes!("../tests/fixtures/tone.flac"),
            include_bytes!("../tests/fixtures/mp3-cbr-16k.mp3"),
            #[cfg(feature = "webm")]
            include_bytes!("../tests/fixtures/stereo-video.webm"),
            #[cfg(feature = "aac")]
            include_bytes!("../tests/fixtures/stereo.m4a"),
            #[cfg(feature = "aac")]
            include_bytes!("../tests/fixtures/mono-fragmented.mp4"),
        ];
        let mut state = 0xbfa2_1971_u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for source in corpus {
            for case in 0..96 {
                let mut sample = source.to_vec();
                for _ in 0..(case % 5 + 1) {
                    let index = 4 + random() as usize % (sample.len() - 4);
                    sample[index] ^= random() as u8;
                }
                if case % 3 == 0 {
                    sample.truncate(random() as usize % sample.len());
                }
                if let Ok(mut decoder) = Decoder::open(
                    MediaStream::new(Cursor::new(sample)),
                    CancellationToken::new(),
                ) {
                    let mut output = Vec::with_capacity(512 * 2);
                    for _ in 0..8 {
                        if decoder.read(512, &mut output).is_err() || output.is_empty() {
                            break;
                        }
                        assert!(output.len() <= 1_024);
                        output.clear();
                    }
                }
            }
        }
    }
}
