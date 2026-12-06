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
- [x] Prepare the 0.2.0 release candidate from the verified stereo PCM and source Opus paths and pass hosted Windows, Linux, and macOS CI.
- [x] Publish the approved v0.2.0 release.

## v0.3.0 · Online sources

### 1. Shared HTTP(S) proxy support

- [x] Use one shared web transport and an operator-controlled HTTP(S) proxy policy for every web source. This includes direct URLs and future metadata, stream resolution, downloads, redirects, retries, playlists, and range requests.
- [x] Accept an explicit proxy URL and standard HTTP_PROXY, HTTPS_PROXY, ALL_PROXY, and NO_PROXY environment variables and their lowercase forms. Give explicit proxy URLs precedence over environment proxy URLs. When proxy routing is enabled, fail on route gaps, matching exclusions, authentication failures, and unavailable proxies without retrying the origin directly.
- [x] Permit operator-selected private proxy endpoints while enforcing the existing public origin policy and redirect checks. Pin CONNECT to a validated origin address and retain TLS hostname and certificate validation. Keep proxy addresses, credentials, and signed media URLs out of committed examples and logs.
- [x] Verify the shared transport with a recording proxy and test the operator's forward proxy with a direct HTTPS fixture. Verify direct playback with proxy settings unset.

### 2. Online source integrations

- Begin YouTube testing after shared proxy routing passes verification. Use the shared transport throughout every web source, including metadata and media requests.
- [x] Decode WebM/Matroska Opus with the existing libopus decoder. Verify generated mono and stereo fixtures locally and over HTTP, including audio in a video container, timing, and truncated input.
- [x] Decode fast-start MP4/M4A and self-contained fragmented MP4 with AAC-LC. Verify local and streamed playback with generated fixtures and audit the dependency licenses.
- [x] Verify WebM selection and AAC fallback through the separate FerriteYTSource project with generated proxy fixtures.
- Verify both formats through FerriteYTSource using live authorized media URLs.
- Add accurate AAC edit-list timing and evaluate seekable MP4 files with metadata at the end.
- Evaluate eligible SoundCloud sources and add search, playlists, and bounded metadata handling.
- [x] Support direct HTTP(S) internet radio with ICY metadata stripping and station names.
- [x] Add per-playback HTTP transfer budgets across seeks and shared managed HTTP access for registered sources.
- Add live ICY song titles and evaluate station playlist formats alongside HLS.
- Improve HTTP retry and URL recovery. Evaluate Bandcamp and service metadata matching for Spotify, Apple Music, and Deezer.

## v0.4.0 · Advanced processing

- Extensible runtime filters, normalization, ReplayGain, 15-band EQ, timescale, modulation, channel mixing, panning, compression, limiting, gapless playback, and crossfade.

## v0.5.0 · Performance and stability

- Build a reproducible LavaPlayer comparison at equivalent source, output format, timing, gain, and codec settings. Keep passthrough and transcoding measurements separate.
- Record hardware, OS, toolchains, fixture hashes, warm-up, sample counts, and concurrent player counts. Collect idle memory, per-player memory, CPU, track and first-frame latency, seek latency, concurrency capacity, underruns, throughput, and post-playback cleanup.
- Exercise long-running and interrupted network playback with profiling, load tests, and coverage-guided decoder fuzzing. Refine the target of hundreds of players on suitable hardware using measured results.

## v1.0.0 · Production readiness

- Stabilize the API, verify supported targets and integrations, complete diagnostics and documentation, and prepare a reproducible crates.io and GitHub release process.
