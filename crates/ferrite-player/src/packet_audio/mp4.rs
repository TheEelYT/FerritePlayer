use std::io::Read;

use rusty_aac::{config, decode::Decoder};
use soundkit_audio_demux::{AudioCodec, AudioDemuxEvent, AudioTrackDemuxer};

use self::limits::Mp4Input;
use super::{Demux, PacketInput, PcmBuffer};
use crate::{AudioFormat, Error, Result, media::decode_error};

mod limits;

const MAX_ACCESS_UNIT_BYTES: usize = 8 * 1024;

impl Demux for AudioTrackDemuxer {
    type Event = AudioDemuxEvent;

    fn feed(&mut self, bytes: Option<&[u8]>) -> std::result::Result<Vec<Self::Event>, String> {
        match bytes {
            Some(bytes) => self.push(bytes),
            None => self.flush(),
        }
    }
}

pub(crate) struct Mp4AacReader<R> {
    input: PacketInput<Mp4Input<R>, AudioTrackDemuxer>,
    decoder: Decoder,
    format: AudioFormat,
    pcm: PcmBuffer,
}

impl<R: Read> Mp4AacReader<R> {
    pub(crate) fn open(reader: R) -> Result<(Self, AudioFormat)> {
        let (reader, layout) = Mp4Input::new(reader).prepare()?;
        let demuxer = AudioTrackDemuxer::new_with_format(layout).map_err(decode_error)?;
        let mut input = PacketInput::new(reader, demuxer);
        let Some(AudioDemuxEvent::Config(config)) = input.next()? else {
            return Err(Error::UnsupportedStream(
                "MP4 requires an AAC-LC audio track",
            ));
        };
        if config.codec != AudioCodec::Aac {
            return Err(Error::UnsupportedStream(
                "MP4 requires an AAC-LC audio track",
            ));
        }
        let stream = config::parse(&config.codec_private).map_err(decode_error)?;
        let channels = stream.channels();
        if stream.object_type != config::aot::AAC_LC
            || stream.sbr
            || stream.ps
            || !matches!(channels, 1 | 2)
        {
            return Err(Error::UnsupportedStream(
                "MP4 requires mono or stereo AAC-LC",
            ));
        }
        let format = AudioFormat {
            sample_rate: stream.sample_rate,
            channels: channels as u16,
        };
        let decoder = Decoder::with_stream_config(stream).map_err(decode_error)?;
        Ok((
            Self {
                input,
                decoder,
                format,
                pcm: PcmBuffer::default(),
            },
            format,
        ))
    }

    pub(crate) fn read(&mut self, frames: usize, output: &mut Vec<f32>) -> Result<()> {
        let Self {
            input,
            decoder,
            format,
            pcm,
        } = self;
        let channels = usize::from(format.channels);
        pcm.read(frames * channels, output, |buffer| {
            let Some(event) = input.next()? else {
                return Ok(false);
            };
            let AudioDemuxEvent::Packet(packet) = event else {
                return Err(Error::UnsupportedStream(
                    "MP4 audio configuration changed during playback",
                ));
            };
            let Some(raw) = packet
                .raw_data
                .filter(|raw| !raw.is_empty() && raw.len() <= MAX_ACCESS_UNIT_BYTES)
            else {
                return Err(Error::Decode("invalid AAC-LC access unit length".into()));
            };
            let decoded = decoder.decode(&raw, None).map_err(|error| {
                let sample = packet
                    .sample_id
                    .map_or_else(|| "unknown".into(), |id| id.to_string());
                Error::Decode(format!(
                    "AAC-LC sample {sample} ({} bytes): {error}",
                    raw.len()
                ))
            })?;
            if decoded.channels != format.channels
                || decoded.sample_rate != format.sample_rate
                || decoded.samples.is_empty()
                || !decoded.samples.len().is_multiple_of(channels)
            {
                return Err(Error::Decode(
                    "AAC-LC decoder returned an unexpected audio format".into(),
                ));
            }
            // With a sample-clock timescale, the last packet can give its exact
            // useful length in decoded samples rather than a full AAC frame.
            let mut valid = decoded.frames();
            if packet.timescale == Some(format.sample_rate)
                && let Some(duration) = packet.duration
            {
                valid = valid.min(duration as usize);
            }
            buffer.extend_from_slice(&decoded.samples[..valid * channels]);
            Ok(true)
        })
    }
}
