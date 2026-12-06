use std::io::Read;

use opus::{Channels, Decoder};
use soundkit_webm::{WebmAudioConfig, WebmAudioDemuxEvent, WebmAudioDemuxer};

use super::{Demux, PacketInput, PcmBuffer};
use crate::{
    Error, Result,
    media::decode_error,
    ogg_opus::{MAX_PACKET_BYTES, MAX_PACKET_FRAMES, SAMPLE_RATE},
};

impl Demux for WebmAudioDemuxer {
    type Event = WebmAudioDemuxEvent;

    fn feed(&mut self, bytes: Option<&[u8]>) -> std::result::Result<Vec<Self::Event>, String> {
        match bytes {
            Some(bytes) => self.add(bytes),
            None => self.finish(),
        }
    }
}

pub(crate) struct WebmOpusReader<R> {
    input: PacketInput<R, WebmAudioDemuxer>,
    track: u64,
    channels: usize,
    skip: usize,
    decoder: Decoder,
    pcm: PcmBuffer,
}

impl<R: Read> WebmOpusReader<R> {
    pub(crate) fn open(reader: R) -> Result<(Self, u16)> {
        let mut input = PacketInput::new(reader, WebmAudioDemuxer::new());
        while let Some(event) = input.next()? {
            match event {
                WebmAudioDemuxEvent::Config(config) if config.codec_id == "A_OPUS" => {
                    return Self::from_track(input, config);
                }
                WebmAudioDemuxEvent::Packet { .. } => break,
                _ => {}
            }
        }
        Err(Error::UnsupportedStream(
            "WebM requires a mono or stereo Opus track",
        ))
    }

    fn from_track(
        input: PacketInput<R, WebmAudioDemuxer>,
        config: WebmAudioConfig,
    ) -> Result<(Self, u16)> {
        let layout = match (config.channels, config.mapping_family) {
            (1, Some(0)) => Channels::Mono,
            (2, Some(0)) => Channels::Stereo,
            _ => {
                return Err(Error::UnsupportedStream(
                    "WebM Opus requires mono or stereo channel mapping family 0",
                ));
            }
        };
        if config.codec_private[8] > 15 || config.codec_private[9] != config.channels {
            return Err(Error::Decode("invalid WebM OpusHead".into()));
        }
        let skip = if config.codec_delay_ns == 0 {
            usize::from(config.pre_skip.unwrap_or_default())
        } else {
            let delay = samples_from_nanoseconds(config.codec_delay_ns);
            usize::from(
                u16::try_from(delay)
                    .map_err(|_| Error::Decode("WebM Opus codec delay is too large".into()))?,
            )
        };
        let mut decoder = Decoder::new(SAMPLE_RATE, layout).map_err(decode_error)?;
        decoder
            .set_gain(i32::from(config.output_gain.unwrap_or_default()))
            .map_err(decode_error)?;
        Ok((
            Self {
                input,
                track: config.track_number,
                channels: usize::from(config.channels),
                skip,
                decoder,
                pcm: PcmBuffer::default(),
            },
            u16::from(config.channels),
        ))
    }

    pub(crate) fn read(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let Self {
            input,
            track,
            channels,
            skip,
            decoder,
            pcm,
        } = self;
        pcm.read(frames * *channels, output, |buffer| {
            while let Some(event) = input.next()? {
                let WebmAudioDemuxEvent::Packet {
                    track_number,
                    data,
                    discard_padding_ns,
                    ..
                } = event
                else {
                    continue;
                };
                if track_number != *track {
                    continue;
                }
                if data.is_empty() || data.len() > MAX_PACKET_BYTES {
                    return Err(Error::Decode("invalid WebM Opus packet length".into()));
                }
                buffer.resize(MAX_PACKET_FRAMES * *channels, 0.0);
                let frames = decoder
                    .decode_float(&data, buffer, false)
                    .map_err(decode_error)?;
                let discard = discard_padding_ns.unwrap_or_default();
                let padding = samples_from_nanoseconds(discard.unsigned_abs());
                if padding > frames as u128 {
                    return Err(Error::Decode(
                        "WebM Opus discard padding exceeds the decoded packet".into(),
                    ));
                }
                let padding = padding as usize;
                let discard_start = if discard < 0 { padding } else { 0 };
                let delay = (*skip).min(frames - discard_start);
                *skip -= delay;
                let start = discard_start + delay;
                let end = if discard > 0 {
                    frames - padding
                } else {
                    frames
                };
                if start >= end {
                    buffer.clear();
                } else {
                    let end = end * *channels;
                    let start = start * *channels;
                    buffer.copy_within(start..end, 0);
                    buffer.truncate(end - start);
                }
                return Ok(true);
            }
            if *skip > 0 {
                return Err(Error::Decode("WebM Opus ended during codec delay".into()));
            }
            Ok(false)
        })
    }
}

fn samples_from_nanoseconds(nanos: u64) -> u128 {
    (u128::from(nanos) * u128::from(SAMPLE_RATE) + 500_000_000) / 1_000_000_000
}
