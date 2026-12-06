# Windows verification

Run from the FerritePlayer checkout in PowerShell with the MSVC Rust toolchain and the Visual Studio C++ workload. For the optional Opus check, add CMake to PATH as described in [CONTRIBUTING.md](CONTRIBUTING.md). Leave the results blank until you run the checks.

## 1. Build and generate a playback fixture

```powershell
cargo build --workspace --release --locked
cargo run --release --locked -p ferrite-cli -- generate-tone target/listening-test.wav
cargo run --release --locked -p ferrite-cli -- probe target/listening-test.wav
```

**Expected**

The build succeeds. The probe reports WAV, 44,100 Hz, one channel, 16 bit, and 2.000 seconds. Tone generation protects an existing output file. Reuse the generated file on later runs.

**Result** Pass

**Observations** Everything checks out

## 2. Listen through the Windows default device

```powershell
cargo run --release --locked -p ferrite-cli -- play --volume 0.5 target/listening-test.wav
cargo run --release --locked -p ferrite-cli -- play crates/ferrite-player/tests/fixtures/tone.flac
```

**Expected**

The WAV plays a steady two-second 440 Hz tone with a short fade at the ends. The FLAC plays a short tone for about a quarter second. The CLI exits when each playback drains. Start with a comfortable system volume. If you have another mono or stereo FLAC or WAV file, use it to listen for gaps or distortion.

**Result** Pass

**Observations** both files play as expected. nothing unusual. tested with a 5 minute flac and wav, no issues.

## 3. Check volume and cancellation

```powershell
cargo run --release --locked -p ferrite-cli -- play --volume 0 target/listening-test.wav
cargo run --release --locked -p ferrite-cli -- play --volume 0.25 'C:\path\to\long-song.flac'
```

For the second command, substitute a longer local track and press Ctrl+C during playback. Run it again to confirm that the device can be opened again.

**Expected**

Gain zero plays silently and completes. Ctrl+C cancels playback and returns to the prompt. The device can be opened by a subsequent run.

**Result** Pass

**Observations** nothing unusual. gain 0 mutes, gain 0.25 lowers the volume as expected. Ctrl+C cancels playback, and the device can be reopened with another command

## 4. Stream a direct HTTPS URL

```powershell
$audioUrl = Read-Host 'Paste a direct HTTPS link to a mono or stereo WAV or FLAC'
cargo run --release --locked -p ferrite-cli -- probe $audioUrl
cargo run --release --locked -p ferrite-cli -- play --volume 0.5 $audioUrl
cargo run --release --locked -p ferrite-cli -- probe 'http://127.0.0.1:8000/listening-test.wav'
```

**Expected**

A public direct media URL returns metadata and plays the audio. Playback can start while the file is still downloading. A loopback URL is denied by default. Add `--allow-private-http` before a URL only when explicitly testing a server you control on the local network.

**Result** Pass

**Observations** nothing unusual. works as expected. loopback url was denied, and the public url worked.

## 5. Exercise headless PCM and optional Opus

```powershell
cargo run --release --locked -p ferrite-cli -- benchmark target/listening-test.wav
cargo run --release --locked -p ferrite-cli --features opus -- benchmark --opus target/listening-test.wav
```

**Expected**

PCM shows 100 frames, 768,000 bytes, and 2.000 seconds. Opus shows 101 packets, including a final lookahead flush packet, and 2.000 seconds. The encoded byte count varies. Both commands report timing without opening the device.

**Result** Pass

**Observations** nothing unusual. works as expected

## 6. Check the error path

```powershell
cargo run --release --locked -p ferrite-cli -- probe target/nonexistent-audio.wav
cargo run --release --locked -p ferrite-cli -- probe README.md
```

**Expected**

Both commands print a structured diagnostic and return a nonzero exit code. The CLI does not start playback.

**Result** Pass

**Observations** Exit code 1 and exit code 2 tripped

**Recheck** Both commands returned process exit status 1 through Cargo and the direct CLI. The missing-file diagnostic also displayed Windows OS error 2.

Automated commands and feature combinations are listed in [CONTRIBUTING.md](CONTRIBUTING.md).


## Checks completed for the WAV and FLAC update

Windows x86-64 with Rust 1.100 passed formatting, default and all-feature Clippy, Rustdoc, and default and all-feature release builds. Tests passed in four configurations, including the compile-tested usage example in each.

| Test configuration | Passed |
| --- | --- |
| Workspace defaults | 18 |
| Workspace all features | 19 |
| Library local-only PCM | 14 |
| Library local-only with Opus | 15 |

The headless workspace compiled, the transitive license check passed for the configured Windows, Linux, and macOS targets, and actionlint accepted the workflow. The Windows CLI completed WAV and FLAC device playback and returned the expected error exits. A generated two-second WAV produced 100 PCM frames and 101 Opus packets. The HTTPS decode check used a [public SciPy WAV fixture](https://github.com/scipy/scipy/blob/b4ddfe72f9f31e4b52077f4de52b1543ffa9fb7d/scipy/io/tests/data/test-44100Hz-2ch-32bit-float-le.wav). All six manual Windows checks above passed, including listening and interactive Ctrl+C. Hosted Windows, Linux, and macOS CI remains pending.


## MP3 update verification

### 1. Listen to local MP3

```powershell
$mp3 = 'crates/ferrite-player/tests/fixtures/mp3-vbr.mp3'
cargo run --release --locked -p ferrite-cli -- probe $mp3
cargo run --release --locked -p ferrite-cli -- play --volume 0.5 $mp3
cargo run --release --locked -p ferrite-cli -- probe 'crates/ferrite-player/tests/fixtures/mp3-cbr-16k.mp3'
```

If you have a longer local MP3, play it as well and press Ctrl+C partway through.

**Expected**

The VBR fixture reports MP3, 44,100 Hz, stereo, and 2.000 seconds. You hear a steady two-second clip with different tones on the left and right channels. The tagless fixture reports mono at 16 kHz and an unknown duration. Ctrl+C stops the longer file and the next playback command can reopen the device.

**Result** Pass

**Observations** Nothing unusual

### 2. Play a direct HTTPS MP3

```powershell
$mp3Url = 'https://developer.mozilla.org/shared-assets/audio/t-rex-roar.mp3'
cargo run --release --locked -p ferrite-cli -- probe $mp3Url
cargo run --release --locked -p ferrite-cli -- play --volume 0.25 $mp3Url
```

**Expected**

The URL probes as a stereo MP3 at 44,100 Hz. The CLI plays a brief roar and exits. [MDN audio example](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/audio)

**Result** Pass

**Observations** ____________________

### 3. Decode MP3 to PCM and Opus

Run from the checkout root. For Opus, set up CMake as described in [CONTRIBUTING.md](CONTRIBUTING.md).

```powershell
$mp3 = 'crates/ferrite-player/tests/fixtures/mp3-vbr.mp3'
cargo run --release --locked -p ferrite-cli -- benchmark $mp3
cargo run --release --locked -p ferrite-cli --features opus -- benchmark --opus $mp3
```

**Expected**

Both commands report 2.000 seconds of audio. PCM reports 100 frames and 768,000 bytes. Opus reports 101 packets including the lookahead flush.

**Result** Pass

**Observations** ____________________

### Automated checks for the MP3 update

Windows x86-64 passed 24 default workspace tests, 25 all-feature workspace tests, 19 local-only PCM tests, and 20 local-only Opus tests, including doctests. Formatting, Clippy, Rustdoc, default and all-feature release builds, headless compilation, package verification, and the transitive license audit passed. The release CLI completed the local MP3 device check and decoded the MDN MP3 over HTTPS. All three manual Windows MP3 checks passed. Hosted cross-platform CI remains pending.


## Local seeking update verification

Run these commands from the repository root in PowerShell.

### 1. Start a WAV at 1.5 seconds

```powershell
$wav = 'target/local-seek.wav'
if (!(Test-Path -LiteralPath $wav)) {
    cargo run --release --locked -p ferrite-cli -- generate-tone $wav
}
cargo run --release --locked -p ferrite-cli -- play --start 1.5 --volume 0.4 $wav
cargo run --release --locked -p ferrite-cli -- benchmark --start 1.5 $wav
```

**Expected**

The CLI reports a 1.500-second start. The audible tone lasts about half a second. Benchmark reports 25 PCM frames, 192,000 bytes, and 0.500 seconds of audio.

**Result** Pass

**Observations** ____________________

### 2. Start an MP3 and FLAC at an offset

```powershell
$mp3 = 'crates/ferrite-player/tests/fixtures/mp3-vbr.mp3'
$flac = 'crates/ferrite-player/tests/fixtures/tone.flac'
cargo run --release --locked -p ferrite-cli -- play --start 1.25 --volume 0.4 $mp3
cargo run --release --locked -p ferrite-cli -- play --start 0.125 --volume 0.4 $flac
cargo run --release --locked -p ferrite-cli -- benchmark --start 1.25 $mp3
```

**Expected**

The MP3 plays its final 0.750 seconds and the FLAC plays its final 0.125 seconds. Benchmark reports 38 PCM frames, 288,000 bytes, and 0.750 seconds. On a longer familiar song, try a position you recognize and listen for the expected passage.

**Result** Pass

**Observations** ____________________

### 3. Check end of file and unsupported seeks in the local seeking build

```powershell
$wav = 'target/local-seek.wav'
cargo run --release --locked -p ferrite-cli -- benchmark --start 2 $wav
cargo run --release --locked -p ferrite-cli -- benchmark --start 2.5 $wav
$LASTEXITCODE
cargo run --release --locked -p ferrite-cli -- benchmark --start 1 'http://127.0.0.1:8000/tone.wav'
$LASTEXITCODE
```

**Expected**

An offset at EOF succeeds and reports zero frames. An offset beyond EOF reports an out-of-range seek and exits with status 1. A positive HTTP start offset reports that seeking supports local files only and exits with status 1.

**Result** Pass

**Observations** ____________________


### Automated checks for the local seeking update

Windows x86-64 passed 32 default workspace tests, 34 all-feature workspace tests, 27 local-only PCM tests, and 29 local-only Opus tests, including doctests. Formatting, Clippy, Rustdoc, default and all-feature release builds, headless compilation, package verification, workflow linting, and the transitive license audit passed.

The Windows release CLI completed device playback from all three offsets above. Headless decoding produced 25 PCM frames for the WAV, 38 for the MP3, and 7 for the FLAC, with the expected remaining durations. Opus encoding produced 26 packets from the final half second of the WAV. Exact EOF, out-of-range, HTTP, negative, and NaN start positions behaved as specified by the CLI. All three manual Windows local seek checks passed. Hosted cross-platform CI remains pending.


## 0.1.0 candidate verification

Run these commands from the checkout root. The local seeking section above records the earlier build.

### 1. Seek within a WAV served over HTTP

In one PowerShell terminal, generate the fixture if needed, then start the listener.

```powershell
if (!(Test-Path -LiteralPath 'target/http-test.wav')) {
    cargo run --release --locked -p ferrite-cli -- generate-tone target/http-test.wav
}
.\tools\serve-http-fixture.ps1
```

In a second terminal, run these commands. Keep the server running for the stall check.

```powershell
$rangeUrl = 'http://127.0.0.1:8765/tone.wav'
cargo run --release --locked -p ferrite-cli -- play --allow-private-http --start 1.5 --volume 0.4 $rangeUrl
cargo run --release --locked -p ferrite-cli -- benchmark --allow-private-http --start 1.5 $rangeUrl
```

**Expected**

You hear the final half-second of the tone. The CLI reports a 1.500-second start, and the benchmark reports 25 frames, 192,000 PCM bytes, and 0.500 seconds. The server logs a nonzero byte-range start.

**Result** Pass

**Observations** ____________________

### 2. Listen through a deliberate network stall

```powershell
cargo run --release --locked -p ferrite-cli -- play --allow-private-http --volume 0.4 'http://127.0.0.1:8765/stalled.wav'
```

**Expected**

After a short stretch of audio, the tone goes silent and resumes. The CLI prints a stall and recovery at the same media position. It also reports inserted silence if the device ran out of frames. Stop the fixture server with Ctrl+C when you finish.

**Result** Pass

**Observations** ____________________

### 3. Check display tags

```powershell
cargo run --release --locked -p ferrite-cli -- probe 'crates/ferrite-player/tests/fixtures/mp3-vbr.mp3'
```

**Expected**

The usual technical metadata appears, followed by the fixture title `FerritePlayer generated VBR tone`. A local MP3 or FLAC with supported title, artist, and album tags can also be used here.

**Result** Pass

**Observations** Title: FerritePlayer generated VBR tone


### Automated checks for the 0.1.0 candidate

Windows x86-64 passed 39 default workspace tests, 41 all-feature workspace tests, 30 local-only PCM tests, and 32 local-only Opus tests, including doctests. Formatting, Clippy, Rustdoc, default and all-feature release builds, headless compilation, package verification, workflow linting, and the transitive license audit passed.

Debian x86-64 in Docker with Rust 1.89.0 passed the 39 default and 41 all-feature tests and the all-feature release build. This verified the minimum Rust version on Linux. The candidate commit also passed hosted Windows, Linux, and macOS build and test jobs, the minimum-Rust feature checks, and the dependency license audit. [GitHub Actions run 46800141259](https://github.com/TheEelYT/FerritePlayer/actions/runs/46800141259)

The Windows release CLI completed device playback from a validated HTTP range. The range benchmark reported 25 PCM frames and 0.500 seconds. The stalled fixture emitted both stall and recovery messages and reported device underrun samples. The MP3 title and the public HTTPS MP3 path both passed CLI checks. All three manual Windows 0.1.0 candidate checks passed.

## 0.2.0 Songbird PCM preview

### Headless adapter check

Build the optional driver and feed generated fixtures through Songbird's input reader. No Discord account or audio device is required. Add CMake to PATH using [CONTRIBUTING.md](CONTRIBUTING.md).

```powershell
cargo test -p ferrite-songbird --no-default-features --features driver --locked
cargo test -p ferrite-player --no-default-features --features opus --locked
```

**Expected** The adapter tests preserve stereo channels and the last partial frame, convert mono to 48 kHz stereo, observe independent gains and source policy, and release a stalled source when the input drops. The standalone Opus test still encodes and decodes 20 ms packets.

**Result** Pass

**Observations** ______

### Live Discord voice check

The headless check above is the Windows verification for this preview. Run this listening check once a separate application can join a Discord voice channel using Songbird and send it audio through the [FerritePlayer integration](crates/ferrite-songbird/README.md). Join the same channel to listen.

1. Configure Songbird's stereo mixer. Play a local test file with distinct left and right audio, using a FerritePlayer manager that permits local files.
2. Play a direct public HTTPS URL for a supported audio file. Try pause, resume, and stop through the Songbird track handle.
3. Play a local file with a recognizable cue partway through. Prepare a replacement at that offset with `PcmOptions::start_at`, then pass it to `play_only_input`. Let the replacement play to the end.

**Expected** Both sources are audible in the voice channel. Left and right remain distinct, and pause, resume, and stop are audible. The replacement begins near the chosen cue and plays through its tail. If the application logs both event streams, use Songbird's track-end event to check mixer completion.

**Result** Pass for joining and playback (owner-reported)

**Observations** The owner reported that the separate Rust bot passed its checks, including joining a Discord voice channel and playing FerritePlayer audio.

### Automated verification

Windows passed formatting, Clippy, default and all-feature workspace tests, standalone Opus tests, the minimal library tests and no-default-feature workspace check, the release build, and rustdoc. Linux with Rust 1.89 passed the driver-only adapter tests and checked the all-feature workspace. The all-feature license audit passed. macOS verification is pending for this preview.

## 0.2.0 Ogg Opus input

### Probe and listen on Windows

Set up CMake as shown in [CONTRIBUTING.md](CONTRIBUTING.md). Run these commands from the FerritePlayer directory.

```powershell
$audio = 'crates/ferrite-player/tests/fixtures/stereo.opus'
cargo run -p ferrite-cli --release --features opus --locked -- probe $audio
cargo run -p ferrite-cli --release --features opus --locked -- play --volume 0.5 $audio
cargo run -p ferrite-cli --release --features opus --locked -- play --start 0.75 --volume 0.5 $audio
cargo run -p ferrite-cli --release --features opus --locked -- benchmark $audio
```

**Expected** The probe reports OggOpus, 48,000 Hz, stereo, and the generated title. The probe reports unknown duration. The full tone plays for about 1.375 seconds with different pitches on each side. The offset command plays the final 0.625 seconds. The benchmark processes 1.375 seconds of PCM.

**Result** Pass

**Observations** ______

### Listen through the existing Songbird bot

Enable `features = ["opus"]` on the bot's local `ferrite-player` dependency and set the operator-configured test file to `stereo.opus` from the FerritePlayer fixture folder. Rebuild the bot, join the test voice channel, and play the fixture with the stereo mixer.

**Expected** The two tones reach the Discord voice channel through the PCM adapter. Both pitches are audible and the track finishes promptly.

**Result** Pass

**Observations** The owner heard both the left and right channels in the Discord voice channel.

### Automated verification

Windows passed 39 default workspace tests and 52 all-feature workspace tests, including doctests. The minimal core and standalone Opus test suites, formatting, Clippy, rustdoc, and the all-feature release build passed. Debian x86-64 with Rust 1.89 passed both core Opus test configurations and checked the all-feature workspace. The all-feature license audit passed.

The Windows release CLI probe reported Ogg Opus, 48 kHz stereo, and the generated title. The full benchmark delivered 69 PCM blocks and 1.375 seconds. Starting at 0.750 seconds delivered 32 PCM blocks and 0.625 seconds. macOS verification is pending.

## 0.2.0 Songbird source Opus preview

### Confirm packets and fallback without credentials

Set up CMake as described in [CONTRIBUTING.md](CONTRIBUTING.md). Run the test from the FerritePlayer directory.

```powershell
cargo test -p ferrite-songbird --no-default-features --features passthrough --locked
```

**Expected** The eligible fixture reaches Songbird as 70 original packets timed at 20 ms each. Songbird's input decoder can decode the packets when tested after bypassing the first five. The regular Ogg Opus file, non-unity initial gain, and a nonzero starting offset use PCM.

**Result** Pass

**Observations** ______

### Listen in Discord and check the selected path

Enable the adapter's `passthrough` feature in the test bot and use [`prepare_audio`](crates/ferrite-songbird/README.md#opt-in-to-source-opus). Log the returned `path`. In the stereo mixer and with only one track playing at unity gain, play `stereo-passthrough.opus` from the FerritePlayer fixtures. Then play `stereo.opus`. Repeat the compatible fixture with initial gain 0.5 if the client exposes that setting.

**Expected** The first fixture reports `SourceOpus` and both channels play. The regular fixture reports `Pcm` and preserves its normal trims. Initial gain 0.5 also reports `Pcm` and plays at a lower level. Use the Songbird end event to check completion on each path.

**Result** Pass

**Observations** The owner reported that all three Stevebot profiles passed. The compatible stereo file selected SourceOpus at unity gain. The normally trimmed file and the compatible file at half gain selected PCM.

### Automated verification

Windows passed 39 default and 57 all-feature workspace tests, including doctests. The driver-only and passthrough feature suites, standalone core Opus tests, formatting, Clippy, rustdoc, and the all-feature release build passed. Debian x86-64 with Rust 1.89 passed the passthrough adapter tests, core Opus tests, and all-feature workspace check. Workflow linting and the dependency license audit passed.

The Windows release CLI decoded 1.400 seconds from the packet-preserving fixture and 1.375 seconds from the normally trimmed fixture. Songbird's input reader returned 70 byte-identical packets with 20 ms timestamps. The live playback checks above cover the prepared audio paths. Direct inspection of Discord packets and live mixer transitions remain follow-up coverage.

### 0.2.0 release candidate

All five hosted jobs passed for candidate commit `c9a9e39`. The run covered Windows, Linux, macOS, Rust 1.89 feature combinations, and dependency licensing. [Rust CI run](https://github.com/TheEelYT/FerritePlayer/actions/runs/47037623444)

Release packaging detected that pin-project-lite 0.2.18 had been yanked. The release lockfile uses 0.2.19. [Upstream patch notes](https://github.com/taiki-e/pin-project-lite/releases/tag/v0.2.19)

## 0.3.0 Shared web proxy

### Windows forward proxy and fail-closed routing

Use a direct public HTTPS WAV, FLAC, or MP3 URL and your operator-configured proxy. Run in a fresh PowerShell session so the temporary environment values apply only there.

```powershell
$audio = '<public HTTPS audio URL>'
$proxy = '<HTTP or HTTPS proxy URL>'
cargo run -p ferrite-cli --release --locked -- benchmark --web-proxy $proxy $audio
$env:HTTPS_PROXY = $proxy
cargo run -p ferrite-cli --release --locked -- benchmark $audio
Remove-Item Env:HTTPS_PROXY
cargo run -p ferrite-cli --release --locked -- benchmark --web-proxy 'http://127.0.0.1:1' $audio
```

**Expected** The two configured routes decode the same audio and show a CONNECT to the public origin's validated address in the proxy log. The last command reports a connection failure. Use a known closed local port if port 1 is in use. A matching NO_PROXY rule should return a routing error. A plain HTTP origin needs the forward proxy to allow CONNECT on port 80.

**Result** Pass

**Observations** ______

### Direct operation on MX Linux

Use the FerritePlayer 0.3.0 source snapshot. Extract it to a fresh directory on MX Linux. The released v0.2.0 tag predates the shared proxy code.

1. Check that `rustc --version` reports Rust 1.89 or newer and that `cargo --version` succeeds. Install or update Rust if needed. Install the headless HTTP build dependencies.

   ```sh
   sudo apt update
   sudo apt install build-essential pkg-config libssl-dev ca-certificates
   ```

2. Open a terminal in the extracted FerritePlayer directory, next to `Cargo.toml`. Run the headless HTTP benchmark with proxy variables removed for this command only. Tinyproxy can keep running.

   ```sh
   audio='https://raw.githubusercontent.com/scipy/scipy/b4ddfe72f9f31e4b52077f4de52b1543ffa9fb7d/scipy/io/tests/data/test-44100Hz-2ch-32bit-float-le.wav'
   env -u HTTP_PROXY -u HTTPS_PROXY -u ALL_PROXY -u NO_PROXY \
       -u http_proxy -u https_proxy -u all_proxy -u no_proxy \
       cargo run -p ferrite-cli --no-default-features --features http --release --locked -- benchmark "$audio"
   ```

**Expected** The fixture is recognized as 44,100 Hz, stereo, and 32-bit WAV. The summary reports `1 output frames, 3840 bytes, 0.010 s of audio`. Timings can vary. If you used a different URL for the Windows proxy check, substitute it and compare the decoded duration and byte count. The benchmark decodes headlessly, so success is reported in the terminal.

**Result** Pass (owner-verified on MX Linux)

**Observations** With the proxy variables unset for the command, the CLI decoded the public HTTPS fixture as 44,100 Hz stereo, 32-bit WAV, and reported one output frame, 3,840 bytes, and 0.010 seconds of audio. The run opened in 0.254 seconds and finished in 0.255 seconds.

### Automated and transport verification

Windows passed 45 default and 63 all-feature workspace tests, including doctests. The no-default library tests, formatting, Clippy, all-feature release build, documentation, and license audit passed. Debian x86-64 with Rust 1.89 passed the all-feature core tests and workspace check.

The Windows CLI decoded the same [generated public WAV fixture](https://github.com/scipy/scipy/blob/b4ddfe72f9f31e4b52077f4de52b1543ffa9fb7d/scipy/io/tests/data/test-44100Hz-2ch-32bit-float-le.wav) through the configured Tinyproxy with both the explicit option and HTTPS_PROXY. A matching NO_PROXY rule returned a routing error, and a closed proxy returned a tunnel timeout. The recording-proxy tests also verified redirects, byte ranges, address pinning, credential isolation, and zero direct-origin traffic on proxy failure. The Debian container decoded the same WAV with every proxy environment variable unset. The live test used an HTTP forward proxy to tunnel HTTPS; successful TLS to an HTTPS proxy endpoint remains unverified.

## 0.3.0 Internet radio and HTTP limits

### Listen to the local ICY fixture

From the checkout, start the existing fixture server in a PowerShell window.

```powershell
.\tools\serve-http-fixture.ps1 -Icy -Fixture crates/ferrite-player/tests/fixtures/mp3-vbr.mp3
```

In a separate PowerShell window, run the following with the loopback server. If the shell has proxy settings, remove them for this test session so it can make a local direct request.

```powershell
$audio = 'http://127.0.0.1:8765/radio.mp3'
cargo run -p ferrite-cli --release --locked -- play --allow-private-http $audio
cargo run -p ferrite-cli --release --locked -- benchmark --allow-private-http --max-http-bytes 4500 $audio
```

**Expected** Both commands print `Station: Ferrite Fixture Radio`. The first plays two seconds of stereo MP3 and finishes normally. The second returns a 4,500-byte transfer-limit error and exits unsuccessfully. Stop the fixture server with Ctrl+C when done.

**Result** Pass

**Observations** ______

### Automated and CLI verification

Windows passed 50 default and 68 all-feature workspace tests, including doctests. The minimal library configuration, formatting, Clippy, all-feature release build, rustdoc, and license audit passed. Debian x86-64 with Rust 1.89 passed all-feature core tests and the all-feature workspace check.

The Windows release CLI benchmarked the local ICY fixture. It printed the station name and decoded 100 PCM blocks, 768,000 bytes, and 2.000 seconds. The 4,500-byte limit returned the expected error. The revised CLI also decoded the public WAV through the configured Tinyproxy under a 10,000-byte cap and hit the expected error under a 64-byte cap. The owner reported that the local ICY listening check passed.

## 0.3.0 WebM/Opus and MP4/AAC-LC

### Listen to both formats on Windows

Use the build environment in [CONTRIBUTING.md](CONTRIBUTING.md) with CMake on PATH for bundled libopus. From the FerritePlayer checkout, run the following in PowerShell.

```powershell
cargo build -p ferrite-cli --release --features webm,aac --locked
$cli = '.\target\release\ferrite-cli.exe'
$fixtures = '.\crates\ferrite-player\tests\fixtures'
& $cli probe "$fixtures\stereo-video.webm"
& $cli play "$fixtures\stereo-video.webm"
& $cli probe "$fixtures\stereo.m4a"
& $cli play "$fixtures\stereo.m4a"
& $cli benchmark "$fixtures\mono-fragmented.mp4"
```

**Expected** The WebM probe reports `WebmOpus` at 48 kHz stereo and playback delivers about 1.375 seconds of tones. The M4A probe reports `Mp4Aac` at 44.1 kHz stereo and playback delivers about half a second of tones. In both stereo clips, the left tone is louder and has a lower pitch. The last command reports `Mp4Aac` at 48 kHz mono and about 0.52 seconds of decoded audio. All commands finish successfully.

**Result** Pass

**Observations** ______

### Verify an authorized stream through FerriteYTSource

On MX Linux, run SteveBot in direct mode and play a short authorized video in Discord with FerriteYTSource's `webm` and `aac` features enabled. Replay the same URL from a SteveBot test build that enables only the source's `aac` feature.

**Expected** SteveBot reports `container=WebmOpus` on the first pass and `container=Mp4Aac` on the AAC-only pass. Both play cleanly through the end in the voice channel.

**Result** Pass (owner-verified on MX Linux)

**Observations** The owner heard both passes in Discord. Disabling `webm` on the FerriteYTSource dependency switched the input to `Mp4Aac`. SteveBot used direct connections on MX Linux. The owner previously verified Windows bot playback with Tinyproxy.

### Automated and CLI verification

Windows passed 50 default and 72 all-feature workspace tests, including doctests. The standalone `webm` and `aac` test suites, strict Clippy, formatting, all-feature release build, and rustdoc passed. Debian x86-64 with Rust 1.89 passed the all-feature library tests and workspace check. Workflow linting and the all-feature license audit passed.

All four generated fixtures delivered PCM before the local HTTP response finished. The Windows release CLI probed the stereo WebM and M4A fixtures and decoded 0.521 seconds from the fragmented mono AAC fixture. The automated tests also verify stereo channel separation, WebM delay and trimming, local seek, and errors on truncated inputs or oversized MP4 sample indexes.

FerriteYTSource passed all 11 tests against the sibling checkout, including WebM preference and AAC fallback through its local test proxy. Hosted checks for development commit `1b3cd63` passed on Windows, Linux, and macOS, along with the Rust 1.89 feature checks and dependency licensing. [Rust CI run](https://github.com/TheEelYT/FerritePlayer/actions/runs/47658805299)

### AAC trailing-bits regression

Use the same Windows CLI build with the AAC feature enabled. Run the command below from the repository root.

```powershell
.\target\release\ferrite-cli.exe benchmark .\crates\ferrite-player\tests\fixtures\stereo-mediafoundation.m4a
```

**Expected** The CLI reports stereo AAC-LC at 44.1 kHz and finishes with about 0.418 seconds of decoded audio.

**Automated result** The previous decoder reproduced the trailing-bits error on synthetic stereo AAC from Windows Media Foundation in regular and fragmented MP4. The replacement passed local and HTTP regression tests for the checked-in fixture. The Windows all-feature workspace suite, Debian Rust 1.89 AAC-only suite, and dependency license audit passed. The Windows release CLI decoded all three Media Foundation regression files. A separate copy of the updated FerriteYTSource checkout passed its 15 all-feature tests against the replacement decoder.

**Live AAC-only retest** Pass. FerriteYTSource reported that the previously failing stream decoded 28,771,194 interleaved PCM samples through Tinyproxy with only the AAC feature enabled. This was a headless decode.

**Observations** ______
