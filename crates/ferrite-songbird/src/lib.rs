#![forbid(unsafe_code)]
#![cfg_attr(feature = "driver", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "driver"),
    doc = "Enable the `driver` feature for Songbird PCM input."
)]

#[cfg(feature = "driver")]
mod pcm;
#[cfg(feature = "driver")]
pub use pcm::{PcmOptions, PreparedTrack, prepare_pcm};

#[cfg(feature = "passthrough")]
mod passthrough;
#[cfg(feature = "passthrough")]
pub use passthrough::{AudioPath, PreparedAudio, prepare_audio};
