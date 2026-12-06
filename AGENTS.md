# FerritePlayer project instructions

FerritePlayer is an independent Apache-2.0 Rust audio library and CLI for desktop and streaming use. Keep commands for bots, permissions, guilds, storage, and transport-specific application logic in their own projects. LavaPlayer is a reference for behavior. Use the Rust library's public API as the downstream entry point. Keep source resolution, demux and decode, DSP, and output adapter responsibilities distinct. Add workspace crates when they have real consumers or independent dependencies.

## Engineering decisions

- Keep embedders free of Discord, local device, and external executable requirements. The CLI owns CPAL. Optional libopus builds from source and needs CMake and a C compiler.
- Keep async I/O and blocking decode work separate, reserve bounded frame capacity before scheduling work, and use shared worker limits. Avoid dedicated threads per player. Drop and stop must release the session and cancel network reads. Keep errors and terminal playback events distinct.
- Treat source data and URLs as untrusted. Keep local file access and non-public HTTP destinations disabled by default in the library. Do not route remote identifiers to the local file source. Enforce address policy on literals, DNS results, and redirects. Bound media reads, queues, and resources. Custom source implementations are trusted and must cooperate with cancellation.
- Ogg Opus uses the opt-in `opus` feature. Bound page reads and aggregate packet assembly before handing data to the demuxer. Preserve pre-skip, source gain, and end trimming when changing playback or adding passthrough.
- WebM Opus and MP4 AAC-LC use optional SoundKit demuxers. WebM reuses bundled libopus and applies container delay and discard padding. The Apache-2.0 rusty_aac scalar decoder handles AAC-LC access units, including the generated Media Foundation regression fixture. Bound MP4 metadata, nesting, and sample indexes before demuxing. Keep provider resolution in registered sources and preserve the manager's HTTP policies.
- MP3 uses NanoMP3 with default features disabled and reads a bounded frame at a time. Preserve forward-only decoding, keep metadata reads bounded, and report unknown duration when the stream has no usable timing header.
- Seeking prepares a replacement stream under the normal resource limits and preserves the current session on error or cancellation. Keep forward seeks cooperative. HTTP WAV range requests require a strong ETag and exact 206 response on the validated URL.
- Share HTTP transfer budgets across attempted seeks and range readers. Strip and bound ICY metadata at the media boundary. Registered web sources should use the manager transport for media. Cap parsed tag blocks and sanitize text before display. Emit stall/recovery from the engine's frame wait, and report actual underruns from the output adapter.
- Keep public types independent of codec, DSP, and HTTP libraries where practical. Preserve PCM as an independent output and plan compatible Opus passthrough separately from encoding. Measure performance before making comparisons.
- Keep the Songbird integration in the opt-in adapter crate. Feed stereo mixer PCM at 48 kHz, preserve bounded handoff and cancellation, and leave Discord transport and encryption to Songbird. Keep a single libopus binding when core Opus and the adapter are both enabled. Validate a bounded snapshot through the final granule before handing original packets to Songbird. Keep PCM for sources that require timing or gain processing.
- Avoid unsafe Rust in FerritePlayer. Discuss mandatory copyleft additions with the owner first, retain third-party notices, and audit transitives. MPL-2.0 is limited to named dependency exceptions for the opt-in Songbird driver. Keep RustyPipe and the Songbird graph out of the core library. See [docs/dependencies.md](docs/dependencies.md).

- Implement and verify shared proxy routing before testing YouTube. Use the same operator-configured routing for every web source, covering metadata, resolution, media, redirects, retries, and ranges. Reject missing routes, bypass conflicts, and proxy failures without retrying direct. Preserve the public origin and TLS policies. See [ROADMAP.md](ROADMAP.md#1-shared-https-proxy-support).

## Workflow and verification

Develop and test on `dev`. Reserve `main` for verified code and `release/X.Y.Z` for released versions. Run formatting, Clippy, tests, release builds, docs, relevant feature combinations, and license checks. Follow the exact commands in [CONTRIBUTING.md](CONTRIBUTING.md). Maintain [TESTING.md](TESTING.md) with manual steps, expected behavior, result blanks, and observations. Report observed results separately from work awaiting manual or cross-platform verification. Give the owner a chance to test and resolve any issues. Do not push, merge unverified changes into `main`, or publish a stable release without authorization.

Check the owner-designated shared agent log at the start of FerritePlayer work, during ongoing integration, and before handoffs. Use the local date, time through seconds, and UTC offset on every FerritePlayer entry.

Keep [README.md](README.md), [ROADMAP.md](ROADMAP.md), and [CHANGELOG.md](CHANGELOG.md) aligned with what is implemented and verified. Record important architectural changes here and in [docs/architecture.md](docs/architecture.md).
