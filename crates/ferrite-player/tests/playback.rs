use std::{io::Cursor, sync::Arc, time::Duration};

use ferrite_player::{
    AudioFormat, AudioPlayerManager, AudioSource, Container, Error, FrameData, Input,
    ManagerConfig, MediaStream, PlaybackEvent, PlaybackState, Player, PlayerConfig, SourceFuture,
    SourceRequest,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const FIXTURE: &[u8] = include_bytes!("fixtures/tone.flac");

const MP3_VBR: &[u8] = include_bytes!("fixtures/mp3-vbr.mp3");

#[cfg(feature = "opus")]
const OGG_OPUS: &[u8] = include_bytes!("fixtures/stereo.opus");
#[cfg(feature = "opus")]
const OPUS_FIXTURE_FRAMES: usize = 66_000;

struct MemorySource(Arc<[u8]>);

impl AudioSource for MemorySource {
    fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a> {
        Box::pin(async move {
            if matches!(request.input(), Input::Custom(key) if key == "tone") {
                return Ok(Some(MediaStream::new(Cursor::new(self.0.clone()))));
            }
            Ok(None)
        })
    }
}

async fn manager(bytes: impl Into<Arc<[u8]>>, config: ManagerConfig) -> AudioPlayerManager {
    let manager = AudioPlayerManager::new(config).unwrap();
    manager.register_source(MemorySource(bytes.into())).await;
    manager
}

fn input() -> Input {
    Input::Custom("tone".into())
}

fn wav(rate: u32, channels: u16, frames: u32, samples: [i16; 2]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut writer = hound::WavWriter::new(
        Cursor::new(&mut bytes),
        hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..frames {
        for &sample in &samples[..usize::from(channels)] {
            writer.write_sample(sample).unwrap();
        }
    }
    writer.finalize().unwrap();
    bytes
}

async fn collect(player: &mut Player) -> Vec<f32> {
    tokio::time::timeout(TIMEOUT, async {
        let mut samples = Vec::new();
        while let Some(frame) = player.next_frame().await.unwrap() {
            let FrameData::Pcm(pcm) = frame.data else {
                panic!("expected PCM")
            };
            assert_eq!(
                pcm.len(),
                frame.sample_frames * usize::from(frame.format.channels)
            );
            samples.extend(pcm);
        }
        samples
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn managed_players_can_repeatedly_play_and_release_shared_resources() {
    let manager = manager(
        wav(48_000, 1, 4_800, [8_192, 0]),
        ManagerConfig {
            max_workers: 2,
            max_players: 16,
            max_open_streams: 16,
            ..ManagerConfig::default()
        },
    )
    .await;
    tokio::time::timeout(TIMEOUT, async {
        for _ in 0..4 {
            let mut players = tokio::task::JoinSet::new();
            for _ in 0..16 {
                let mut player = manager
                    .create_player(PlayerConfig {
                        buffer_frames: 1,
                        ..PlayerConfig::default()
                    })
                    .unwrap();
                players.spawn(async move {
                    player.play(&input()).await.unwrap();
                    assert_eq!(collect(&mut player).await.len(), 9_600);
                    assert_eq!(player.position(), Duration::from_millis(100));
                });
            }
            while let Some(result) = players.join_next().await {
                result.unwrap();
            }
        }
        assert!(manager.probe(&input()).await.is_ok());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mp3_and_flac_expose_bounded_display_tags() {
    let manager = manager(MP3_VBR, ManagerConfig::default()).await;
    let tags = manager.probe(&input()).await.unwrap().tags;
    assert_eq!(
        tags.title.as_deref(),
        Some("FerritePlayer generated VBR tone")
    );
    assert_eq!(tags.artist, None);

    let mut vorbis = [0, 0, 0, 0, 3, 0, 0, 0].to_vec();
    let album = format!("ALBUM={}", "x".repeat(400));
    for tag in ["TITLE=Night\nTrain\u{202e}", "ARTIST=FerritePlayer", &album] {
        vorbis.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        vorbis.extend_from_slice(tag.as_bytes());
    }
    let mut flac = FIXTURE[..42].to_vec();
    let last = flac[4] & 0x80;
    flac[4] &= 0x7f;
    let length = (vorbis.len() as u32).to_be_bytes();
    flac.extend_from_slice(&[last | 4, length[1], length[2], length[3]]);
    flac.extend_from_slice(&vorbis);
    flac.extend_from_slice(&FIXTURE[42..]);
    let manager = self::manager(flac, ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    let tags = player.play(&input()).await.unwrap().tags;
    assert_eq!(tags.title.as_deref(), Some("NightTrain"));
    assert_eq!(tags.artist.as_deref(), Some("FerritePlayer"));
    assert_eq!(tags.album.unwrap().len(), 256);
    assert_eq!(collect(&mut player).await.len(), 24_000);
}

#[tokio::test]
async fn pcm_metadata_positions_and_partial_frame() {
    let manager = manager(
        wav(48_000, 2, 1_001, [16_384, -8_192]),
        ManagerConfig::default(),
    )
    .await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.set_volume(0.5).unwrap();
    let mut events = player.subscribe();
    let metadata = manager.probe(&input()).await.unwrap();
    assert_eq!(metadata.container, Container::Wav);
    assert_eq!(metadata.channels, 2);
    assert_eq!(metadata.duration, Some(Duration::from_nanos(20_854_166)));
    assert_eq!(player.play(&input()).await.unwrap(), metadata);
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Loaded(_)
    ));
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Started
    ));
    let first = player.next_frame().await.unwrap().unwrap();
    assert_eq!(first.position, Duration::ZERO);
    assert_eq!(first.sample_frames, 960);
    let FrameData::Pcm(pcm) = first.data else {
        panic!("expected PCM")
    };
    assert!(
        pcm.as_chunks::<2>()
            .0
            .iter()
            .all(|pair| *pair == [0.25, -0.125])
    );
    let tail = player.next_frame().await.unwrap().unwrap();
    assert_eq!(tail.position, Duration::from_millis(20));
    assert_eq!(tail.sample_frames, 41);
    assert!(player.next_frame().await.unwrap().is_none());
    assert_eq!(player.position(), metadata.duration.unwrap());
    assert_eq!(player.state(), PlaybackState::Idle);
    assert!(matches!(events.recv().await.unwrap(), PlaybackEvent::Ended));
}

#[tokio::test]
async fn resampling_preserves_duration_and_mono_to_stereo_signal() {
    let manager = manager(wav(44_100, 1, 4_411, [8_192, 0]), ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    let pcm = collect(&mut player).await;
    assert_eq!(pcm.len(), 2 * (4_411 * 48_000 / 44_100));
    assert!(
        pcm.as_chunks::<2>()
            .0
            .iter()
            .all(|frame| (frame[0] - frame[1]).abs() < 1e-6)
    );
    assert!((pcm[2_000] - 0.25).abs() < 0.01);
    assert!((pcm[pcm.len() - 20] - 0.25).abs() < 0.025);
}

#[tokio::test]
async fn resampling_handles_short_and_unusual_rate_ratios() {
    for (source_rate, target_rate, input_frames) in [
        (8_000, 192_000, 27),
        (192_000, 8_000, 2_050),
        (44_100, 48_000, 1),
        (48_001, 48_000, 1_024),
        (192_000, 8_000, 1),
    ] {
        let manager = manager(
            wav(source_rate, 1, input_frames, [8_192, 0]),
            ManagerConfig::default(),
        )
        .await;
        let mut player = manager
            .create_player(PlayerConfig {
                format: AudioFormat {
                    sample_rate: target_rate,
                    channels: 1,
                },
                ..PlayerConfig::default()
            })
            .unwrap();
        player.play(&input()).await.unwrap();
        let actual = collect(&mut player).await;
        let expected = input_frames * target_rate / source_rate;
        assert_eq!(
            actual.len(),
            expected as usize,
            "{source_rate} to {target_rate}"
        );
        assert!(actual.iter().all(|sample| sample.is_finite()));
    }
}

#[tokio::test]
async fn downmix_and_gain_clip() {
    let manager = manager(
        wav(48_000, 2, 960, [32_000, 24_000]),
        ManagerConfig::default(),
    )
    .await;
    let mut player = manager
        .create_player(PlayerConfig {
            format: AudioFormat {
                sample_rate: 48_000,
                channels: 1,
            },
            ..PlayerConfig::default()
        })
        .unwrap();
    assert!(player.set_volume(f32::NAN).is_err());
    player.set_volume(2.0).unwrap();
    player.play(&input()).await.unwrap();
    let samples = collect(&mut player).await;
    assert_eq!(samples, vec![1.0; 960]);
}

#[tokio::test]
async fn decodes_generated_flac_fixture() {
    let manager = manager(FIXTURE, ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    let metadata = player.play(&input()).await.unwrap();
    assert_eq!(metadata.container, Container::Flac);
    assert_eq!(metadata.duration, Some(Duration::from_millis(250)));
    let samples = collect(&mut player).await;
    assert_eq!(samples.len(), 24_000);
    assert!(samples.iter().any(|sample| sample.abs() > 0.08));
}

#[tokio::test]
async fn decodes_integer_and_float_wav_representations() {
    for (bits, sample_format) in [
        (8, hound::SampleFormat::Int),
        (16, hound::SampleFormat::Int),
        (24, hound::SampleFormat::Int),
        (32, hound::SampleFormat::Int),
        (32, hound::SampleFormat::Float),
    ] {
        let mut bytes = Vec::new();
        let mut writer = hound::WavWriter::new(
            Cursor::new(&mut bytes),
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: bits,
                sample_format,
            },
        )
        .unwrap();
        match sample_format {
            hound::SampleFormat::Int => writer.write_sample(1_i32 << (bits - 3)).unwrap(),
            hound::SampleFormat::Float => writer.write_sample(0.25_f32).unwrap(),
        }
        writer.finalize().unwrap();
        let manager = manager(bytes, ManagerConfig::default()).await;
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        assert_eq!(player.play(&input()).await.unwrap().bits_per_sample, bits);
        assert_eq!(collect(&mut player).await, [0.25, 0.25]);
    }
}

#[tokio::test]
async fn decodes_24_bit_stereo_flac_with_independent_channels() {
    let data = &include_bytes!("fixtures/stereo.flac")[..];
    let manager = manager(data, ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    let metadata = player.play(&input()).await.unwrap();
    assert_eq!(metadata.bits_per_sample, 24);
    assert_eq!(metadata.channels, 2);
    let pcm = collect(&mut player).await;
    assert_eq!(pcm.len(), 4_800 * 2);
    assert!(
        pcm.as_chunks::<2>()
            .0
            .iter()
            .any(|frame| (frame[0] - frame[1]).abs() > 0.10)
    );
}

#[tokio::test]
async fn mp3_vbr_metadata_and_gapless_trim_match_the_generated_signal() {
    assert!(MP3_VBR.starts_with(b"ID3"));
    assert!(MP3_VBR[MP3_VBR.len() - 128..].starts_with(b"TAG"));
    let manager = manager(MP3_VBR, ManagerConfig::default()).await;
    let metadata = manager.probe(&input()).await.unwrap();
    assert_eq!(metadata.container, Container::Mp3);
    assert_eq!(metadata.duration, Some(Duration::from_secs(2)));
    assert_eq!(metadata.sample_rate, 44_100);
    assert_eq!(metadata.channels, 2);
    assert_eq!(metadata.source_bits_per_sample(), None);

    let mut player = manager
        .create_player(PlayerConfig {
            format: AudioFormat {
                sample_rate: 44_100,
                channels: 2,
            },
            ..PlayerConfig::default()
        })
        .unwrap();
    player.play(&input()).await.unwrap();
    let pcm = collect(&mut player).await;
    assert_eq!(pcm.len(), 88_200 * 2);
    assert_eq!(player.position(), Duration::from_secs(2));
    assert!(
        pcm.as_chunks::<2>()
            .0
            .iter()
            .any(|frame| (frame[0] - frame[1]).abs() > 0.1)
    );
    assert!(pcm.iter().all(|sample| sample.is_finite()));
}

#[tokio::test]
async fn tagless_mono_mp3_decodes_at_mpeg2_and_mpeg25_rates() {
    for (audio, source_rate) in [
        (&include_bytes!("fixtures/mp3-cbr-16k.mp3")[..], 16_000),
        (&include_bytes!("fixtures/mp3-cbr-8k.mp3")[..], 8_000),
    ] {
        assert_eq!(audio[0], 0xff);
        let manager = manager(audio, ManagerConfig::default()).await;
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        let metadata = player.play(&input()).await.unwrap();
        assert_eq!(metadata.container, Container::Mp3);
        assert_eq!(metadata.duration, None);
        assert_eq!(metadata.sample_rate, source_rate);
        assert_eq!(metadata.channels, 1);
        let pcm = collect(&mut player).await;
        let source_frames = nanomp3::frames(audio)
            .map(|frame| frame.samples)
            .sum::<usize>();
        assert_eq!(pcm.len(), source_frames * 48_000 / source_rate as usize * 2);
        assert!(pcm.iter().any(|sample| sample.abs() > 0.08));
        assert!(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == frame[1])
        );
    }
}

#[tokio::test]
async fn rejects_oversized_or_incomplete_mp3_metadata() {
    let oversized = &b"ID3\x04\0\0\0\x40\0\0"[..];
    let truncated = &b"ID3\x04\0\0\0\0\0\x15short"[..];
    for (data, expected) in [
        (oversized, "exceeds 1 MiB"),
        (truncated, "truncated ID3v2 tag"),
    ] {
        let manager = manager(data, ManagerConfig::default()).await;
        assert!(
            matches!(manager.probe(&input()).await, Err(Error::Decode(message)) if message.contains(expected))
        );
    }
}

#[tokio::test]
async fn reports_truncated_mp3_payload_and_missing_declared_frames() {
    let last = nanomp3::frames(MP3_VBR).last().unwrap();
    let payload_end = last.offset + last.data.len();
    for (end, expected) in [
        (payload_end - 1, "truncated MP3 frame"),
        (last.offset, "before its declared frame count"),
    ] {
        let manager = manager(&MP3_VBR[..end], ManagerConfig::default()).await;
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        player.play(&input()).await.unwrap();
        loop {
            match player.next_frame().await {
                Ok(Some(_)) => {}
                Err(Error::Decode(message)) if message.contains(expected) => break,
                other => panic!("expected {expected}, got {other:?}"),
            }
        }
        assert_eq!(player.state(), PlaybackState::Idle);
    }
}

#[tokio::test]
async fn rejects_midstream_mp3_format_changes() {
    let a = include_bytes!("fixtures/mp3-cbr-16k.mp3");
    let b = include_bytes!("fixtures/mp3-cbr-8k.mp3");
    let manager = manager(
        [a.as_slice(), b.as_slice()].concat(),
        ManagerConfig::default(),
    )
    .await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    loop {
        match player.next_frame().await {
            Ok(Some(_)) => {}
            Err(Error::Decode(message))
                if message.contains("sample rate or channel count changed") =>
            {
                break;
            }
            other => panic!("expected MP3 format change error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn rejects_oversized_media_headers() {
    let mut bytes = wav(48_000, 1, 4, [8_192, 0]);
    let junk_size = 2_u32 * 1024 * 1024;
    let mut junk = b"JUNK".to_vec();
    junk.extend_from_slice(&junk_size.to_le_bytes());
    junk.resize(8 + junk_size as usize, 0);
    bytes.splice(12..12, junk);
    let riff_size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    let manager = manager(bytes, ManagerConfig::default()).await;
    assert!(
        matches!(manager.probe(&input()).await, Err(Error::Decode(message)) if message.contains("read budget"))
    );
}

#[tokio::test]
async fn source_cancellation_survives_open_and_signals_stop() {
    struct CancellableSource(tokio::sync::mpsc::Sender<ferrite_player::SourceCancellation>);

    impl AudioSource for CancellableSource {
        fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a> {
            Box::pin(async move {
                self.0.send(request.cancellation()).await.unwrap();
                Ok(Some(MediaStream::new(Cursor::new(FIXTURE))))
            })
        }
    }

    let manager = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
    let (report, mut signals) = tokio::sync::mpsc::channel(1);
    manager.register_source(CancellableSource(report)).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    let signal = signals.recv().await.unwrap();
    assert!(!signal.is_cancelled());
    player.stop();
    tokio::time::timeout(TIMEOUT, signal.cancelled())
        .await
        .unwrap();
}

#[tokio::test]
async fn rejects_unrecognized_truncated_and_corrupt_data() {
    let config = ManagerConfig::default();
    let unknown = manager(&b"TEXT not an audio file"[..], config.clone()).await;
    assert!(matches!(
        unknown.probe(&input()).await,
        Err(Error::UnsupportedFormat)
    ));

    let mut truncated = wav(48_000, 1, 1_000, [8_192, 0]);
    truncated.truncate(truncated.len() - 100);
    let truncated = manager(truncated, config.clone()).await;
    let mut player = truncated.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    let mut events = player.subscribe();
    assert!(matches!(player.next_frame().await, Err(Error::Decode(_))));
    assert_eq!(player.state(), PlaybackState::Idle);
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Failed { .. }
    ));

    let mut data = FIXTURE.to_vec();
    let last = data.len() - 1;
    data[last] ^= 1;
    let corrupt = manager(data, config).await;
    let mut player = corrupt.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    let mut failed = false;
    while let Some(frame) = player.next_frame().await.transpose() {
        if matches!(frame, Err(Error::Decode(_))) {
            failed = true;
            break;
        }
        frame.unwrap();
    }
    assert!(failed);
}

#[tokio::test]
async fn local_files_require_explicit_permission() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
    let input = Input::File(path);
    let restricted = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
    assert!(matches!(
        restricted.probe(&input).await,
        Err(Error::LocalFileDenied)
    ));
    let trusted = AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap();
    assert_eq!(
        trusted.probe(&input).await.unwrap().container,
        Container::Flac
    );
}

#[tokio::test]
async fn playback_controls_and_replacement_have_distinct_events() {
    let manager = manager(wav(48_000, 1, 48_000, [8192, 0]), ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    player.play(&input()).await.unwrap();
    let mut events = player.subscribe();
    player.pause();
    assert_eq!(player.state(), PlaybackState::Paused);
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Paused
    ));
    assert!(matches!(player.next_frame().await, Err(Error::Paused)));
    assert_eq!(player.position(), Duration::ZERO);
    player.resume();
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Resumed
    ));
    player.next_frame().await.unwrap().unwrap();
    assert!(player.play(&Input::Custom("missing".into())).await.is_err());
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Failed { .. }
    ));
    assert_eq!(player.position(), Duration::from_millis(20));
    player.play(&input()).await.unwrap();
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Replaced
    ));
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Loaded(_)
    ));
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Started
    ));
    assert_eq!(player.position(), Duration::ZERO);
    player.stop();
    assert!(matches!(
        events.recv().await.unwrap(),
        PlaybackEvent::Stopped
    ));
    assert!(player.next_frame().await.unwrap().is_none());
    assert_eq!(player.state(), PlaybackState::Idle);
}

#[tokio::test]
async fn a_full_buffer_does_not_hold_a_worker_and_drop_releases_slots() {
    let manager = manager(
        wav(48_000, 1, 48_000, [8192, 0]),
        ManagerConfig {
            max_workers: 1,
            max_players: 2,
            max_open_streams: 2,
            ..ManagerConfig::default()
        },
    )
    .await;
    let config = PlayerConfig {
        buffer_frames: 1,
        ..PlayerConfig::default()
    };
    let mut one = manager.create_player(config).unwrap();
    let mut two = manager.create_player(config).unwrap();
    assert!(matches!(
        manager.create_player(config),
        Err(Error::Capacity("player"))
    ));
    one.play(&input()).await.unwrap();
    one.pause();
    tokio::time::timeout(TIMEOUT, async {
        two.play(&input()).await.unwrap();
        two.next_frame().await.unwrap().unwrap();
        assert_eq!(one.position(), Duration::ZERO);
        assert_eq!(two.position(), Duration::from_millis(20));
        assert!(matches!(
            manager.probe(&input()).await,
            Err(Error::Capacity("open stream"))
        ));
        drop(one);
        loop {
            match manager.probe(&input()).await {
                Ok(_) => break,
                Err(Error::Capacity(_)) => tokio::task::yield_now().await,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .unwrap();
    assert!(manager.create_player(config).is_ok());
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn encoded_packets_decode_and_cover_lookahead_and_final_padding() {
    let manager = manager(wav(48_000, 1, 1_920, [8_192, 0]), ManagerConfig::default()).await;
    let mut player = manager
        .create_player(PlayerConfig {
            format: AudioFormat {
                sample_rate: 48_000,
                channels: 1,
            },
            output: ferrite_player::Output::Opus { bitrate: 128_000 },
            ..PlayerConfig::default()
        })
        .unwrap();
    player.play(&input()).await.unwrap();
    let delay = player.opus_lookahead().unwrap() as usize;
    let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
    let mut decoded = Vec::new();
    let mut valid = Vec::new();
    while let Some(frame) = player.next_frame().await.unwrap() {
        let FrameData::Opus(packet) = frame.data else {
            panic!("expected Opus")
        };
        let mut pcm = [0.0_f32; 960];
        assert_eq!(decoder.decode_float(&packet, &mut pcm, false).unwrap(), 960);
        decoded.extend_from_slice(&pcm);
        valid.push(frame.sample_frames);
    }
    assert_eq!(valid, [960, 960, 0]);
    assert!(decoded.len() >= delay + 1_920);
    assert!(
        decoded[delay..delay + 1_920]
            .iter()
            .all(|sample| sample.is_finite())
    );
    assert_eq!(player.position(), Duration::from_millis(40));
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn ogg_opus_preserves_trimmed_length_stereo_and_tags() {
    let manager = manager(OGG_OPUS, ManagerConfig::default()).await;
    let mut player = manager.create_player(PlayerConfig::default()).unwrap();
    let metadata = player.play(&input()).await.unwrap();
    assert_eq!(metadata.container, Container::OggOpus);
    assert_eq!((metadata.sample_rate, metadata.channels), (48_000, 2));
    assert_eq!(metadata.source_bits_per_sample(), None);
    assert_eq!(metadata.duration, None);
    assert_eq!(
        metadata.tags.title.as_deref(),
        Some("FerritePlayer generated stereo Opus")
    );
    let pcm = collect(&mut player).await;
    assert_eq!(pcm.len(), OPUS_FIXTURE_FRAMES * 2);
    let (stereo, _) = pcm.as_chunks::<2>();
    let (left, right) = stereo.iter().fold((0.0, 0.0), |(l, r), frame| {
        (l + frame[0].powi(2), r + frame[1].powi(2))
    });
    assert!(right > 0.0 && left > 2.0 * right);
    assert!(stereo.iter().any(|frame| frame[0] * frame[1] < -0.01));
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn ogg_opus_corrupt_or_truncated_tail_reports_failure() {
    let mut corrupt = OGG_OPUS.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    let truncated = &OGG_OPUS[..OGG_OPUS.len() - 1];
    for (bytes, reason) in [
        (&corrupt[..], "Ogg page failed validation"),
        (truncated, "Ogg page read failed"),
    ] {
        let manager = manager(bytes, ManagerConfig::default()).await;
        let mut player = manager.create_player(PlayerConfig::default()).unwrap();
        let mut events = player.subscribe();
        player.play(&input()).await.unwrap();
        tokio::time::timeout(TIMEOUT, async {
            loop {
                match player.next_frame().await {
                    Ok(Some(_)) => continue,
                    Err(Error::Decode(message)) if message.contains(reason) => break,
                    other => panic!("expected Ogg decode failure, got {other:?}"),
                }
            }
            loop {
                if let PlaybackEvent::Failed { message } = events.recv().await.unwrap() {
                    assert!(message.contains(reason));
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
}

#[cfg(feature = "opus")]
#[tokio::test]
async fn source_opus_snapshot_preserves_packets_and_holds_a_player_slot() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/stereo-passthrough.opus");
    let file = Input::File(path);
    let restricted = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
    assert!(matches!(
        restricted.prepare_stereo_opus(&file).await,
        Err(Error::LocalFileDenied)
    ));
    assert!(
        restricted
            .prepare_stereo_opus(&input())
            .await
            .unwrap()
            .is_none()
    );

    let manager = AudioPlayerManager::new(ManagerConfig {
        max_players: 1,
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap();
    let mut track = manager.prepare_stereo_opus(&file).await.unwrap().unwrap();
    assert_eq!(track.len(), 70);
    assert_eq!(
        track.metadata().duration,
        Some(Duration::from_millis(1_400))
    );
    assert!(matches!(
        manager.create_player(PlayerConfig::default()),
        Err(Error::Capacity("player"))
    ));

    let mut ogg = ogg::PacketReader::new(Cursor::new(include_bytes!(
        "fixtures/stereo-passthrough.opus"
    )));
    assert!(
        ogg.read_packet_expected()
            .unwrap()
            .data
            .starts_with(b"OpusHead")
    );
    assert!(
        ogg.read_packet_expected()
            .unwrap()
            .data
            .starts_with(b"OpusTags")
    );
    for packet in &mut track {
        assert_eq!(packet, ogg.read_packet_expected().unwrap().data);
    }
    assert!(ogg.read_packet().unwrap().is_none());
    drop(track);
    manager.create_player(PlayerConfig::default()).unwrap();
}

#[cfg(any(feature = "webm", feature = "aac"))]
struct ContainerFixture {
    file: &'static str,
    bytes: &'static [u8],
    container: Container,
    rate: u32,
    channels: u16,
    frames: usize,
}

#[cfg(any(feature = "webm", feature = "aac"))]
const CONTAINER_FIXTURES: &[ContainerFixture] = &[
    #[cfg(feature = "webm")]
    ContainerFixture {
        file: "mono.webm",
        bytes: include_bytes!("fixtures/mono.webm"),
        container: Container::WebmOpus,
        rate: 48_000,
        channels: 1,
        frames: 12_000,
    },
    #[cfg(feature = "webm")]
    ContainerFixture {
        file: "stereo-video.webm",
        bytes: include_bytes!("fixtures/stereo-video.webm"),
        container: Container::WebmOpus,
        rate: 48_000,
        channels: 2,
        frames: 66_000,
    },
    #[cfg(feature = "aac")]
    ContainerFixture {
        file: "stereo.m4a",
        bytes: include_bytes!("fixtures/stereo.m4a"),
        container: Container::Mp4Aac,
        rate: 44_100,
        channels: 2,
        frames: 22_050 + 1_024,
    },
    #[cfg(feature = "aac")]
    ContainerFixture {
        file: "stereo-mediafoundation.m4a",
        bytes: include_bytes!("fixtures/stereo-mediafoundation.m4a"),
        container: Container::Mp4Aac,
        rate: 44_100,
        channels: 2,
        frames: 18_432,
    },
    #[cfg(feature = "aac")]
    ContainerFixture {
        file: "mono-fragmented.mp4",
        bytes: include_bytes!("fixtures/mono-fragmented.mp4"),
        container: Container::Mp4Aac,
        rate: 48_000,
        channels: 1,
        frames: 24_000 + 1_024,
    },
];

#[cfg(any(feature = "webm", feature = "aac"))]
impl ContainerFixture {
    fn config(&self) -> PlayerConfig {
        PlayerConfig {
            format: AudioFormat {
                sample_rate: self.rate,
                channels: self.channels,
            },
            ..PlayerConfig::default()
        }
    }

    fn check_pcm(&self, samples: &[f32]) {
        assert_eq!(
            samples.len(),
            self.frames * usize::from(self.channels),
            "{}",
            self.file
        );
        assert!(
            samples.iter().all(|sample| sample.is_finite()),
            "{}",
            self.file
        );
        assert!(
            samples.iter().any(|sample| sample.abs() > 0.05),
            "{}",
            self.file
        );
        if self.channels == 2 {
            let (stereo, _) = samples.as_chunks::<2>();
            let (left, right) = stereo.iter().fold((0.0, 0.0), |(left, right), frame| {
                (left + frame[0].powi(2), right + frame[1].powi(2))
            });
            assert!(right > 0.0 && left > 2.0 * right, "{}", self.file);
            assert!(
                stereo.iter().any(|[left, right]| left * right < -0.01),
                "{}",
                self.file
            );
        }
    }
}

#[cfg(any(feature = "webm", feature = "aac"))]
#[tokio::test]
async fn webm_and_mp4_files_decode_at_native_rate_with_distinct_channels() {
    let manager = AudioPlayerManager::new(ManagerConfig {
        allow_local_files: true,
        ..ManagerConfig::default()
    })
    .unwrap();
    for fixture in CONTAINER_FIXTURES {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture.file);
        let mut player = manager.create_player(fixture.config()).unwrap();
        let metadata = player.play(&Input::File(path)).await.unwrap();
        assert_eq!(metadata.container, fixture.container);
        assert_eq!(metadata.sample_rate, fixture.rate);
        assert_eq!(metadata.channels, fixture.channels);
        assert_eq!(metadata.source_bits_per_sample(), None);
        fixture.check_pcm(&collect(&mut player).await);
    }
}

#[cfg(any(feature = "webm", feature = "aac"))]
#[tokio::test]
async fn truncated_webm_and_mp4_report_a_playback_error() {
    for fixture in CONTAINER_FIXTURES {
        let truncated = &fixture.bytes[..fixture.bytes.len() / 2];
        let manager = manager(truncated, ManagerConfig::default()).await;
        let mut player = manager.create_player(fixture.config()).unwrap();
        player.play(&input()).await.unwrap();
        let result = tokio::time::timeout(TIMEOUT, async {
            loop {
                match player.next_frame().await {
                    Ok(Some(_)) => continue,
                    result => break result,
                }
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(result, Err(Error::Io(_) | Error::Decode(_))),
            "{}: {result:?}",
            fixture.file
        );
    }
}

#[cfg(feature = "aac")]
#[tokio::test]
async fn mp4_rejects_compact_oversized_sample_index_before_demuxing() {
    let file = include_bytes!("fixtures/stereo.m4a");
    let mut oversized = file.to_vec();
    let tag = file
        .windows(4)
        .position(|window| window == b"stsz")
        .unwrap();
    oversized[tag + 12..tag + 16].copy_from_slice(&1_000_000_u32.to_be_bytes());
    let manager = manager(oversized, ManagerConfig::default()).await;
    assert!(
        matches!(manager.probe(&input()).await, Err(Error::Io(error)) if error.to_string().contains("sample index"))
    );
}

#[cfg(feature = "http")]
mod http {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::oneshot,
    };

    async fn request(listener: &TcpListener) -> (TcpStream, String) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            assert!(request.len() < 8_192);
            request.push(socket.read_u8().await.unwrap());
        }
        (socket, String::from_utf8(request).unwrap())
    }

    async fn chunk(socket: &mut TcpStream, payload: &[u8]) {
        socket
            .write_all(format!("{:X}\r\n", payload.len()).as_bytes())
            .await
            .unwrap();
        socket.write_all(payload).await.unwrap();
        socket.write_all(b"\r\n").await.unwrap();
    }

    #[tokio::test]
    async fn follows_relative_redirect_and_delivers_before_response_finishes() {
        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/redirect", listener.local_addr().unwrap());
            let (finish, wait) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut first, req) = request(&listener).await;
                assert!(req.starts_with("GET /redirect "));
                first.write_all(b"HTTP/1.1 302 Found\r\nLocation: /audio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                drop(first);
                let (mut socket, req) = request(&listener).await;
                assert!(req.starts_with("GET /audio "));
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
                let payload = wav(48_000, 1, 8_000, [8_192, 0]);
                chunk(&mut socket, &payload[..2]).await;
                chunk(&mut socket, &payload[2..4096]).await;
                wait.await.unwrap();
                chunk(&mut socket, &payload[4096..]).await;
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            });
            let manager = AudioPlayerManager::new(ManagerConfig {
                allow_private_http: true,
                ..ManagerConfig::default()
            }).unwrap();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            let metadata = player.play(&Input::Http(url)).await.unwrap();
            assert_eq!(metadata.container, Container::Wav);
            assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 960);
            finish.send(()).unwrap();
            assert_eq!(collect(&mut player).await.len(), (8_000 - 960) * 2);
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn icy_metadata_is_removed_and_the_station_is_reported() {
        tokio::time::timeout(TIMEOUT, async {
            let baseline = manager(MP3_VBR, ManagerConfig::default()).await;
            let mut expected = baseline.create_player(PlayerConfig::default()).unwrap();
            expected.play(&input()).await.unwrap();
            let expected_pcm = collect(&mut expected).await;

            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/radio", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, request) = request(&listener).await;
                assert!(request.to_ascii_lowercase().contains("icy-metadata: 1\r\n"));
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: audio/mpeg\r\nIcy-Name: Ferrite Fixture Radio\r\nIcy-MetaInt: 601\r\nConnection: close\r\n\r\n").await.unwrap();
                for (index, audio) in MP3_VBR.chunks(601).enumerate() {
                    chunk(&mut socket, audio).await;
                    if audio.len() == 601 {
                        if index == 0 {
                            chunk(&mut socket, &[2]).await;
                            chunk(&mut socket, b"StreamTitle='Generated tone';\0\0\0").await;
                        } else {
                            chunk(&mut socket, &[0]).await;
                        }
                    }
                }
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            });
            let manager = private_test_manager();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            let metadata = player.play(&Input::Http(url)).await.unwrap();
            assert_eq!(metadata.container, Container::Mp3);
            assert_eq!(metadata.tags.station.as_deref(), Some("Ferrite Fixture Radio"));
            assert_eq!(metadata.tags.title.as_deref(), Some("FerritePlayer generated VBR tone"));
            assert!(matches!(player.seek(Duration::from_millis(20)).await, Err(Error::SeekUnsupported)));
            assert_eq!(collect(&mut player).await, expected_pcm);
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn managed_custom_http_stream_uses_proxy_and_reports_a_body_limit() {
        struct WebFixture(String);

        impl AudioSource for WebFixture {
            fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a> {
                Box::pin(async move { request.open_http(&self.0).await.map(Some) })
            }
        }

        tokio::time::timeout(TIMEOUT, async {
            let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = proxy.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, connect) = request(&proxy).await;
                assert!(connect.starts_with("CONNECT 93.184.216.34:80 HTTP/1.1"));
                socket.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    assert!(head.len() < 8_192);
                    head.push(socket.read_u8().await.unwrap());
                }
                assert!(head.starts_with(b"GET /live.wav HTTP/1.1"));
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
                chunk(&mut socket, &wav(48_000, 1, 3_000, [8_192, 0])).await;
                // The client should close the connection without waiting for the final chunk.
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            });
            let manager = AudioPlayerManager::new_with_web_proxy(
                ManagerConfig {
                    max_http_bytes: std::num::NonZeroU64::new(4_500),
                    ..ManagerConfig::default()
                },
                ferrite_player::WebProxy::Url(format!("http://{address}")),
            ).unwrap();
            manager.register_source(WebFixture("http://93.184.216.34/live.wav".into())).await;
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            let mut events = player.subscribe();
            player.play(&input()).await.unwrap();
            for _ in 0..2 {
                assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 960);
            }
            assert!(matches!(
                player.next_frame().await,
                Err(Error::HttpByteLimit { limit: 4_500 })
            ));
            while let Ok(event) = events.recv().await {
                if let PlaybackEvent::Failed { message } = event {
                    assert!(message.contains("4500-byte transfer limit"));
                    break;
                }
            }
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_http_seek_cannot_reset_the_budget_of_an_active_track() {
        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = Input::Http(format!("http://{}/audio", listener.local_addr().unwrap()));
            let audio = wav(48_000, 1, 1_000, [8_192, 0]);
            let limit = audio.len() as u64;
            let server = tokio::spawn(async move {
                for _ in 0..2 {
                    let (mut socket, request) = request(&listener).await;
                    assert!(!request.to_ascii_lowercase().contains("range:"));
                    let headers = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"budget-fixture\"\r\nConnection: close\r\n\r\n",
                        audio.len()
                    );
                    socket.write_all(headers.as_bytes()).await.unwrap();
                    socket.write_all(&audio).await.unwrap();
                }
            });
            let manager = AudioPlayerManager::new(ManagerConfig {
                allow_private_http: true,
                max_http_bytes: std::num::NonZeroU64::new(limit),
                ..ManagerConfig::default()
            }).unwrap();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            player.play(&url).await.unwrap();
            assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 960);
            assert!(matches!(
                player.seek(Duration::from_millis(10)).await,
                Err(Error::HttpByteLimit { limit: hit }) if hit == limit
            ));
            assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 40);
            assert!(player.next_frame().await.unwrap().is_none());

            player.play(&url).await.unwrap();
            assert_eq!(collect(&mut player).await.len(), 2_000);
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn mp3_frames_arrive_before_http_upload_finishes() {
        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/audio", listener.local_addr().unwrap());
            let (finish, wait) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = request(&listener).await;
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n").await.unwrap();
                // Split the ID3 header across HTTP chunks and hold back most of the file.
                chunk(&mut socket, &MP3_VBR[..2]).await;
                chunk(&mut socket, &MP3_VBR[2..4_096]).await;
                wait.await.unwrap();
                chunk(&mut socket, &MP3_VBR[4_096..]).await;
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            });
            let manager = AudioPlayerManager::new(ManagerConfig {
                allow_private_http: true,
                ..ManagerConfig::default()
            }).unwrap();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            assert_eq!(player.play(&Input::Http(url)).await.unwrap().container, Container::Mp3);
            assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 960);
            finish.send(()).unwrap();
            assert_eq!(collect(&mut player).await.len(), (96_000 - 960) * 2);
            server.await.unwrap();
        }).await.unwrap();
    }

    #[cfg(feature = "opus")]
    #[tokio::test]
    async fn ogg_opus_frames_arrive_before_http_upload_finishes() {
        fn after_page(data: &[u8], start: usize) -> usize {
            assert_eq!(&data[start..start + 4], b"OggS");
            let table = start + 27;
            let body = table + usize::from(data[start + 26]);
            body + data[table..body]
                .iter()
                .copied()
                .map(usize::from)
                .sum::<usize>()
        }

        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/audio", listener.local_addr().unwrap());
            let (finish, wait) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = request(&listener).await;
                socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: audio/ogg\r\nConnection: close\r\n\r\n").await.unwrap();
                let first_audio_end = (0..3).fold(0, |offset, _| after_page(OGG_OPUS, offset));
                assert!(first_audio_end < OGG_OPUS.len());
                chunk(&mut socket, &OGG_OPUS[..2]).await;
                chunk(&mut socket, &OGG_OPUS[2..first_audio_end]).await;
                wait.await.unwrap();
                chunk(&mut socket, &OGG_OPUS[first_audio_end..]).await;
                socket.write_all(b"0\r\n\r\n").await.unwrap();
            });
            let manager = private_test_manager();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            assert_eq!(player.play(&Input::Http(url)).await.unwrap().container, Container::OggOpus);
            assert_eq!(player.next_frame().await.unwrap().unwrap().sample_frames, 960);
            finish.send(()).unwrap();
            assert_eq!(collect(&mut player).await.len(), (OPUS_FIXTURE_FRAMES - 960) * 2);
            server.await.unwrap();
        }).await.unwrap();
    }

    #[cfg(any(feature = "webm", feature = "aac"))]
    #[tokio::test]
    async fn webm_and_mp4_frames_arrive_before_http_response_finishes() {
        for fixture in CONTAINER_FIXTURES {
            tokio::time::timeout(TIMEOUT, async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let url = format!("http://{}/audio", listener.local_addr().unwrap());
                let (finish, wait) = oneshot::channel();
                let server = tokio::spawn(async move {
                    let (mut socket, _) = request(&listener).await;
                    socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
                    let body = fixture.bytes;
                    let split = body.len() / 2;
                    chunk(&mut socket, &body[..2]).await;
                    chunk(&mut socket, &body[2..split]).await;
                    wait.await.unwrap();
                    chunk(&mut socket, &body[split..]).await;
                    socket.write_all(b"0\r\n\r\n").await.unwrap();
                });
                let manager = private_test_manager();
                let mut player = manager.create_player(fixture.config()).unwrap();
                assert_eq!(player.play(&Input::Http(url)).await.unwrap().container, fixture.container);
                let first = player.next_frame().await.unwrap().unwrap();
                let FrameData::Pcm(mut samples) = first.data else { panic!("expected PCM") };
                finish.send(()).unwrap();
                samples.extend(collect(&mut player).await);
                fixture.check_pcm(&samples);
                server.await.unwrap();
            }).await.unwrap_or_else(|_| panic!("{} stalled before HTTP EOF", fixture.file));
        }
    }

    #[tokio::test]
    async fn stops_a_stalled_http_read_and_releases_the_only_worker() {
        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/audio", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = request(&listener).await;
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2444\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                socket
                    .write_all(&wav(48_000, 1, 1_200, [8_192, 0])[..44])
                    .await
                    .unwrap();
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            });
            let manager = manager(
                FIXTURE,
                ManagerConfig {
                    allow_private_http: true,
                    max_open_streams: 1,
                    max_workers: 1,
                    ..ManagerConfig::default()
                },
            )
            .await;
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            player.play(&Input::Http(url)).await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(30), player.next_frame())
                    .await
                    .is_err()
            );
            player.stop();
            server.await.unwrap();
            loop {
                match manager.probe(&input()).await {
                    Ok(_) => break,
                    Err(Error::Capacity(_)) => tokio::task::yield_now().await,
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_stall_recovers_and_adapter_underruns_are_reported_separately() {
        tokio::time::timeout(TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/audio", listener.local_addr().unwrap());
            let (go, wait) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = request(&listener).await;
                let body = wav(48_000, 1, 2_400, [8_192, 0]);
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                socket.write_all(&body[..44]).await.unwrap();
                wait.await.unwrap();
                socket.write_all(&body[44..]).await.unwrap();
            });
            let manager = private_test_manager();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            player.play(&Input::Http(url)).await.unwrap();
            let mut events = player.subscribe();
            player.report_underrun(240);
            assert!(matches!(events.recv().await.unwrap(), PlaybackEvent::BufferUnderrun { missing_frames: 240 }));
            let (frame, ()) = tokio::join!(player.next_frame(), async {
                assert!(matches!(events.recv().await.unwrap(), PlaybackEvent::Stalled { position } if position.is_zero()));
                go.send(()).unwrap();
            });
            assert_eq!(frame.unwrap().unwrap().position, Duration::ZERO);
            assert!(matches!(events.recv().await.unwrap(), PlaybackEvent::StallRecovered { position } if position.is_zero()));
            server.await.unwrap();
        }).await.unwrap();
    }

    #[derive(Clone, Copy)]
    enum RangeReply {
        Exact,
        Ignored,
        WrongOffset,
        ChangedValidator,
        Redirect,
    }

    async fn range_server(
        reply: RangeReply,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        tokio::sync::mpsc::Receiver<String>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/audio", listener.local_addr().unwrap());
        let (report, requests) = tokio::sync::mpsc::channel(8);
        let mut bytes = wav(48_000, 1, 48_000, [4_096, 0]);
        for sample in bytes[44 + 24_000 * 2..].as_chunks_mut::<2>().0 {
            *sample = 16_384_i16.to_le_bytes();
        }
        let bytes = Arc::<[u8]>::from(bytes);
        let server = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let (mut socket, request) = request(&listener).await;
                report.send(request.clone()).await.unwrap();
                let bytes = bytes.clone();
                connections.spawn(async move {
                    let start = request.lines().find_map(|line| {
                        line.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse::<usize>().ok()
                    });
                    let total = bytes.len();
                    let whole = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nETag: \"one\"\r\nConnection: close\r\n\r\n");
                    let (header, start) = match (start, reply) {
                        (None, _) | (_, RangeReply::Ignored) => (whole, 0),
                        (Some(_), RangeReply::Redirect) => {
                            (String::from("HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), total)
                        }
                        (Some(start), mode) => {
                            let claimed = if matches!(mode, RangeReply::WrongOffset) { start + 1 } else { start };
                            let tag = if matches!(mode, RangeReply::ChangedValidator) { "two" } else { "one" };
                            (format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {claimed}-{}/{total}\r\nContent-Length: {}\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\n",
                                total - 1,
                                total - start,
                            ), start)
                        }
                    };
                    if socket.write_all(header.as_bytes()).await.is_ok() {
                        let _ = socket.write_all(&bytes[start..]).await;
                    }
                });
                while connections.try_join_next().is_some() {}
            }
        });
        (url, server, requests)
    }

    fn private_test_manager() -> AudioPlayerManager {
        AudioPlayerManager::new(ManagerConfig {
            allow_private_http: true,
            ..ManagerConfig::default()
        })
        .unwrap()
    }

    #[tokio::test]
    async fn http_wav_seek_uses_verified_byte_offsets_and_replaces_queued_audio() {
        tokio::time::timeout(TIMEOUT, async {
            let (url, server, mut requests) = range_server(RangeReply::Exact).await;
            let manager = private_test_manager();
            let mut player = manager.create_player(PlayerConfig::default()).unwrap();
            let input = Input::Http(url);
            let target = Duration::from_millis(750);
            player.play_from(&input, target).await.unwrap();
            assert_eq!(player.position(), target);
            let frame = player.next_frame().await.unwrap().unwrap();
            assert_eq!(frame.position, target);
            assert!(matches!(frame.data, FrameData::Pcm(samples) if samples.iter().all(|&sample| sample == 0.5)));

            assert!(!requests.recv().await.unwrap().contains("range:"));
            let seek = requests.recv().await.unwrap();
            assert!(seek.contains("range: bytes=72044-\r\n"));
            assert!(seek.contains("if-range: \"one\"\r\n"));

            player.seek(Duration::ZERO).await.unwrap();
            let frame = player.next_frame().await.unwrap().unwrap();
            assert_eq!(frame.position, Duration::ZERO);
            assert!(matches!(frame.data, FrameData::Pcm(samples) if samples.iter().all(|&sample| sample == 0.125)));
            assert!(!requests.recv().await.unwrap().contains("range:"));
            assert!(requests.recv().await.unwrap().contains("range: bytes=44-\r\n"));
            server.abort();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn unusable_http_range_does_not_replace_the_original_session() {
        for reply in [
            RangeReply::Ignored,
            RangeReply::WrongOffset,
            RangeReply::ChangedValidator,
            RangeReply::Redirect,
        ] {
            tokio::time::timeout(TIMEOUT, async {
                let (url, server, mut requests) = range_server(reply).await;
                let manager = private_test_manager();
                let mut player = manager.create_player(PlayerConfig::default()).unwrap();
                player.play(&Input::Http(url)).await.unwrap();
                assert!(matches!(
                    player.seek(Duration::from_millis(750)).await,
                    Err(Error::Io(error)) if error.to_string().contains("requested range")
                ));
                assert_eq!(
                    player.next_frame().await.unwrap().unwrap().position,
                    Duration::ZERO
                );
                for _ in 0..3 {
                    assert!(requests.recv().await.unwrap().starts_with("GET /audio "));
                }
                assert!(requests.try_recv().is_err());
                server.abort();
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn private_http_is_disabled_by_default() {
        let manager = AudioPlayerManager::new(ManagerConfig::default()).unwrap();
        assert!(
            matches!(manager.probe(&Input::Http("http://127.0.0.1:12345/".into())).await,
            Err(Error::Source(message)) if message.contains("non-public"))
        );
    }
}
