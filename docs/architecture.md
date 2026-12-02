# Architecture

The workspace has two crates. `ferrite-player` exposes the API and keeps media, DSP, sources, HTTP, and session orchestration in internal modules. `ferrite-cli` is a separate consumer and owns CPAL and the audio device buffer. Split internal modules into crates when independent build requirements or consumers justify the boundary.

## Stream lifecycle

```text
Explicit input → local, HTTP, or registered source → bounded reader
  → header probe → WAV/FLAC/MP3 decode → mono/stereo conversion → optional resampling
  → gain and clipping → PCM or libopus → bounded frame queue → application output
```

`Input` preserves the caller's decision about the trust boundary. `AudioSource` implements async opening and returns a forward-only `MediaStream`. Its synchronous reads execute within the same worker budget as decoding. `probe` reads technical metadata and closes its stream. `play` opens one session and returns its metadata, avoiding a second fetch on normal playback. Failed replacement keeps the current session active.

The manager caps player handles, open streams, and in-flight blocking jobs using semaphores. Each active session has a bounded channel and an async producer that reserves frame capacity before claiming a worker. A decoder can occupy a worker while waiting on source bytes. Slow sources can delay other jobs up to the configured timeouts. Buffers full of PCM or Opus never hold a worker slot. Dropping the player or stopping the session cancels HTTP work and closes the frame channel. For custom readers, an already-blocked synchronous read can finish when the source releases it. Custom sources must arrange bounded read times.

Position and end events represent delivery of frames to the caller. The CLI separately drains its bounded sample ring and waits for the device's predicted playback timestamp before exiting. Volume updates affect production of new frames. A pause holds delivery and allows the bounded queue to fill. A slow event subscriber can lag and miss events.

## Seeking

`Player::play_from` opens seekable audio at an initial position. `Player::seek` reopens the active track's original absolute path or HTTP input. It prepares a replacement under a spare open-stream slot and swaps sessions only after reaching the target. Failure or cancellation leaves the previous state and frame queue intact. A successful seek drops pending engine frames, preserves pause and gain, and emits `PlaybackEvent::Seeked`. An adapter must discard audio in its own queues and reset an Opus receiver for the new segment. Use stable local files during playback.

The target is rounded up to an output sample boundary. Seeking to the end of a known track creates an empty segment. WAV normally repositions directly, with a short phase-aligned preroll when resampling is active. The WAV decoder's seek offset uses valid bits per sample, so 24-bit WAV follows a decode-forward path that also supports padded samples. FLAC and MP3 decode from the start and discard audio in bounded chunks, releasing the worker between chunks. [Hound WAV reader source](https://docs.rs/crate/hound/3.5.1/source/src/read.rs)

HTTP byte seeking supports 8-, 16-, and 32-bit WAV. The initial response must advertise byte ranges and provide a strong ETag and content length. To seek, the player reopens the input, checks that the representation is still the same, and fetches an identity-coded range with `If-Range`. It validates the `206` status, ETag, and exact byte span. Range requests use the previously validated final URL and reject redirects. A server that ignores the range or changes the representation leaves the old session active. [RFC 9110 HTTP range requests](https://www.rfc-editor.org/rfc/rfc9110.html#name-range-requests)

## Track tags

`TrackMetadata.tags` exposes title, artist, and album when present in ordinary ID3v2.3/2.4 text frames or FLAC Vorbis comments. The engine interprets up to 64 KiB of tag data and retains up to 256 printable characters per field. It skips unsupported ID3 transforms and artwork, and passes only FLAC STREAMINFO to the codec. WAV currently exposes technical metadata.

## MP3 input

The MP3 reader consumes MPEG Layer III frames and feeds the NanoMP3 decoder one complete frame at a time. It skips a leading ID3v2 tag up to 1 MiB and a fixed-length ID3v1 trailer. It uses Xing/Info frame counts for duration and trims leading delay and trailing padding when the stream supplies usable LAME-compatible timing. Duration is unknown if the stream supplies no usable frame count. Frame boundaries let the reader detect truncation and changes in sample rate or channel count without loading the entire file.

Free-format MP3, trailing APE tags, embedded artwork, and recovery after corruption remain outside the current reader's scope.

## Output contracts

PCM is interleaved f32, with one or two channels at configurable rates from 8 through 192 kHz. Frames have an integral number of sample frames at the selected rate and duration. Gain is linear with clipping at full scale. Rubato preserves duration to a whole output sample and discards filter startup delay. The processing path bypasses conversion when the source and requested output already match.

With `opus`, each returned packet represents 20 ms at 48 kHz. Consumers that store a stream need the encoder's lookahead from `Player::opus_lookahead` and the sum of valid source sample frames. A final packet may carry padding or flush the last delayed samples with a valid sample count of zero. The default library output is PCM. The headless CLI uses 128 kbps for its Opus benchmark. Source Opus decoding and passthrough are future work.

## Playback diagnostics

A single `next_frame` wait reaching 500 ms emits `Stalled`. The next delivered frame emits `StallRecovered`. Playback state and media position stay consistent across the wait. Output adapters can report missed sample frames through `report_underrun`. The CLI logs stalls and recovery and reports how much silence it supplied during fully starved device callbacks.

## Source limits

Local paths require explicit authorization through the manager config. Enable local paths only for trusted selectors. HTTP uses direct requests through a shared client with environment proxies and idle connection retention disabled. It enforces a five-redirect limit, 5-second connect and 10-second read inactivity timeouts, and a 15-second source-open deadline. Public-only mode filters non-public IP literals and DNS results, and validates redirects. The HTTP queue holds four chunks of up to 16 KiB each, plus the current chunk and in-flight transport data. Media header and decode reads have byte and progress budgets. HTTP retries and expired-URL refresh are planned. Unsupported ranges and custom streams remain forward-only.

## Songbird follow-up

Songbird 0.6.1 exposes `RawAdapter` for interleaved f32 and `AsyncAdapterStream` for byte streams. A PCM adapter should feed native mixer PCM at unity gain on Songbird's side so only its transport path encodes Opus. Songbird documents passthrough for supported Opus inputs such as DCA and compatible WebM when a single active track has unity volume and all packets are 20 ms. Prototype an input using a compatible demuxer/framing, and measure whether the driver sends those frames directly. Keep networking, encryption, and transport in Songbird. Its selected transitive dependencies and license obligations need review before integration. [Songbird input documentation](https://docs.rs/songbird/0.6.1/songbird/input/index.html)
