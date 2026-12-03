use std::{
    io::{self, Cursor, Read, Seek, SeekFrom},
    time::Duration,
};

use ferrite_player::{
    AudioFormat, AudioPlayerManager, FrameData, Input, Output, PlaybackEvents, Player,
    PlayerConfig, Result, TrackMetadata,
};
use songbird::input::RawAdapter;
use symphonia::core::io::MediaSource;
use tokio::sync::mpsc;

const DISCORD_FORMAT: AudioFormat = AudioFormat {
    sample_rate: 48_000,
    channels: 2,
};

/// Settings applied before giving a PCM stream to Songbird.
#[derive(Clone, Copy, Debug)]
pub struct PcmOptions {
    /// Start here in the source. Nonzero positions use FerritePlayer's seek support.
    pub start_at: Duration,
    /// Linear gain from 0.0 to 2.0.
    pub volume: f32,
    /// Number of 20 ms frames buffered by the FerritePlayer engine.
    pub buffer_frames: usize,
}

impl Default for PcmOptions {
    fn default() -> Self {
        Self {
            start_at: Duration::ZERO,
            volume: 1.0,
            buffer_frames: PlayerConfig::default().buffer_frames,
        }
    }
}

/// A prepared input and its FerritePlayer metadata and events.
pub struct PreparedTrack {
    pub input: songbird::input::Input,
    pub metadata: TrackMetadata,
    /// Events describe FerritePlayer's production of audio. Listen to Songbird's
    /// track events to observe when the mixer finishes consuming it.
    pub events: PlaybackEvents,
}

/// Start a FerritePlayer session and return an input for Songbird's driver.
///
/// This awaits the first PCM block so that initial source and decode errors are
/// reported before submitting the input to Songbird. Once submitted, control
/// playback with the Songbird track handle. To seek, prepare another input at
/// the desired position and replace the track. Dropping the input cancels any
/// remaining FerritePlayer work. FerritePlayer's source-access policy applies.
///
/// The input uses 48 kHz, interleaved stereo f32 PCM in 20 ms blocks. Use
/// Songbird's stereo mixer mode to preserve stereo. Songbird performs the
/// Opus encode, and its track gain applies on top of the initial gain here.
///
/// Call this from a Tokio runtime.
pub async fn prepare_pcm(
    manager: &AudioPlayerManager,
    input: &Input,
    options: PcmOptions,
) -> Result<PreparedTrack> {
    let mut player = manager.create_player(PlayerConfig {
        format: DISCORD_FORMAT,
        output: Output::Pcm,
        frame_duration_ms: 20,
        buffer_frames: options.buffer_frames,
    })?;
    player.set_volume(options.volume)?;
    let events = player.subscribe();
    let metadata = player.play_from(input, options.start_at).await?;
    let first = next_pcm(&mut player).await?;

    let (sender, receiver) = mpsc::channel(1);
    if first.is_some() {
        tokio::spawn(async move { forward_pcm(player, sender).await });
    }
    let source = PcmSource {
        current: Cursor::new(first.unwrap_or_default()),
        receiver,
    };
    let input = RawAdapter::new(
        source,
        DISCORD_FORMAT.sample_rate,
        u32::from(DISCORD_FORMAT.channels),
    )
    .into();

    Ok(PreparedTrack {
        input,
        metadata,
        events,
    })
}

async fn next_pcm(player: &mut Player) -> Result<Option<Vec<u8>>> {
    let Some(frame) = player.next_frame().await? else {
        return Ok(None);
    };
    let FrameData::Pcm(samples) = frame.data else {
        return Err(io::Error::other("FerritePlayer returned a non-PCM frame").into());
    };
    let mut bytes = Vec::with_capacity(samples.len() * size_of::<f32>());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(Some(bytes))
}

async fn forward_pcm(mut player: Player, sender: mpsc::Sender<Result<Vec<u8>>>) {
    loop {
        // Reserve the single bridge slot before asking the engine for more
        // audio. Dropping the reader also cancels a stalled frame request.
        let Ok(permit) = sender.reserve().await else {
            return;
        };
        let frame = tokio::select! {
            _ = sender.closed() => return,
            frame = next_pcm(&mut player) => frame,
        };
        match frame {
            Ok(Some(bytes)) => permit.send(Ok(bytes)),
            Ok(None) => return,
            Err(error) => {
                permit.send(Err(error));
                return;
            }
        }
    }
}

struct PcmSource {
    current: Cursor<Vec<u8>>,
    receiver: mpsc::Receiver<Result<Vec<u8>>>,
}

impl Read for PcmSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.current.read(buf)?;
        if n != 0 {
            return Ok(n);
        }

        // Songbird's synchronous reader runs during blocking preparation and
        // on its mixer workers. The audio producer runs in a Tokio task.
        match self.receiver.blocking_recv() {
            Some(Ok(bytes)) => {
                self.current = Cursor::new(bytes);
                self.current.read(buf)
            }
            Some(Err(error)) => Err(io::Error::other(error)),
            None => Ok(0),
        }
    }
}

impl Seek for PcmSource {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl MediaSource for PcmSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}
