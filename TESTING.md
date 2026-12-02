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
