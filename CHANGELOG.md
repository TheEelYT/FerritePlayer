# Changelog

## 0.3.0 (unreleased)

- Added shared HTTP(S) proxy routing for web requests, including redirects and validated byte ranges. The CLI reads standard environment settings and accepts an explicit proxy URL.
- Added optional cumulative HTTP media limits shared across range requests and seeks, with a typed limit error and cancellation of the response body.
- Added direct HTTP Icecast and ICY input with bounded metadata stripping and station names.
- Added `SourceRequest::open_http` so registered sources can open media with the manager's shared proxy, destination, cancellation, and transfer limits.
- Added optional WebM/Matroska Opus and MP4/M4A AAC-LC decoding for local files, registered sources, and direct HTTP streams. MP4 supports fast-start files and self-contained fragmented files, including AAC-LC streams encoded by Windows Media Foundation.

## 0.2.0

- Added the optional `ferrite-songbird` PCM adapter with bounded handoff, startup offsets, and independent track events.
- Unified optional FerritePlayer and Songbird Opus encoding on the same bundled libopus binding.
- Added opt-in Ogg Opus decoding for mono and stereo local files, direct HTTP streams, and custom sources. Local seeking decodes forward, and playback honors source gain and sample trimming.
- Added opt-in Songbird passthrough for bounded, compatible local stereo Ogg Opus. Other inputs use the PCM path.

## 0.1.0

- Established the Apache-2.0 Cargo workspace with the embeddable `ferrite-player` library and `ferrite-cli`.
- Added WAV and native FLAC playback from local files, direct HTTP(S), and custom sources. Exposed technical metadata, playback position, and lifecycle events.
- Added bounded per-player buffering, cancellation, pause, resume, stop, replacement, and independent volume. Added sinc resampling and mono/stereo conversion.
- Added interleaved f32 PCM with device playback and optional libopus packet encoding.
- Added CLI probing, generated test tones, and headless pipeline timing.
- Added generated audio tests, local HTTP streaming and cancellation tests, and cross-platform CI and license checks.
- Added native MP3 decoding for local files and direct HTTP(S), with CBR and VBR support, duration from Xing/Info headers, and trimming when LAME-compatible timing metadata is available.
- Added local playback start offsets and in-session seeking for WAV, FLAC, and MP3. The CLI accepts `--start` for playback and headless benchmarks.


- Added conditional HTTP WAV seeking with verified byte ranges and strong ETags. Invalid range responses preserve the previous session.
- Added bounded MP3 and FLAC title, artist, and album extraction, playback stall/recovery events, and output underrun diagnostics.
- Added regression tests for HTTP behavior, concurrent sessions, and malformed media.
