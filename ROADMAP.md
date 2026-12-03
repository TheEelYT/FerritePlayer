# Roadmap

## v0.1.0 · Core audio engine

- [x] Cargo workspace, Apache-2.0 licensing, dependency audit, CI configuration, and manual test instructions.
- [x] Independent players, shared worker and stream budgets, explicit source inputs, custom sources, technical metadata, and lifecycle events.
- [x] WAV and FLAC decoding, PCM and optional Opus output, channel conversion, sinc resampling, and volume.
- [x] Local file input, direct HTTP(S) streaming with backpressure, and a device playback CLI.
- [x] Play, stop, pause, resume, replacement, frame position, and cooperative cancellation.
- [x] Complete all six manual Windows checks, including extended WAV and FLAC listening tests and Ctrl+C.
- [x] Verify hosted Windows, Linux, and macOS CI.
- [x] Decode local and streamed MP3 with generated CBR and VBR fixtures, bounded tag skipping, and trimming from usable encoder timing metadata.
- [x] Complete the Windows MP3 listening and CLI checks.
- [x] Evaluate permissive codec and container candidates for the next formats. Record licensing and streaming trade-offs in the dependency notes.
- [x] Add repeated concurrent playback, HTTP timeout coverage, and seeded mutation checks for malformed media.
- [x] Implement local WAV, FLAC, and MP3 seeking, including an initial CLI start offset.
- [x] Complete the Windows local seek listening and CLI checks.
- [x] Support validated byte-range seeking for HTTP WAV.
- [x] Expose bounded MP3 and FLAC text tags, frame stall/recovery events, and device underrun reporting.
- [x] Complete the Windows 0.1.0 candidate checks.
- [x] Obtain explicit approval for the 0.1.0 release.

## v0.2.0 · Discord integration

- [x] Add an opt-in Songbird PCM adapter and test generated stereo, mono resampling, independent sessions, and cancellation without a voice connection.
- [x] Verify basic PCM playback in a live Songbird call using the separate Rust bot.
- [x] Decode mono and stereo Ogg Opus with output gain, pre-skip, end trimming, and bounded local and HTTP reads.
- [x] Verify both Ogg Opus stereo channels in a live Discord call through the Songbird PCM adapter.
- Compare PCM with the Opus path once implemented and verify packet timing and processing costs.
- Add a volume command to set a permanent volume for the bot in the current guild. eg. /volume 0.5
- [x] Hand verified 20 ms local stereo Ogg Opus packets to Songbird and use FerritePlayer PCM when source timing, gain, or start offsets require it.
- [x] Verify live Discord playback with source Opus, normally trimmed PCM, and half-gain PCM using Stevebot.
- Keep direct packet capture, live mixer changes, and multi-player lifecycle checks as follow-up integration coverage.
- [x] Prepare a local 0.2.0 release candidate from the verified stereo PCM and source Opus paths.
- Obtain explicit approval before publishing 0.2.0.

## v0.3.0 · Online sources

- Evaluate eligible native YouTube, YouTube Music, and SoundCloud sources and add search, playlists, and bounded metadata handling.
- Improve HTTP retry and URL recovery. Evaluate internet radio/ICY, HLS, Bandcamp, and service metadata matching for Spotify, Apple Music, and Deezer.

### YouTube proxy support

- Accept an optional HTTP or HTTPS proxy URL through FerritePlayer's YouTube source configuration and through the standard HTTP proxy environment variables. Give an explicit setting precedence. Support the scheme-specific HTTP_PROXY and HTTPS_PROXY variables and their lowercase forms, with ALL_PROXY as the shared fallback. An unconfigured source supports direct operation on Linux.
- Apply the selected proxy policy to metadata requests, stream resolution, media downloads, and any redirects, retries, or range requests. Invalid proxy configuration, connection failures, and proxy authentication failures must produce clear errors. A conflicting NO_PROXY rule must surface explicitly when it would send any part of a proxied YouTube request direct.
- Keep proxy endpoints operator-controlled. A private address is valid for a configured proxy endpoint while media destinations and redirect targets still follow the public-network policy. Preserve HTTPS certificate checks, redirect restrictions, and address validation where the destination is resolved and connected. A local DNS check alone cannot validate an address chosen by the proxy.
- Verify both configuration methods with a recording proxy and confirm that all stages use it. Repeat with the proxy unavailable and verify that the source returns an error with no direct origin traffic. Exercise blocked destinations and redirects through the proxy, and verify normal Linux operation with proxy settings unset. Keep proxy addresses, credentials, and signed media URLs out of committed examples and logs.

## v0.4.0 · Advanced processing

- Extensible runtime filters, normalization, ReplayGain, 15-band EQ, timescale, modulation, channel mixing, panning, compression, limiting, gapless playback, and crossfade.

## v0.5.0 · Performance and stability

- Build a reproducible LavaPlayer comparison at equivalent source, output format, timing, gain, and codec settings. Keep passthrough and transcoding measurements separate.
- Record hardware, OS, toolchains, fixture hashes, warm-up, sample counts, and concurrent player counts. Collect idle memory, per-player memory, CPU, track and first-frame latency, seek latency, concurrency capacity, underruns, throughput, and post-playback cleanup.
- Exercise long-running and interrupted network playback with profiling, load tests, and coverage-guided decoder fuzzing. Refine the target of hundreds of players on suitable hardware using measured results.

## v1.0.0 · Production readiness

- Stabilize the API, verify supported targets and integrations, complete diagnostics and documentation, and prepare a reproducible crates.io and GitHub release process.
