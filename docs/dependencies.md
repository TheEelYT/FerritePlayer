# Dependencies and third-party notices

The initial graph was reviewed against registry metadata on December 1, 2026. The workspace lockfile records exact versions. CI audits all workspace features across Windows, Linux, and macOS using a permissive allowlist and named exceptions for the optional Songbird driver.

| Selected dependency | License | Role and rationale |
| --- | --- | --- |
| Tokio 1.54.1 and tokio-util 0.7.20 | MIT | Maintained async runtime, bounded channels, semaphores, cancellation, and shared blocking workers. |
| Hound 3.5.1 | Apache-2.0 | Pure Rust WAV parser and writer. Mature with infrequent releases and no runtime dependency. |
| Claxon 0.4.3 | Apache-2.0 | Pure Rust, forward-only FLAC decoding and frame CRC validation. Its release cadence is slow. Keep coverage for malformed streams and reassess as codec requirements grow. |
| NanoMP3 and NanoMP3 Core 0.2.0 | MIT or Apache-2.0 | Pure Rust Layer III decoding plus ID3 and Xing/Info parsing. Both crates declare Rust 1.89 as their minimum. With default features disabled, the graph adds just these two crates and the reader can use bounded, forward-only frame decoding. |
| Rubato 5.1.0 | MIT or Apache-2.0 | Maintained Rust audio resampling. Sinc mode provides band-limited fixed-ratio conversion with reusable buffers. |
| ogg 0.9.2 | BSD-3-Clause | Optional Ogg page validation and packet assembly. FerritePlayer caps packets, enforces stream sequencing, and reuses the Ogg reader's checksum verification. |
| opus2 0.4.0 and libopus_sys 0.3.3 | MIT or Apache-2.0 for the safe wrapper, MIT for the bindings, BSD-3-Clause for libopus | Optional Opus decoding and encoding via Xiph.Org libopus. Songbird uses the same wrapper. Both paths enable the bundled native build, which uses CMake and a C compiler. |
| Reqwest 0.13.5 and url 2.5.9 | MIT or Apache-2.0 | Maintained async HTTP streaming and URL parsing. TLS uses Schannel on Windows, platform security frameworks on macOS, and OpenSSL on Linux. |
| CPAL 0.18.2 and rtrb 0.4.1 | Apache-2.0 and MIT or Apache-2.0, respectively | CLI-only platform audio and a fixed-capacity single-producer/single-consumer ring for the callback. |
| Thiserror 2.0.21 | MIT or Apache-2.0 | Structured error definitions without a runtime logging dependency. |

Sources for [Tokio](https://github.com/tokio-rs/tokio), [Hound](https://github.com/ruuda/hound), [Claxon](https://github.com/ruuda/claxon), [NanoMP3](https://docs.rs/crate/nanomp3/0.2.0), [Rubato](https://docs.rs/rubato/5.1.0/rubato/), [ogg](https://github.com/RustAudio/ogg), [opus2](https://docs.rs/crate/opus2/0.4.0), [libopus_sys](https://docs.rs/crate/libopus_sys/0.3.3), [Reqwest](https://docs.rs/reqwest/0.13.5/reqwest/), [native-tls](https://docs.rs/native-tls/latest/native_tls/), [url](https://docs.rs/url/2.5.9/url/), [CPAL](https://docs.rs/crate/cpal/0.18.2), [rtrb](https://docs.rs/rtrb/0.4.1/rtrb/), and [Thiserror](https://github.com/dtolnay/thiserror).

The MP3 decoder is a recent release. Regression tests exercise multiple MPEG versions, CBR and VBR, malformed media, and chunked HTTP playback.

## Optional Songbird driver

The adapter uses Songbird 0.6.1 (ISC) with its driver, native TLS, and tungstenite features. The PCM path enables only Symphonia 0.5.5's PCM codec feature for Songbird's raw f32 input. Symphonia and its PCM/core/metadata crates use MPL-2.0. Songbird uses the Rust implementation of HPKE through its voice transport dependencies. The three enabled HPKE crates are also MPL-2.0. These dependencies are isolated behind `ferrite-songbird/driver`. The base engine retains Hound, Claxon, and NanoMP3 for source decoding.

MPL-2.0 allows combining covered files with proprietary code and requires preserving notices and making the covered source available when distributing executables. The license configuration lists exceptions by package name. Distributors should include the applicable notices and information on obtaining corresponding covered sources. [Songbird](https://docs.rs/crate/songbird/0.6.1) · [Mozilla MPL FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)

## Reviewed and deferred

- Symphonia 0.6.1 is an actively maintained, cross-platform multiplexed demuxer and decoder framework under MPL-2.0. Mozilla describes how the file-level license permits combining it with proprietary code and sets source-availability and notice requirements when distributing binaries. Discuss those obligations with the owner before making it a required dependency. Hound, Claxon, and NanoMP3 cover current formats. [Symphonia](https://docs.rs/crate/symphonia/0.6.1) · [Mozilla MPL FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)
- RustyPipe 0.11.4 is a Rust client for YouTube and YouTube Music under GPL-3.0. Its API coverage warrants tracking, but embedding it would require a licensing and service-access decision. [RustyPipe project](https://codeberg.org/ThetaDev/rustypipe)
- Tracing 0.1.44 (MIT) is present transitively via HTTP dependencies. Direct instrumentation can be added when there are useful lifecycle metrics to emit. Criterion 0.8.2 (Apache-2.0 or MIT) is a candidate for the reproducible benchmark suite. [Tracing](https://github.com/tokio-rs/tracing) · [Criterion](https://docs.rs/crate/criterion/0.8.2)
## Notices

Source dependencies are fetched through Cargo with their upstream license texts. The optional Opus build links bundled third-party C code. Its [upstream libopus copyright and patent notices](licenses/libopus-COPYING.txt) and the [bindings' license](licenses/libopus_sys-LICENSE.txt) are preserved here. The optional Ogg dependency retains its [BSD-3-Clause notice](licenses/ogg-LICENSE.txt). The [previous bindings' notice](licenses/opusic-sys-LICENSE.txt) is retained for the 0.1.0 release. A binary redistribution should include the applicable notices and license texts for its resolved dependency graph.


## Next format candidates

The source engine supports WAV, FLAC, and MP3, plus optional Ogg Opus. These candidates cover future formats.

| Format | Candidate and license | Decision |
| --- | --- | --- |
| AIFF and AIFF-C | AIFC 0.7.0, MIT or Apache-2.0 | Best next isolated decoder. The single-pass Rust reader fits the current input contract. Test declared sizes, format variations, and physical sample widths before enabling. [AIFC](https://github.com/karip/aifc) |
| Ogg Vorbis | Lewton 0.10.2, MIT or Apache-2.0, with the BSD-3-Clause Ogg reader | A practical pure-Rust path with an older decoder release. Verify bounded packets, chained streams, granule positions, and forward-only input behavior. [Lewton](https://docs.rs/crate/lewton/0.10.2) · [Ogg](https://github.com/RustAudio/ogg) |
| Wider Opus support | Xiph.Org libopus | Reuse the existing codec for other containers. Verify the container timing and channel mapping before enabling packet passthrough. [libopus](https://github.com/xiph/opus) |
| WebM | matroska-demuxer 0.8.1, Zlib or MIT or Apache-2.0 | Evaluate its track and seek behavior under bounded readers, then pair with an Opus or Vorbis decoder. [matroska-demuxer](https://github.com/hasenbanck/matroska-demuxer) |
| ALAC and MP4/M4A | alac 0.5.0, MIT or Apache-2.0. Its default MP4 helper pulls in the MPL-2.0 mp4parse. | Consider ALAC packet decoding with the default MP4 feature disabled. Select and audit a container parser separately. Validate streaming for media with metadata at the end. [ALAC](https://github.com/ebarnard/alac.rs) · [mp4parse](https://github.com/mozilla/mp4parse-rust) |
| AAC | Symphonia has a maintained AAC-LC path under MPL-2.0. The fdk-aac 0.8.0 wrapper is MIT, and the bundled C library has separate terms. | Keep AAC pending until the decoder, container parser, supported profiles, and redistribution terms are settled. [Symphonia](https://docs.rs/crate/symphonia/0.6.1) · [FDK AAC binding license](https://docs.rs/crate/fdk-aac/0.8.0) |
