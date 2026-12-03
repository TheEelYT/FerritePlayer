# FerritePlayer for Songbird

The `ferrite-songbird` adapter feeds 48 kHz stereo PCM into an existing [Songbird](https://github.com/serenity-rs/songbird) voice driver. FerritePlayer decodes, resamples, and applies initial gain. Songbird controls track output, mixes, encodes Opus, and handles the voice connection.

From an application next to a local FerritePlayer checkout:

```toml
[dependencies]
ferrite-player = { path = "../FerritePlayer/crates/ferrite-player" }
ferrite-songbird = { path = "../FerritePlayer/crates/ferrite-songbird", features = ["driver"] }
songbird = { version = "0.6.1", default-features = false, features = ["driver", "native", "tungstenite"] }
```

The `driver` feature needs CMake and a C compiler for bundled libopus. On Linux the native TLS feature needs OpenSSL development files and pkg-config. The adapter has no default features. It selects Songbird's `tungstenite` WebSocket backend. Use that backend in the application as well, since Songbird requires a single WebSocket backend. See the [license notes](../../docs/dependencies.md#optional-songbird-driver) before redistributing builds that enable it.

Call this from Tokio with the application's FerritePlayer manager and connected driver:

```rust,no_run
use ferrite_player::{AudioPlayerManager, Input};
use ferrite_songbird::{PcmOptions, PreparedTrack, prepare_pcm};
use songbird::{Driver, tracks::TrackHandle};

async fn play(
    manager: &AudioPlayerManager,
    driver: &mut Driver,
    source: &Input,
) -> ferrite_player::Result<TrackHandle> {
    // Prepare before acquiring a shared Songbird call lock.
    let PreparedTrack { input, .. } = prepare_pcm(manager, source, PcmOptions::default()).await?;
    Ok(driver.play_only_input(input))
}
```

Use Songbird's stereo mixer mode to keep the source's stereo separation. Configure it with `songbird::Config::default().mix_mode(songbird::driver::MixMode::Stereo)` when initializing the driver. Use the Songbird track handle for pause, resume, stop, and mixer volume. To seek, prepare a replacement with `PcmOptions::start_at`, then use `play_only_input` on success. It replaces the current tracks, so use `play_input` when you intend to mix. A replacement needs temporary capacity for a second FerritePlayer session.

FerritePlayer applies the manager's source policies and limits, including the local-file policy. For callers that acquire a Songbird call lock, await preparation before acquiring it. Use `PreparedTrack::metadata` to display source metadata. Use the FerritePlayer events for source stalls, failures, and completion of PCM production, and Songbird track events for mixer completion. A stalled source can delay a synchronous mixer read until more samples arrive or the source times out. PCM is available with the `driver` feature.

## Opt in to source Opus

Enable `features = ["passthrough"]` on `ferrite-songbird` and call `prepare_audio` with the same arguments you pass to `prepare_pcm`. It returns the input, source metadata, an `AudioPath` telling you what was prepared, and optional FerritePlayer PCM events. Use Songbird's track events for playback completion.

```rust,no_run
# #[cfg(feature = "passthrough")]
# async fn play(
#     manager: &ferrite_player::AudioPlayerManager,
#     driver: &mut songbird::Driver,
#     source: &ferrite_player::Input,
# ) -> ferrite_player::Result<()> {
use ferrite_songbird::{PcmOptions, prepare_audio};

let track = prepare_audio(manager, source, PcmOptions::default()).await?;
println!("Prepared {:?}", track.path);
let handle = driver.play_only_input(track.input);
# let _ = handle;
# Ok(())
# }
```

Use stereo mixer mode. `AudioPath::SourceOpus` means FerritePlayer supplied the original packets. Songbird chooses forwarding or decode and mix as it plays. A gain other than unity or another active track can make Songbird mix. FerritePlayer selects PCM up front for nonzero start offsets, non-unity initial gain, HTTP/custom input, or a source with incompatible packet timing, pre-skip, output gain, or end trim. The source Opus snapshot is limited to eligible local files with at most 60 seconds and 1 MiB of encoded packets. Preparing a PCM fallback can reopen a local file.
