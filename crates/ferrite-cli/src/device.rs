use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use cpal::{
    Device, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, StreamInstant,
    SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use ferrite_player::{
    AudioFormat, AudioPlayerManager, EventReceiveError, FrameData, Input, PlaybackEvent,
    PlaybackEvents, PlayerConfig,
};
use rtrb::{Consumer, Producer, RingBuffer};
use tokio::sync::{mpsc, oneshot};

use crate::{CliResult, show_metadata, show_start};

pub(crate) async fn play(
    manager: &AudioPlayerManager,
    input: &Input,
    volume: f32,
    start: Duration,
) -> CliResult<()> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no default audio output device")?;
    let supported = output_config(&device)?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    let frame_duration_ms = (20..=100)
        .find(|ms| (u32::from(*ms) * rate).is_multiple_of(1_000))
        .ok_or("device sample rate cannot be framed")?;
    let mut player = manager.create_player(PlayerConfig {
        format: AudioFormat {
            sample_rate: rate,
            channels: config.channels,
        },
        frame_duration_ms,
        buffer_frames: 4,
        ..PlayerConfig::default()
    })?;
    player.set_volume(volume)?;
    show_metadata(&player.play_from(input, start).await?);
    show_start(player.position());

    let capacity = (rate as usize / 5) * channels;
    let (mut write, read) = RingBuffer::new(capacity);
    let (signals, mut drained, mut errors, stream) =
        start_output(&device, config, sample_format, read)?;
    let events = player.subscribe();
    let feed = async {
        let mut running = false;
        while let Some(frame) = player.next_frame().await? {
            let FrameData::Pcm(samples) = frame.data else {
                return Err("PCM output required for local playback".into());
            };
            tokio::time::timeout(Duration::from_secs(5), push(&mut write, &samples, channels))
                .await
                .map_err(|_| "audio device stopped accepting samples")??;
            if !running && capacity - write.slots() >= (rate as usize / 25) * channels {
                stream.play()?;
                running = true;
            }
        }
        signals.finished.store(true, Ordering::Release);
        if !running {
            if write.slots() == capacity {
                return Ok(());
            }
            stream.play()?;
        }
        tokio::time::timeout(Duration::from_secs(5), &mut drained)
            .await
            .map_err(|_| "audio device did not finish draining")??;
        Ok(())
    };
    let result = tokio::select! {
        result = feed => result,
        error = errors.recv() => Err(error.map_or_else(|| "audio device callback closed".into(), Into::into)),
        () = log_stalls(events) => Err("playback event stream closed".into()),
    };
    drop(stream);
    let missing = signals.missing_frames.load(Ordering::Relaxed);
    if missing != 0 {
        eprintln!("Audio output inserted silence for {missing} sample frames");
    }
    result
}

async fn log_stalls(mut events: PlaybackEvents) {
    loop {
        match events.recv().await {
            Ok(PlaybackEvent::Stalled { position }) => {
                eprintln!("Playback stalled at {:.3} s", position.as_secs_f64());
            }
            Ok(PlaybackEvent::StallRecovered { position }) => {
                eprintln!("Playback recovered at {:.3} s", position.as_secs_f64());
            }
            Err(EventReceiveError::Closed) => break,
            _ => {}
        }
    }
}

fn output_config(device: &Device) -> CliResult<SupportedStreamConfig> {
    let default = device.default_output_config()?;
    if (1..=2).contains(&default.channels())
        && (8_000..=192_000).contains(&default.sample_rate())
        && supported_format(default.sample_format())
    {
        return Ok(default);
    }
    let config = device
        .supported_output_configs()?
        .filter(|config| {
            (1..=2).contains(&config.channels())
                && supported_format(config.sample_format())
                && config.min_sample_rate() <= 192_000
                && config.max_sample_rate() >= 8_000
        })
        .max_by_key(|config| {
            (
                config.channels(),
                config.sample_format() == SampleFormat::F32,
            )
        })
        .ok_or("audio device exposes no supported mono or stereo output")?;
    let rate = default.sample_rate().clamp(
        config.min_sample_rate().max(8_000),
        config.max_sample_rate().min(192_000),
    );
    Ok(config.with_sample_rate(rate))
}

fn supported_format(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32
            | SampleFormat::F64
            | SampleFormat::I16
            | SampleFormat::I24
            | SampleFormat::I32
            | SampleFormat::U16
    )
}

#[derive(Default)]
struct OutputSignals {
    finished: AtomicBool,
    missing_frames: AtomicU64,
}

type DeviceOutput = (
    Arc<OutputSignals>,
    oneshot::Receiver<()>,
    mpsc::Receiver<cpal::Error>,
    Stream,
);

fn start_output(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    read: Consumer<f32>,
) -> CliResult<DeviceOutput> {
    let signals = Arc::new(OutputSignals::default());
    let (notify, drained) = oneshot::channel();
    let (report, errors) = mpsc::channel(1);
    let callback_signals = signals.clone();
    let stream = match format {
        SampleFormat::F32 => {
            make_stream::<f32>(device, config, read, callback_signals, notify, report)?
        }
        SampleFormat::F64 => {
            make_stream::<f64>(device, config, read, callback_signals, notify, report)?
        }
        SampleFormat::I16 => {
            make_stream::<i16>(device, config, read, callback_signals, notify, report)?
        }
        SampleFormat::I24 => {
            make_stream::<cpal::I24>(device, config, read, callback_signals, notify, report)?
        }
        SampleFormat::I32 => {
            make_stream::<i32>(device, config, read, callback_signals, notify, report)?
        }
        SampleFormat::U16 => {
            make_stream::<u16>(device, config, read, callback_signals, notify, report)?
        }
        _ => return Err("unsupported audio device sample format".into()),
    };
    Ok((signals, drained, errors, stream))
}

fn make_stream<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    mut read: Consumer<f32>,
    signals: Arc<OutputSignals>,
    notify: oneshot::Sender<()>,
    report: mpsc::Sender<cpal::Error>,
) -> Result<Stream, cpal::Error> {
    let channels = usize::from(config.channels);
    let sample_rate = config.sample_rate;
    let mut last_audio_end: Option<StreamInstant> = None;
    let mut notify = Some(notify);
    device.build_output_stream(
        config,
        move |output: &mut [T], info| {
            let done_feeding = signals.finished.load(Ordering::Acquire);
            let timestamp = info.timestamp();
            let available = read.slots().min(output.len()) / channels * channels;
            let (audio, silence) = output.split_at_mut(available);
            if available == 0 && !done_feeding {
                // A partial callback can be the normal end of a track.
                signals
                    .missing_frames
                    .fetch_add((silence.len() / channels) as u64, Ordering::Relaxed);
            }
            for sample in audio {
                // The producer publishes full interleaved frames.
                // Use the integer converter on a half-open interval to avoid a +1.0 overflow.
                let value = read.pop().unwrap_or_default();
                *sample = T::from_sample(value.min(1.0 - f32::EPSILON));
            }
            silence.fill(T::from_sample(0.0));
            if available != 0 {
                let length =
                    Duration::from_secs_f64((available / channels) as f64 / f64::from(sample_rate));
                last_audio_end = timestamp
                    .playback
                    .checked_add(length)
                    .or(Some(timestamp.playback));
            }
            if done_feeding
                && available == 0
                && last_audio_end.is_none_or(|end| timestamp.callback >= end)
                && let Some(notify) = notify.take()
            {
                let _ = notify.send(());
            }
        },
        move |error| {
            if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                let _ = report.try_send(error);
            }
        },
        None,
    )
}

async fn push(write: &mut Producer<f32>, mut samples: &[f32], channels: usize) -> CliResult<()> {
    while !samples.is_empty() {
        let available = write.slots() / channels * channels;
        if available == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
            continue;
        }
        let (current, remaining) = samples.split_at(available.min(samples.len()));
        write.push_entire_slice(current)?;
        samples = remaining;
    }
    Ok(())
}
