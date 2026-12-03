#![cfg(feature = "driver")]

use std::{
    io::{self, Cursor, Read},
    time::Duration,
};

use ferrite_player::{
    AudioPlayerManager, AudioSource, Container, Error, Input, ManagerConfig, MediaStream,
    PlaybackEvent, SourceCancellation, SourceFuture, SourceRequest,
};
use ferrite_songbird::{PcmOptions, prepare_pcm};
use songbird::input::{
    Input as SongbirdInput, LiveInput, Parsed,
    codecs::{get_codec_registry, get_probe},
};
use symphonia::core::audio::{AudioBufferRef, Signal};
use tokio::{runtime::Handle, time::timeout};

const DEADLINE: Duration = Duration::from_secs(5);

fn wav(sample_rate: u32, channels: u16, frames: usize) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::new(&mut bytes, spec).unwrap();
    for _ in 0..frames {
        wav.write_sample(16_384_i16).unwrap();
        if channels == 2 {
            wav.write_sample(-8_192_i16).unwrap();
        }
    }
    wav.finalize().unwrap();
    bytes.into_inner()
}

struct Fixture(Vec<u8>);

impl AudioSource for Fixture {
    fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a> {
        Box::pin(async move {
            Ok(matches!(request.input(), Input::Custom(_))
                .then(|| MediaStream::new(Cursor::new(self.0.clone()))))
        })
    }
}

async fn parse(input: SongbirdInput) -> Parsed {
    let playable = timeout(
        DEADLINE,
        input.make_playable_async(get_codec_registry(), get_probe()),
    )
    .await
    .unwrap()
    .unwrap();
    let SongbirdInput::Live(LiveInput::Parsed(parsed), _) = playable else {
        panic!("Songbird did not prepare the input for playback");
    };
    parsed
}

async fn check_pcm(mut parsed: Parsed, expected_frames: usize, expected_samples: [f32; 2]) {
    timeout(
        DEADLINE,
        tokio::task::spawn_blocking(move || {
            let params = parsed.decoder.codec_params();
            assert_eq!(params.sample_rate, Some(48_000));
            assert_eq!(params.channels.unwrap().count(), 2);
            let mut count = 0;
            loop {
                let packet = match parsed.format.next_packet() {
                    Ok(packet) => packet,
                    Err(symphonia::core::errors::Error::IoError(err))
                        if err.kind() == io::ErrorKind::UnexpectedEof =>
                    {
                        break;
                    }
                    Err(err) => panic!("Songbird read failed: {err}"),
                };
                assert_eq!(packet.ts(), count as u64);
                assert!((1..=960).contains(&packet.dur()));
                let AudioBufferRef::F32(audio) = parsed.decoder.decode(&packet).unwrap() else {
                    panic!("Songbird returned non-f32 audio");
                };
                assert_eq!(audio.frames() as u64, packet.dur());
                for (channel, expected) in expected_samples.into_iter().enumerate() {
                    for (offset, sample) in audio.chan(channel).iter().enumerate() {
                        // Windowed resampling has edge effects at the beginning and end.
                        if (100..expected_frames - 100).contains(&(count + offset)) {
                            assert!((sample - expected).abs() < 0.0005);
                        }
                    }
                }
                count += audio.frames();
            }
            assert_eq!(count, expected_frames);
        }),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn songbird_reads_two_independent_pcm_inputs_with_gain_and_partial_tail() {
    let manager = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
    manager
        .register_source(Fixture(wav(48_000, 2, 2_001)))
        .await;
    let input = Input::Custom("stereo".into());
    let a = prepare_pcm(&manager, &input, PcmOptions::default());
    let b = prepare_pcm(
        &manager,
        &input,
        PcmOptions {
            volume: 0.5,
            buffer_frames: 1,
            ..PcmOptions::default()
        },
    );
    let (a, b) = tokio::try_join!(a, b).unwrap();
    assert_eq!(a.metadata.container, Container::Wav);
    assert_eq!(
        a.metadata.duration,
        Some(Duration::from_micros(41_687) + Duration::from_nanos(500))
    );
    let (a_input, b_input) = tokio::join!(parse(a.input), parse(b.input));
    tokio::join!(
        check_pcm(a_input, 2_001, [0.5, -0.25]),
        check_pcm(b_input, 2_001, [0.25, -0.125]),
    );
    let mut events = a.events;
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Loaded(_)
    ));
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Started
    ));
    assert!(matches!(events.recv().await.unwrap(), PlaybackEvent::Ended));
}

#[tokio::test]
async fn resamples_mono_for_songbird_and_preserves_source_policy() {
    let manager = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
    manager
        .register_source(Fixture(wav(24_000, 1, 1_200)))
        .await;
    let denied = prepare_pcm(
        &manager,
        &Input::File("example.wav".into()),
        PcmOptions::default(),
    )
    .await;
    assert!(matches!(denied, Err(Error::LocalFileDenied)));
    let prepared = prepare_pcm(
        &manager,
        &Input::Custom("mono".into()),
        PcmOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(prepared.metadata.sample_rate, 24_000);
    assert_eq!(prepared.metadata.channels, 1);
    check_pcm(parse(prepared.input).await, 2_400, [0.5, 0.5]).await;
}

struct StalledSource {
    bytes: Vec<u8>,
    reading: std::sync::Arc<tokio::sync::Notify>,
    released: std::sync::Arc<tokio::sync::Notify>,
}

impl AudioSource for StalledSource {
    fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a> {
        Box::pin(async move {
            Ok(Some(MediaStream::new(StalledReader {
                bytes: Cursor::new(self.bytes.clone()),
                cancel: request.cancellation(),
                runtime: Handle::current(),
                reading: self.reading.clone(),
                released: self.released.clone(),
            })))
        })
    }
}

struct StalledReader {
    bytes: Cursor<Vec<u8>>,
    cancel: SourceCancellation,
    runtime: Handle,
    reading: std::sync::Arc<tokio::sync::Notify>,
    released: std::sync::Arc<tokio::sync::Notify>,
}

impl Read for StalledReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let n = self.bytes.read(output)?;
        if n != 0 {
            return Ok(n);
        }
        self.reading.notify_one();
        self.runtime.block_on(self.cancel.cancelled());
        Err(io::Error::other("fixture cancelled"))
    }
}

impl Drop for StalledReader {
    fn drop(&mut self) {
        self.released.notify_one();
    }
}

#[tokio::test]
async fn dropping_unconsumed_input_cancels_a_stalled_source() {
    let manager = AudioPlayerManager::new(ManagerConfig {
        max_players: 1,
        max_open_streams: 1,
        max_workers: 1,
        ..ManagerConfig::default()
    })
    .unwrap();
    let reading = std::sync::Arc::new(tokio::sync::Notify::new());
    let released = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut bytes = wav(48_000, 2, 1_920);
    bytes.truncate(44 + 1_024 * 4);
    manager
        .register_source(StalledSource {
            bytes,
            reading: reading.clone(),
            released: released.clone(),
        })
        .await;
    let mut track = timeout(
        DEADLINE,
        prepare_pcm(
            &manager,
            &Input::Custom("stalled".into()),
            PcmOptions::default(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    timeout(DEADLINE, reading.notified()).await.unwrap();
    timeout(DEADLINE, async {
        loop {
            if matches!(
                track.events.recv().await.unwrap(),
                PlaybackEvent::Stalled { .. }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(track.input);
    timeout(DEADLINE, released.notified()).await.unwrap();
    manager.create_player(Default::default()).unwrap();
}

#[cfg(feature = "passthrough")]
fn opus_fixture(name: &str) -> Input {
    Input::File(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ferrite-player/tests/fixtures")
            .join(name),
    )
}

#[cfg(feature = "passthrough")]
#[tokio::test]
async fn songbird_reads_original_twenty_ms_packets_and_can_decode_for_mixing() {
    use ferrite_songbird::{AudioPath, prepare_audio};
    use symphonia::core::codecs::CODEC_TYPE_OPUS;

    let manager = AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap();
    let input = opus_fixture("stereo-passthrough.opus");
    let source = manager.prepare_stereo_opus(&input).await.unwrap().unwrap();
    let prepared = prepare_audio(&manager, &input, PcmOptions::default())
        .await
        .unwrap();
    assert_eq!(prepared.path, AudioPath::SourceOpus);
    assert_eq!(prepared.metadata, *source.metadata());
    assert!(prepared.events.is_none());
    let mut parsed = parse(prepared.input).await;
    timeout(
        DEADLINE,
        tokio::task::spawn_blocking(move || {
            assert_eq!(parsed.decoder.codec_params().codec, CODEC_TYPE_OPUS);
            for (index, expected) in source.enumerate() {
                let packet = parsed.format.next_packet().unwrap();
                assert_eq!(packet.buf(), expected);
                assert_eq!(packet.ts(), index as u64 * 960);
                assert_eq!(packet.dur(), 960);
                // Skip the leading packets as the mixer does when forwarding
                // source packets, then exercise the input decoder.
                if index >= 5 {
                    let AudioBufferRef::F32(audio) = parsed.decoder.decode(&packet).unwrap() else {
                        panic!("expected decoded Opus PCM");
                    };
                    assert_eq!(audio.frames(), 960);
                    assert_eq!(audio.spec().channels.count(), 2);
                }
            }
            assert!(parsed.format.next_packet().is_err());
        }),
    )
    .await
    .unwrap()
    .unwrap();
}

#[cfg(feature = "passthrough")]
#[tokio::test]
async fn songbird_prepares_pcm_for_timing_gain_and_seek_requirements() {
    use ferrite_songbird::{AudioPath, prepare_audio};
    use symphonia::core::codecs::CODEC_TYPE_PCM_F32LE;

    let manager = AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap();
    let compatible = opus_fixture("stereo-passthrough.opus");
    let trimmed = opus_fixture("stereo.opus");
    for (input, options) in [
        (&trimmed, PcmOptions::default()),
        (
            &compatible,
            PcmOptions {
                volume: 0.5,
                ..PcmOptions::default()
            },
        ),
        (
            &compatible,
            PcmOptions {
                start_at: Duration::from_millis(200),
                ..PcmOptions::default()
            },
        ),
    ] {
        let prepared = prepare_audio(&manager, input, options).await.unwrap();
        assert_eq!(prepared.path, AudioPath::Pcm);
        assert!(prepared.events.is_some());
        assert_eq!(
            parse(prepared.input).await.decoder.codec_params().codec,
            CODEC_TYPE_PCM_F32LE
        );
    }
}
