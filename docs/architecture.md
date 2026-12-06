# Architecture

`ferrite-player` exposes the library API and keeps media, DSP, sources, HTTP, and session orchestration in internal modules. `ferrite-cli` owns CPAL and the audio device buffer. `ferrite-songbird` is an opt-in consumer that owns the Songbird PCM handoff. Split internal modules into crates when independent build requirements or consumers justify the boundary.

## Stream lifecycle

```text
Explicit input → local, HTTP, or registered source → bounded reader
  → header probe → WAV/FLAC/MP3/optional Opus and AAC-LC decode → mono/stereo conversion → optional resampling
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

## Ogg Opus input

With the `opus` feature, the engine decodes mono and stereo Ogg Opus mapping family 0 at 48 kHz. It validates each page's checksum, sequence, packet continuation, and granule position, and bounds packet assembly before calling the Ogg reader. OpusTags uses the shared Vorbis comment parser under a 64 KiB packet limit. The audio packet cap is 61,440 bytes, and the decoder reuses a PCM buffer for up to 120 ms. Audio is emitted with the header gain, pre-skip, and final granule trimming applied. Metadata is available after the headers. Duration is unknown at probe time because the reader starts playback without scanning the tail.

A local seek reopens the source and decodes forward under the existing worker and cancellation limits. HTTP and custom streams use forward-only playback. The reader supports one logical stream with mapping family 0 and stops at its end. [Ogg Opus specification](https://www.rfc-editor.org/rfc/rfc7845)

## WebM Opus and MP4 AAC-LC input

The optional `webm` feature uses SoundKit to demux the first Opus audio track from WebM/Matroska. FerritePlayer uses its existing libopus binding for mono/stereo PCM at 48 kHz. Playback applies OpusHead gain, codec delay, and signed block discard padding. Video tracks are skipped. The Ogg Opus packet passthrough path is still limited to eligible Ogg files.

The optional `aac` feature uses SoundKit for forward-only demuxing and rusty_aac for AAC-LC decoding to f32 PCM. Fast-start MP4/M4A and self-contained fragmented MP4 are supported. The reader checks metadata size, nesting, and a cumulative 262,144-entry index budget before handing metadata to the demuxer. It trims short final packets when their durations use the sample clock. AAC edit-list timing and gapless trimming are pending.

Both readers accept files, managed HTTP bodies, and registered-source streams. They report an unknown duration at probe time. Local seeking reopens and decodes forward. HTTP and custom inputs stream forward under the existing buffer, cancellation, and transfer limits.

## Output contracts

PCM is interleaved f32, with one or two channels at configurable rates from 8 through 192 kHz. Frames have an integral number of sample frames at the selected rate and duration. Gain is linear with clipping at full scale. Rubato preserves duration to a whole output sample and discards filter startup delay. The processing path bypasses conversion when the source and requested output already match.

With `opus`, each returned packet represents 20 ms at 48 kHz. Consumers that store a stream need the encoder's lookahead from `Player::opus_lookahead` and the sum of valid source sample frames. A final packet may carry padding or flush the last delayed samples with a valid sample count of zero. The default library output is PCM. The headless CLI uses 128 kbps for its Opus benchmark. Ogg Opus sources can decode to PCM through the engine. The Songbird adapter can also request original packets from eligible local files.

## Playback diagnostics

A single `next_frame` wait reaching 500 ms emits `Stalled`. The next delivered frame emits `StallRecovered`. Playback state and media position stay consistent across the wait. Output adapters can report missed sample frames through `report_underrun`. The CLI logs stalls and recovery and reports how much silence it supplied during fully starved device callbacks.

## Source limits

Local paths require explicit authorization through the manager config. Enable local paths only for trusted selectors. HTTP uses a shared web client with bounded buffering and optional proxy routing. It enforces a five-redirect limit, 5-second connect and 10-second read inactivity timeouts, and a 15-second source-open deadline. Public-only mode filters non-public IP literals and DNS results, and validates redirects. The HTTP queue holds four chunks of up to 16 KiB each, plus the current chunk and in-flight transport data. Media header and decode reads have byte and progress budgets. HTTP retries and expired-URL refresh are planned. Unsupported ranges and custom streams remain forward-only.

### Shared web proxy routing

The shared web client applies one policy to web requests and redirects, including range requests. New source integrations use the same transport for metadata, resolution, and downloads. The core defaults to direct operation. Embedders can select environment settings or an explicit proxy URL. The CLI reads the environment by default for web inputs. Explicit proxy URLs override environment proxy URLs. A configured proxy makes route gaps and NO_PROXY matches errors.

For proxied requests, FerritePlayer resolves the origin locally, filters addresses under the normal network policy, and opens an HTTP CONNECT tunnel to a validated address and port. The original hostname is passed to origin TLS and used for the Host header. HTTPS proxies have a separate TLS handshake using the proxy hostname. Basic proxy credentials travel only on CONNECT. Redirects go through the same checks again, and validated range requests keep redirects disabled. The proxy must allow CONNECT on the actual origin port. Proxy failures return errors without opening a direct origin connection.

An operator can use a private proxy even in public-only origin mode. Pinning the tunnel target avoids delegating origin DNS resolution to the proxy. The client bounds HTTP headers and preserves connect, read, and open deadlines and cancellation. Direct connections retain Reqwest's platform TLS and guarded DNS resolver. [HTTP CONNECT](https://www.rfc-editor.org/rfc/rfc9110.html#name-connect)

### Web transfer budgets and internet radio

`ManagerConfig::max_http_bytes` enables a cumulative budget for media response bodies. It includes bytes transferred into the queue, media headers, and ICY metadata. A successful or failed seek shares the original track's budget, including range requests and reopened responses. An explicit play request or probe starts with a new budget. The async producer drops an over-budget response and reports `Error::HttpByteLimit` through the decoder and playback handle. HTTP and TLS buffering can read ahead of the application.

The web audio client requests ICY metadata. When an HTTP response declares a valid `icy-metaint`, a forward-only reader drops each inline metadata block before the decoder sees the audio. ICY byte offsets include metadata, so these inputs do not use HTTP range seeking. The initial station label is sanitized and exposed as `TrackTags::station`. Dynamic song titles are a follow-up. Input uses the normal HTTP status line and an existing codec. [Icecast configuration](https://www.icecast.org/docs/icecast-latest/config_file/)

Registered sources can call `SourceRequest::open_http` for media. Requests on that path share the manager's proxy route, origin and TLS checks, cancellation signal, and byte limits.

## Songbird PCM handoff

The opt-in `ferrite-songbird` crate opens input through an existing manager and starts a player in 48 kHz stereo PCM mode with 20 ms frames. Preparing waits for the first PCM block to surface initial source or decode errors. A single-slot Tokio channel carries little-endian PCM to Songbird's synchronous `RawAdapter` on its blocking preparation and mixer workers. The reader holds one current block and the engine has its own bounded frame buffer. Dropping the reader closes the channel and cancels the FerritePlayer producer, including an in-flight frame wait. Songbird and its format reader also have their own read-ahead and mixer state.

Songbird unpacks f32 PCM and, in stereo mixer mode, can use the 48 kHz samples without another sample-rate or channel conversion. The voice driver performs mixing and Opus encoding. FerritePlayer's standalone Opus feature shares Songbird's libopus binding. Source errors are available via FerritePlayer events. Track timing and controls after handoff come from Songbird. A source stall can delay a synchronous mixer read until the source can deliver samples or errors.

## Songbird source Opus handoff

With `ferrite-songbird/passthrough`, `prepare_audio` tries the encoded path for a local file at position zero and unity initial gain. FerritePlayer validates the complete Ogg stream through its final granule. It checks for stereo 20 ms packets, zero pre-skip, no end trim, and unity header gain. The snapshot is capped at 60 seconds, 1 MiB of encoded data, and 1,275 bytes per packet. It occupies one manager player slot until dropped. Local file policy, stream limits, worker limits, and cancellation apply during preparation. The snapshot owns its packets, so later file changes cannot affect it.

The adapter exposes the original bytes to Songbird using DCA framing. Songbird can forward those packets directly if one track is playing at unity mixer gain. It decodes and mixes them when gain or another active track requires it. Listen to Songbird track events for consumption and completion on either path. For a nonzero start position, non-unity initial gain, streamed input, or an incompatible file, FerritePlayer prepares PCM. File duration is available for the encoded snapshot because preparation reads through EOS. Stevebot listening tests passed for the source Opus and PCM paths. Live mixer transitions and verification of the transmitted packets are pending. [Songbird input documentation](https://docs.rs/songbird/latest/songbird/input/index.html)
