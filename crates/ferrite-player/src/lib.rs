//! FerritePlayer decodes bounded audio streams into frames for an application-owned output.
//!
//! Use [AudioPlayerManager] to share sources and worker budgets between players.
//! [Player::next_frame] yields frames as quickly as downstream accepts them. The
//! output adapter owns pacing and reports its own device or transport latency.
//!
//! ```no_run
//! use ferrite_player::{AudioPlayerManager, FrameData, Input, ManagerConfig, PlayerConfig};
//!
//! #[tokio::main(flavor = "current_thread")]
//! async fn main() -> ferrite_player::Result<()> {
//!     let manager = AudioPlayerManager::new(ManagerConfig {
//!         allow_local_files: true,
//!         ..ManagerConfig::default()
//!     })?;
//!     let mut player = manager.create_player(PlayerConfig::default())?;
//!     let track = player.play(&Input::File("song.flac".into())).await?;
//!     let mut samples_delivered = 0;
//!     while let Some(frame) = player.next_frame().await? {
//!         if let FrameData::Pcm(samples) = frame.data {
//!             // Send the interleaved samples to your application's output adapter.
//!             samples_delivered += samples.len();
//!         }
//!     }
//!     println!("{:?}: {samples_delivered} samples", track.container);
//!     Ok(())
//! }
//! ```

#![forbid(unsafe_code)]

mod dsp;
#[cfg(feature = "http")]
mod http;
#[cfg(feature = "http")]
pub use http::WebProxy;
mod media;
mod mp3;
#[cfg(feature = "opus")]
mod ogg_opus;
#[cfg(any(feature = "webm", feature = "aac"))]
mod packet_audio;
mod player;
mod source;
mod tags;

use std::{io, time::Duration};

#[cfg(feature = "opus")]
pub use player::StereoOpusTrack;
pub use player::{
    AudioPlayerManager, EventReceiveError, ManagerConfig, PlaybackEvents, Player, PlayerConfig,
};
pub use source::{
    AudioSource, Input, MediaStream, SourceCancellation, SourceFuture, SourceRequest,
};

/// A FerritePlayer operation result.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors reported by sources, decoders, and players.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("invalid configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("configured {0} limit reached")]
    Capacity(&'static str),
    #[error("no registered source accepts the input")]
    UnsupportedSource,
    #[error("local file access is disabled or the input is not a regular file")]
    LocalFileDenied,
    #[error("HTTP media exceeded its {limit}-byte transfer limit")]
    HttpByteLimit { limit: u64 },
    #[error("source failed: {0}")]
    Source(String),
    #[error("input format is not supported by this build")]
    UnsupportedFormat,
    #[error("unsupported stream: {0}")]
    UnsupportedStream(&'static str),
    #[error("media decoding failed: {0}")]
    Decode(String),
    #[error("audio conversion failed: {0}")]
    Conversion(String),
    #[error("Opus output failed: {0}")]
    Opus(String),
    #[error("input/output failed: {0}")]
    Io(#[from] io::Error),
    #[error("no active track to seek")]
    NoActiveTrack,
    #[error("seeking requires a local file or a range-capable HTTP WAV")]
    SeekUnsupported,
    #[error("seek position is outside the audio stream")]
    SeekOutOfRange,
    #[error("playback is paused")]
    Paused,
    #[error("operation cancelled")]
    Cancelled,
    #[error("audio worker failed: {0}")]
    Worker(String),
}

/// The container detected from the stream header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Container {
    Wav,
    Flac,
    Mp3,
    OggOpus,
    /// Opus audio in a WebM or Matroska container.
    WebmOpus,
    /// AAC-LC audio in an ISO MP4 container.
    Mp4Aac,
}

/// Displayable text tags. Each value is limited to 256 Unicode characters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The station name supplied by an HTTP radio server, when present.
    pub station: Option<String>,
}

/// Metadata available after reading the stream header.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackMetadata {
    pub container: Container,
    pub sample_rate: u32,
    pub channels: u16,
    /// Source bit depth for WAV and FLAC, or decoded f32 precision for lossy formats.
    pub bits_per_sample: u16,
    pub duration: Option<Duration>,
    pub tags: TrackTags,
}

impl TrackMetadata {
    /// The bit depth encoded in the source, when the format has one.
    pub fn source_bits_per_sample(&self) -> Option<u16> {
        matches!(self.container, Container::Wav | Container::Flac).then_some(self.bits_per_sample)
    }
}

/// Output sample rate and interleaved channel count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// The requested data representation for each output frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Output {
    #[default]
    Pcm,
    /// Raw 20 ms packets at 48 kHz. The encoder uses its default Opus pre-skip.
    #[cfg(feature = "opus")]
    Opus { bitrate: u32 },
}

/// A PCM block or one encoded packet.
#[derive(Debug)]
#[non_exhaustive]
pub enum FrameData {
    /// Interleaved, clipped f32 samples.
    Pcm(Vec<f32>),
    #[cfg(feature = "opus")]
    /// Raw packet without an Ogg container. The final packet may be zero padded.
    Opus(Vec<u8>),
}

/// A block of audio with its offset and valid sample-frame count.
#[derive(Debug)]
#[non_exhaustive]
pub struct AudioFrame {
    pub data: FrameData,
    pub format: AudioFormat,
    pub position: Duration,
    /// Number of valid sample frames, excluding any final Opus packet padding.
    pub sample_frames: usize,
}

/// Observable playback state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
}

/// Events from one player. Slow observers may lag and miss events.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum PlaybackEvent {
    Loaded(TrackMetadata),
    Started,
    Paused,
    Resumed,
    Ended,
    Stopped,
    Replaced,
    /// Discard previously queued audio before consuming frames from this position.
    Seeked {
        position: Duration,
    },
    /// A frame request waited at least 500 ms for audio.
    Stalled {
        position: Duration,
    },
    /// Audio became available after a stall.
    StallRecovered {
        position: Duration,
    },
    /// The output adapter reported sample frames it could not supply in time.
    BufferUnderrun {
        missing_frames: u64,
    },
    Failed {
        message: String,
    },
}

fn duration(frames: u64, sample_rate: u32) -> Duration {
    let rate = u64::from(sample_rate);
    Duration::new(
        frames / rate,
        ((frames % rate) * 1_000_000_000 / rate) as u32,
    )
}
