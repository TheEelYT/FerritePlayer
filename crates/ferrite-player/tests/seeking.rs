use std::{
    fs::{self, OpenOptions},
    io::Cursor,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ferrite_player::{
    AudioFormat, AudioPlayerManager, AudioSource, Error, FrameData, Input, ManagerConfig,
    MediaStream, PlaybackEvent, PlaybackState, Player, PlayerConfig, SourceFuture, SourceRequest,
};

struct TestWav(PathBuf);

impl TestWav {
    fn new(rate: u32, bits: u16, width: u16) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ferrite-seek-{}-{time}-{id}.wav",
            std::process::id()
        ));
        let stream = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let fixture = Self(path);
        let mut writer = hound::WavWriter::new_with_spec_ex(
            stream,
            hound::WavSpecEx {
                spec: hound::WavSpec {
                    channels: 1,
                    sample_rate: rate,
                    bits_per_sample: bits,
                    sample_format: hound::SampleFormat::Int,
                },
                bytes_per_sample: width,
            },
        )
        .unwrap();
        for frame in 0..rate {
            let time = f64::from(frame) / f64::from(rate);
            let signal = (time * 437.0 * std::f64::consts::TAU).sin() * (0.15 + 0.3 * time);
            writer
                .write_sample((signal * 2.0_f64.powi(i32::from(bits) - 1)) as i32)
                .unwrap();
        }
        writer.finalize().unwrap();
        fixture
    }

    fn input(&self) -> Input {
        Input::File(self.0.clone())
    }
}

impl Drop for TestWav {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn fixture(name: &str) -> Input {
    Input::File(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
}

fn manager() -> AudioPlayerManager {
    AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap()
}

async fn collect_pcm(player: &mut Player) -> Vec<f32> {
    let mut output = Vec::new();
    while let Some(frame) = player.next_frame().await.unwrap() {
        let FrameData::Pcm(samples) = frame.data else {
            panic!("expected PCM")
        };
        output.extend(samples);
    }
    output
}

fn mono_config() -> PlayerConfig {
    PlayerConfig {
        format: AudioFormat {
            sample_rate: 48_000,
            channels: 1,
        },
        ..PlayerConfig::default()
    }
}

#[tokio::test]
async fn wav_seek_discards_queued_audio_and_retains_pause_and_volume() {
    let wav = TestWav::new(48_000, 16, 2);
    let manager = manager();
    let config = mono_config();
    let mut original = manager.create_player(config).unwrap();
    original.play(&wav.input()).await.unwrap();
    let original = collect_pcm(&mut original).await;
    let mut player = manager.create_player(config).unwrap();
    player.set_volume(0.5).unwrap();
    player.play(&wav.input()).await.unwrap();
    player.next_frame().await.unwrap().unwrap();
    player.pause();
    let mut events = player.subscribe();

    let target = Duration::from_millis(625);
    assert_eq!(player.seek(target).await.unwrap(), target);
    assert!(
        matches!(events.recv().await.unwrap(), PlaybackEvent::Seeked { position } if position == target)
    );
    assert_eq!(player.position(), target);
    assert_eq!(player.state(), PlaybackState::Paused);
    assert!(matches!(player.next_frame().await, Err(Error::Paused)));
    player.resume();
    let frame = player.next_frame().await.unwrap().unwrap();
    assert_eq!(frame.position, target);
    let FrameData::Pcm(samples) = frame.data else {
        panic!("expected PCM")
    };
    assert_eq!(samples.len(), 960);
    assert!(
        samples
            .iter()
            .zip(&original[30_000..])
            .all(|(&actual, &expected)| actual == expected * 0.5)
    );
    let reported = player.position();
    assert_eq!(player.seek(reported).await.unwrap(), reported);

    player.seek(Duration::ZERO).await.unwrap();
    let tail = collect_pcm(&mut player).await;
    assert_eq!(tail.len(), original.len());
    assert!(
        tail.iter()
            .zip(original)
            .all(|(&actual, expected)| actual == expected * 0.5)
    );
}

#[tokio::test]
async fn wav_seek_preserves_resampler_phase_and_exact_total_length() {
    for (source_rate, target) in [
        (44_100, Duration::from_millis(731)),
        (96_000, Duration::from_nanos(712_345_678)),
    ] {
        let wav = TestWav::new(source_rate, 16, 2);
        let manager = manager();
        let mut player = manager.create_player(mono_config()).unwrap();
        player.play(&wav.input()).await.unwrap();
        let full = collect_pcm(&mut player).await;
        player.play_from(&wav.input(), target).await.unwrap();
        let start = (target.as_nanos() * 48_000).div_ceil(1_000_000_000) as usize;
        let tail = collect_pcm(&mut player).await;
        assert_eq!(tail.len(), 48_000 - start);
        assert_eq!(player.position(), Duration::from_secs(1));
        let max_error = tail
            .iter()
            .zip(&full[start..])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_error < 0.002,
            "rate {source_rate}, max sample error {max_error}"
        );
    }
}

#[tokio::test]
async fn a_24_bit_wav_with_four_byte_samples_seeks_correctly() {
    let wav = TestWav::new(48_000, 24, 4);
    let manager = manager();
    let mut player = manager.create_player(mono_config()).unwrap();
    player.play(&wav.input()).await.unwrap();
    let full = collect_pcm(&mut player).await;
    player
        .play_from(&wav.input(), Duration::from_millis(700))
        .await
        .unwrap();
    assert_eq!(collect_pcm(&mut player).await, full[33_600..]);
}

#[tokio::test]
async fn compressed_local_seek_matches_uninterrupted_decode() {
    let manager = manager();
    for (name, milliseconds) in [
        ("tone.flac", 155_u64),
        ("mp3-vbr.mp3", 1_250),
        #[cfg(feature = "webm")]
        ("stereo-video.webm", 350),
        #[cfg(feature = "aac")]
        ("stereo.m4a", 250),
        #[cfg(feature = "aac")]
        ("mono-fragmented.mp4", 250),
    ] {
        let input = fixture(name);
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        player.play(&input).await.unwrap();
        let original = collect_pcm(&mut player).await;
        player.play(&input).await.unwrap();
        let target = Duration::from_millis(milliseconds);
        assert_eq!(player.seek(target).await.unwrap(), target);
        let remaining = collect_pcm(&mut player).await;
        assert_eq!(
            remaining,
            original[(milliseconds * 48 * 2) as usize..],
            "{name}"
        );
    }
}

#[tokio::test]
async fn rejects_out_of_range_seek_and_allows_exact_end() {
    let manager = manager();
    for name in ["tone.flac", "mp3-cbr-16k.mp3"] {
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        let input = fixture(name);
        let metadata = player.play(&input).await.unwrap();
        let first = player.next_frame().await.unwrap().unwrap();
        assert_eq!(first.position, Duration::ZERO);
        let before = player.position();
        assert!(matches!(
            player.seek(Duration::from_secs(100)).await,
            Err(Error::SeekOutOfRange)
        ));
        assert_eq!(player.position(), before);
        assert_eq!(player.next_frame().await.unwrap().unwrap().position, before);
        if let Some(end) = metadata.duration {
            assert_eq!(player.seek(end).await.unwrap(), end);
            assert!(player.next_frame().await.unwrap().is_none());
            assert_eq!(player.state(), PlaybackState::Idle);
        }
    }
}

#[tokio::test]
async fn seeking_with_no_spare_stream_leaves_the_current_wave_queued() {
    let wav = TestWav::new(48_000, 16, 2);
    let manager = AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        max_open_streams: 1,
        ..ManagerConfig::default()
    })
    .unwrap();
    let mut player = manager
        .create_player(PlayerConfig {
            buffer_frames: 1,
            ..mono_config()
        })
        .unwrap();
    player.play(&wav.input()).await.unwrap();
    assert!(matches!(
        player.seek(Duration::from_millis(250)).await,
        Err(Error::Capacity("open stream"))
    ));
    assert_eq!(
        player.next_frame().await.unwrap().unwrap().position,
        Duration::ZERO
    );
}

struct ForwardSource;

impl AudioSource for ForwardSource {
    fn open<'a>(&'a self, _: SourceRequest<'a>) -> SourceFuture<'a> {
        Box::pin(async {
            Ok(Some(MediaStream::new(Cursor::new(include_bytes!(
                "fixtures/tone.flac"
            )))))
        })
    }
}

#[tokio::test]
async fn forward_only_inputs_and_idle_players_report_seek_errors() {
    let manager = manager();
    manager.register_source(ForwardSource).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    assert!(matches!(
        player.seek(Duration::ZERO).await,
        Err(Error::NoActiveTrack)
    ));
    let input = Input::Custom("forward-only".into());
    player.play(&input).await.unwrap();
    assert!(matches!(
        player.seek(Duration::ZERO).await,
        Err(Error::SeekUnsupported)
    ));
    assert!(matches!(
        player.play_from(&input, Duration::from_millis(50)).await,
        Err(Error::SeekUnsupported)
    ));
    assert_eq!(
        player.next_frame().await.unwrap().unwrap().position,
        Duration::ZERO
    );
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn ogg_opus_local_seek_matches_uninterrupted_decode() {
    let manager = manager();
    let input = fixture("stereo.opus");
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.play(&input).await.unwrap();
    let reference = collect_pcm(&mut player).await;
    player.play(&input).await.unwrap();
    player.next_frame().await.unwrap().unwrap();
    let target = Duration::from_millis(513);
    assert_eq!(player.seek(target).await.unwrap(), target);
    let seeked = collect_pcm(&mut player).await;
    assert_eq!(seeked, reference[513 * 48 * 2..]);
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn opus_after_seek_has_fresh_encoder_state() {
    let manager = manager();
    let config = PlayerConfig {
        output: ferrite_player::Output::Opus { bitrate: 128_000 },
        ..PlayerConfig::default()
    };
    let input = fixture("mp3-vbr.mp3");
    let target = Duration::from_millis(900);
    let mut fresh = manager.create_player(config).unwrap();
    fresh.play_from(&input, target).await.unwrap();
    let expected = fresh.next_frame().await.unwrap().unwrap();
    let mut player = manager.create_player(config).unwrap();
    player.play(&input).await.unwrap();
    for _ in 0..5 {
        player.next_frame().await.unwrap().unwrap();
    }
    assert_eq!(player.seek(target).await.unwrap(), target);
    let actual = player.next_frame().await.unwrap().unwrap();
    assert_eq!(actual.position, target);
    let (FrameData::Opus(actual), FrameData::Opus(expected)) = (actual.data, expected.data) else {
        panic!("expected Opus");
    };
    assert_eq!(actual, expected);
}
