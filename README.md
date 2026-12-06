# FerritePlayer

A lightweight, high-performance, extensible audio player library written in Rust, inspired by LavaPlayer. Designed for Discord music bots and general-purpose audio streaming.

FerritePlayer 0.3.0 plays mono and stereo WAV, native FLAC, and MP3 files and streams, with optional Ogg Opus, WebM/Matroska Opus, and MP4/M4A AAC-LC input. FerritePlayer owns decoding, resampling, channel conversion, and bounded buffering. Your application consumes PCM frames or enables the optional Opus encoder. A standalone CLI plays audio through your default device and can probe inputs or measure decode throughput.

## Build and listen

Use Rust 1.89 or newer. On Windows, install the Visual Studio **Desktop development with C++** workload and use the MSVC Rust toolchain. On Ubuntu, the default workspace build uses `pkg-config`, `libasound2-dev`, and `libssl-dev`. The CLI targets WASAPI on Windows, ALSA on Linux, and Core Audio on macOS 14.2 or newer.

```powershell
cargo build --workspace --release --locked
cargo run --release -p ferrite-cli -- generate-tone target/tone.wav
cargo run --release -p ferrite-cli -- play --volume 0.5 target/tone.wav
cargo run --release -p ferrite-cli -- play --start 30 "song.flac"
cargo run --release -p ferrite-cli -- probe "song.mp3"
cargo run --release -p ferrite-cli -- benchmark "song.flac"
```

`play`, `probe`, and `benchmark` also accept direct HTTP(S) URLs serving supported audio. The CLI exposes `--allow-private-http` for trusted local testing. Ctrl+C cancels processing or playback. The benchmark measures one run of the pipeline without playing it through a device. See [TESTING.md](TESTING.md) for reproducible Windows steps and expected results.

## Web proxies in 0.3.0

The CLI reads HTTP_PROXY, HTTPS_PROXY, ALL_PROXY, and NO_PROXY and their lowercase forms for web inputs. Use `--web-proxy URL` to supply an HTTP or HTTPS proxy explicitly. A configured proxy must allow CONNECT to the origin port, typically 443 for HTTPS and 80 for HTTP. Route gaps, bypass exclusions, and proxy failures return errors. Private proxy endpoints are allowed under the operator's configuration, with the existing origin checks still applied. See [TESTING.md](TESTING.md#030-shared-web-proxy) for a Windows listening and failure check.

In a Rust application, use `AudioPlayerManager::new_with_web_proxy` with `WebProxy::FromEnvironment` or `WebProxy::Url` to enable routing. `AudioPlayerManager::new` uses direct connections, suitable for a deployment with no proxy.

## Internet radio and transfer limits in 0.3.0

Pass a direct HTTP(S) MP3 station URL to `play`, `probe`, or `benchmark`. FerritePlayer reads the `icy-name` station label when available and removes in-band ICY metadata before decoding. ICY playback streams forward. Live song titles, playlist resolution, and legacy ICY status lines are outside this update.

Set `ManagerConfig::max_http_bytes` to a nonzero byte count, or pass `--max-http-bytes BYTES` on the CLI. The per-track limit counts HTTP media body bytes across seeks and range responses, including buffered data and ICY metadata. A fresh play request gets its own budget. A registered source can use `SourceRequest::open_http` to share the manager's web routing and these limits. See the [radio and limit checks](TESTING.md#030-internet-radio-and-http-limits).

## WebM/Opus and MP4/AAC-LC in 0.3.0

Enable `webm` or `aac` in Cargo to open these formats from local files, direct HTTP(S), or registered sources. The `webm` feature also enables bundled libopus. The `aac` feature uses a Rust AAC-LC decoder. For example, run `cargo run -p ferrite-cli --release --features webm,aac -- play "song.webm"`. See [Windows verification](TESTING.md#030-webmopus-and-mp4aac-lc).

## Songbird adapter

The 0.2.0 release introduced an opt-in `ferrite-songbird` adapter. Feed 48 kHz stereo PCM from FerritePlayer to Songbird for mixing and voice transport, or enable `passthrough` for compatible local Ogg Opus inputs. See the [integration example and build requirements](crates/ferrite-songbird/README.md).

## Embed the library

Depend on the GitHub release tag from Cargo.

```toml
[dependencies]
ferrite-player = { git = "https://github.com/TheEelYT/FerritePlayer.git", tag = "v0.3.0" }
```

For a local checkout, use its library crate as a path dependency.

```toml
[dependencies]
ferrite-player = { path = "path/to/FerritePlayer/crates/ferrite-player" }
```

Create an `AudioPlayerManager` inside a Tokio application, call `create_player`, start an explicit `Input`, and consume `Player::next_frame`. Each player has independent state and shares the manager's worker and source limits. The [crate documentation](crates/ferrite-player/src/lib.rs) includes a minimal example. The default library feature is `http`. Disable default features for local/custom PCM use without HTTP or device dependencies.

Enable `opus` for Ogg Opus input and raw 20 ms libopus output. CMake and a C compiler are build-time requirements for that feature. See [CONTRIBUTING.md](CONTRIBUTING.md) for Visual Studio's bundled CMake path. Fetching dependencies requires network access on a fresh checkout. Playback runs without Java, FFmpeg, Python, or yt-dlp.

| Format | 0.3.0 support |
| --- | --- |
| RIFF WAV | Mono/stereo integer PCM (8, 16, 24, or 32 bit) and 32-bit IEEE float, 8–192 kHz |
| Native FLAC | Mono/stereo, 8–192 kHz, verified with 16-bit mono and 24-bit stereo fixtures |
| MP3 (MPEG Layer III) | Mono/stereo CBR and VBR. Files with usable Xing/Info timing can report duration and trim encoder delay and padding. |
| Ogg Opus | Optional mono/stereo input at 48 kHz with pre-skip, output gain, and end trimming. Raw Opus output packets are also available. |
| WebM/Matroska Opus | Optional mono/stereo Opus at 48 kHz, including audio in a video container. |
| MP4/M4A AAC-LC | Optional mono/stereo AAC-LC in fast-start MP4/M4A and self-contained fragmented MP4. AAC edit-list trimming is pending. |
| Other containers and codecs | Planned or under investigation |

Local WAV, FLAC, MP3, Ogg Opus, WebM Opus, and MP4 AAC-LC support seeking. Pass `--start` with fractional seconds to `play` or `benchmark`, or call `Player::play_from` and `Player::seek` when embedding. WAV usually jumps directly. FLAC, MP3, Opus, MP4 AAC-LC, and 24-bit WAV decode forward to the target, so distant seeks can take longer. HTTP WAV seeking also works with 8-, 16-, or 32-bit WAV and servers that supply byte ranges, a strong ETag, and a known content length. Other HTTP inputs and custom sources stream forward. `probe` and `play` show available title, artist, and album from supported MP3, FLAC, and Ogg Opus tags. Ogg Opus, WebM Opus, and MP4 AAC-LC report unknown duration at probe time. Playback position is measured at frame delivery. See the [roadmap](ROADMAP.md) for HTTP recovery and future formats and integrations.

Licensed under the [Apache License 2.0](LICENSE). See [dependency licenses and notices](docs/dependencies.md).
