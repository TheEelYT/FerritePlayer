use std::io::{self, Cursor, Read, Seek, SeekFrom};

use ferrite_player::{
    AudioPlayerManager, Input, PlaybackEvents, Result, StereoOpusTrack, TrackMetadata,
};
use songbird::input::{AudioStream, Input as SongbirdInput, LiveInput};
use symphonia::core::io::MediaSource;

use crate::{PcmOptions, PreparedTrack, prepare_pcm};

/// The audio representation handed to Songbird.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioPath {
    Pcm,
    /// Songbird can forward these source packets when its mixer allows it.
    SourceOpus,
}

/// A prepared Songbird input with the selected path and source metadata.
pub struct PreparedAudio {
    pub input: SongbirdInput,
    pub path: AudioPath,
    pub metadata: TrackMetadata,
    /// PCM producer events when this input uses the FerritePlayer PCM session.
    /// Use Songbird track events to observe consumption on either path.
    pub events: Option<PlaybackEvents>,
}

/// Prefer compatible source Opus, or prepare the normal PCM input.
///
/// Use Songbird's stereo mixer mode. Songbird controls packet forwarding and
/// can decode and mix the Opus input when other tracks or track gain require
/// it. Non-unity initial gain or a nonzero starting offset uses PCM.
/// HTTP, custom, and incompatible local sources also use PCM.
///
/// Call from a Tokio runtime. Use `prepare_pcm` to select the PCM path directly.
pub async fn prepare_audio(
    manager: &AudioPlayerManager,
    input: &Input,
    options: PcmOptions,
) -> Result<PreparedAudio> {
    if options.volume == 1.0
        && options.start_at.is_zero()
        && let Some(track) = manager.prepare_stereo_opus(input).await?
    {
        let metadata = track.metadata().clone();
        return Ok(PreparedAudio {
            input: DcaSource::new(track).into_input(),
            path: AudioPath::SourceOpus,
            metadata,
            events: None,
        });
    }

    let PreparedTrack {
        input,
        metadata,
        events,
    } = prepare_pcm(manager, input, options).await?;
    Ok(PreparedAudio {
        input,
        path: AudioPath::Pcm,
        metadata,
        events: Some(events),
    })
}

// Songbird's existing DCA reader accepts a small JSON header followed by
// length-prefixed packets. Keep the packets verbatim and frame them on read.
const DCA_METADATA: &[u8] = br#"{"dca":{"version":1,"tool":{"name":"FerritePlayer","version":"0.2.0"}},"opus":{"mode":"music","sample_rate":48000,"frame_size":960,"vbr":true,"channels":2}}"#;

struct DcaSource {
    header: Cursor<Vec<u8>>,
    length: Cursor<[u8; 2]>,
    packet: Cursor<Vec<u8>>,
    track: StereoOpusTrack,
}

impl DcaSource {
    fn new(track: StereoOpusTrack) -> Self {
        let mut header = Vec::with_capacity(8 + DCA_METADATA.len());
        header.extend_from_slice(b"DCA1");
        header.extend_from_slice(&(DCA_METADATA.len() as u32).to_le_bytes());
        header.extend_from_slice(DCA_METADATA);
        let mut length = Cursor::new([0; 2]);
        length.set_position(2);
        Self {
            header: Cursor::new(header),
            length,
            packet: Cursor::new(Vec::new()),
            track,
        }
    }

    fn into_input(self) -> SongbirdInput {
        SongbirdInput::Live(
            LiveInput::Raw(AudioStream {
                input: Box::new(self),
            }),
            None,
        )
    }
}

impl Read for DcaSource {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let n = self.header.read(output)?;
        if n != 0 {
            return Ok(n);
        }
        let n = self.length.read(output)?;
        if n != 0 {
            return Ok(n);
        }
        let n = self.packet.read(output)?;
        if n != 0 {
            return Ok(n);
        }
        let Some(packet) = self.track.next() else {
            return Ok(0);
        };
        self.length = Cursor::new((packet.len() as u16).to_le_bytes());
        self.packet = Cursor::new(packet);
        self.length.read(output)
    }
}

impl Seek for DcaSource {
    fn seek(&mut self, _position: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl MediaSource for DcaSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}
