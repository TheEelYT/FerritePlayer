# Roadmap

## v0.1.0 · Core audio engine (in development)

- [x] Cargo workspace, Apache-2.0 licensing, dependency audit, CI configuration, and manual test instructions.
- [x] Independent players, shared worker and stream budgets, explicit source inputs, custom sources, technical metadata, and lifecycle events.
- [x] WAV and FLAC decoding, PCM and optional Opus output, channel conversion, sinc resampling, and volume.
- [x] Local file input, direct HTTP(S) streaming with backpressure, and a device playback CLI.
- [x] Play, stop, pause, resume, replacement, frame position, and cooperative cancellation.
- [x] Complete all six manual Windows checks, including extended WAV and FLAC listening tests and Ctrl+C.
- [ ] Verify hosted Windows, Linux, and macOS CI.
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

- Implement and test an optional Songbird adapter. Compare PCM and Opus paths, verify packet timing, and avoid duplicate processing under compatible conditions.
- Add compatible Opus passthrough with a tested changeover to PCM. Exercise multiple players, seeking, replacement, and lifecycle edge cases on live voice output.

## v0.3.0 · Online sources

- Evaluate eligible native YouTube, YouTube Music, and SoundCloud sources and add search, playlists, and bounded metadata handling.
- Improve HTTP retry and URL recovery. Evaluate internet radio/ICY, HLS, Bandcamp, and service metadata matching for Spotify, Apple Music, and Deezer.

## v0.4.0 · Advanced processing

- Extensible runtime filters, normalization, ReplayGain, 15-band EQ, timescale, modulation, channel mixing, panning, compression, limiting, gapless playback, and crossfade.

## v0.5.0 · Performance and stability

- Build a reproducible LavaPlayer comparison at equivalent source, output format, timing, gain, and codec settings. Keep passthrough and transcoding measurements separate.
- Record hardware, OS, toolchains, fixture hashes, warm-up, sample counts, and concurrent player counts. Collect idle memory, per-player memory, CPU, track and first-frame latency, seek latency, concurrency capacity, underruns, throughput, and post-playback cleanup.
- Exercise long-running and interrupted network playback with profiling, load tests, and coverage-guided decoder fuzzing. Refine the target of hundreds of players on suitable hardware using measured results.

## v1.0.0 · Production readiness

- Stabilize the API, verify supported targets and integrations, complete diagnostics and documentation, and prepare a reproducible crates.io and GitHub release process.
