#![forbid(unsafe_code)]

#[cfg(feature = "device")]
mod device;

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    io::{self, BufWriter},
    num::NonZeroU64,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use ferrite_player::{
    AudioPlayerManager, FrameData, Input, ManagerConfig, Output, PlayerConfig, TrackMetadata,
};

type CliResult<T> = Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "Usage:
  ferrite-cli play [--start SECONDS] [--volume GAIN] [--allow-private-http] [--web-proxy URL] [--max-http-bytes BYTES] INPUT
  ferrite-cli probe [--allow-private-http] [--web-proxy URL] [--max-http-bytes BYTES] INPUT
  ferrite-cli benchmark [--start SECONDS] [--volume GAIN] [--allow-private-http] [--web-proxy URL] [--max-http-bytes BYTES] [--opus] INPUT
  ferrite-cli generate-tone OUTPUT.wav

INPUT is a local WAV, FLAC, or MP3 path or a direct HTTP(S) URL. Use -- before a path starting with '-'.
GAIN ranges from 0 through 2 (default 1). --start accepts fractional seconds on local files and supported HTTP WAV streams.
--max-http-bytes sets a positive cumulative HTTP media body limit for the track.
--opus requires the Cargo feature opus. Web URLs use proxy environment variables unless --web-proxy is supplied.
";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Play,
    Probe,
    Benchmark,
    GenerateTone,
}

struct Args {
    command: Command,
    input: OsString,
    volume: f32,
    start: Duration,
    allow_private_http: bool,
    web_proxy: Option<String>,
    max_http_bytes: Option<NonZeroU64>,
    opus: bool,
}

impl Args {
    fn parse() -> CliResult<Option<Self>> {
        let mut args = env::args_os().skip(1);
        let first = args.next().ok_or("missing command (see --help)")?;
        let command = match first.to_str() {
            Some("--help" | "-h" | "help") => return Ok(None),
            Some("play") => Command::Play,
            Some("probe") => Command::Probe,
            Some("benchmark") => Command::Benchmark,
            Some("generate-tone") => Command::GenerateTone,
            _ => return Err("unknown command (see --help)".into()),
        };
        let mut volume = 1.0;
        let mut start = Duration::ZERO;
        let mut allow_private_http = false;
        let mut web_proxy = None;
        let mut max_http_bytes = None;
        let mut opus = false;
        let input = loop {
            let value = args
                .next()
                .ok_or("missing input path or URL (see --help)")?;
            match value.to_str() {
                Some("--help" | "-h") => return Ok(None),
                Some("--") => break args.next().ok_or("missing path after --")?,
                Some("--start") if matches!(command, Command::Play | Command::Benchmark) => {
                    let value = args.next().ok_or("missing seconds after --start")?;
                    let seconds = value.to_str().ok_or("invalid start time")?.parse::<f64>()?;
                    start = Duration::try_from_secs_f64(seconds).map_err(
                        |_| "start time must be a finite, nonnegative number of seconds",
                    )?;
                }
                Some("--volume") if matches!(command, Command::Play | Command::Benchmark) => {
                    let number = args.next().ok_or("missing volume after --volume")?;
                    volume = number.to_str().ok_or("invalid volume")?.parse()?;
                }
                Some("--allow-private-http") if command != Command::GenerateTone => {
                    allow_private_http = true;
                }
                Some("--web-proxy") if command != Command::GenerateTone => {
                    let value = args.next().ok_or("missing URL after --web-proxy")?;
                    web_proxy = Some(value.into_string().map_err(|_| "invalid web proxy URL")?);
                }
                Some("--max-http-bytes") if command != Command::GenerateTone => {
                    let bytes = args
                        .next()
                        .ok_or("missing byte limit after --max-http-bytes")?;
                    let bytes = bytes.to_str().ok_or("invalid HTTP byte limit")?;
                    max_http_bytes = Some(
                        bytes
                            .parse()
                            .map_err(|_| "HTTP byte limit must be a positive integer")?,
                    );
                }
                Some("--opus") if command == Command::Benchmark => opus = true,
                Some(option) if option.starts_with('-') => {
                    return Err(format!("unknown option: {option}").into());
                }
                _ => break value,
            }
        };
        if args.next().is_some() {
            return Err("unexpected arguments (see --help)".into());
        }
        Ok(Some(Self {
            command,
            input,
            volume,
            start,
            allow_private_http,
            web_proxy,
            max_http_bytes,
            opus,
        }))
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ferrite-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> CliResult<()> {
    let Some(args) = Args::parse()? else {
        print!("{USAGE}");
        return Ok(());
    };
    if args.command == Command::GenerateTone {
        return generate_tone(Path::new(&args.input));
    }
    let input = parse_input(&args.input)?;
    let config = ManagerConfig {
        allow_local_files: true,
        allow_private_http: args.allow_private_http,
        max_http_bytes: args.max_http_bytes,
        ..ManagerConfig::default()
    };
    let manager = audio_manager(config, &input, args.web_proxy)?;
    let work = async {
        match args.command {
            Command::Play => play(&manager, &input, args.volume, args.start).await,
            Command::Probe => {
                show_metadata(&manager.probe(&input).await?);
                Ok(())
            }
            Command::Benchmark => {
                benchmark(&manager, &input, args.volume, args.opus, args.start).await
            }
            Command::GenerateTone => unreachable!("tone generation handled before player setup"),
        }
    };
    tokio::select! {
        result = work => result,
        signal = tokio::signal::ctrl_c() => {
            signal?;
            eprintln!("Cancelled.");
            Ok(())
        }
    }
}

fn audio_manager(
    config: ManagerConfig,
    input: &Input,
    proxy: Option<String>,
) -> CliResult<AudioPlayerManager> {
    #[cfg(feature = "http")]
    if matches!(input, Input::Http(_)) {
        use ferrite_player::WebProxy;
        let proxy = proxy.map_or(WebProxy::FromEnvironment, WebProxy::Url);
        return Ok(AudioPlayerManager::new_with_web_proxy(config, proxy)?);
    }
    #[cfg(not(feature = "http"))]
    let _ = input;
    if proxy.is_some() {
        return Err("--web-proxy requires an HTTP(S) input and the http feature".into());
    }
    if config.max_http_bytes.is_some() {
        return Err("--max-http-bytes requires an HTTP(S) input and the http feature".into());
    }
    Ok(AudioPlayerManager::new(config)?)
}

fn parse_input(input: &OsStr) -> CliResult<Input> {
    if let Some((scheme, _)) = input.to_str().and_then(|input| input.split_once("://")) {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return Err("only HTTP and HTTPS URL schemes are supported".into());
        }
        if !cfg!(feature = "http") {
            return Err("HTTP support requires the Cargo feature http".into());
        }
        return Ok(Input::Http(input.to_string_lossy().into_owned()));
    }
    Ok(Input::File(input.into()))
}

#[cfg(feature = "device")]
async fn play(
    manager: &AudioPlayerManager,
    input: &Input,
    volume: f32,
    start: Duration,
) -> CliResult<()> {
    device::play(manager, input, volume, start).await
}

#[cfg(not(feature = "device"))]
async fn play(_: &AudioPlayerManager, _: &Input, _: f32, _: Duration) -> CliResult<()> {
    Err("local playback requires the Cargo feature device".into())
}

fn show_metadata(metadata: &TrackMetadata) {
    let duration = metadata.duration.map_or("unknown duration".into(), |time| {
        format!("{:.3} s", time.as_secs_f64())
    });
    let encoding = metadata
        .source_bits_per_sample()
        .map_or_else(|| "lossy".to_owned(), |bits| format!("{bits}-bit"));
    println!(
        "{:?} | {} Hz | {} channel(s) | {encoding} | {duration}",
        metadata.container, metadata.sample_rate, metadata.channels
    );
    for (label, value) in [
        ("Title", &metadata.tags.title),
        ("Artist", &metadata.tags.artist),
        ("Album", &metadata.tags.album),
        ("Station", &metadata.tags.station),
    ] {
        if let Some(value) = value {
            println!("{label}: {value}");
        }
    }
}

fn show_start(position: Duration) {
    if !position.is_zero() {
        println!("Starting at {:.3} s", position.as_secs_f64());
    }
}

fn benchmark_output(opus: bool) -> CliResult<Output> {
    if opus {
        #[cfg(feature = "opus")]
        return Ok(Output::Opus { bitrate: 128_000 });
        #[cfg(not(feature = "opus"))]
        return Err("--opus requires the Cargo feature opus".into());
    }
    Ok(Output::Pcm)
}

async fn benchmark(
    manager: &AudioPlayerManager,
    input: &Input,
    gain: f32,
    opus: bool,
    start: Duration,
) -> CliResult<()> {
    let mut player = manager.create_player(PlayerConfig {
        output: benchmark_output(opus)?,
        ..PlayerConfig::default()
    })?;
    player.set_volume(gain)?;
    let started = Instant::now();
    show_metadata(&player.play_from(input, start).await?);
    let initial_position = player.position();
    show_start(initial_position);
    let header = started.elapsed();
    let mut frames = 0_u64;
    let mut bytes = 0_u64;
    let mut first = None;
    while let Some(frame) = player.next_frame().await? {
        first.get_or_insert_with(|| started.elapsed());
        frames += 1;
        bytes += match frame.data {
            FrameData::Pcm(samples) => (samples.len() * size_of::<f32>()) as u64,
            #[cfg(feature = "opus")]
            FrameData::Opus(packet) => packet.len() as u64,
            _ => return Err("unexpected output frame type".into()),
        };
    }
    println!(
        "{frames} output frames, {bytes} bytes, {:.3} s of audio",
        (player.position() - initial_position).as_secs_f64()
    );
    println!(
        "Opened in {:.3} s, finished in {:.3} s",
        header.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
    if let Some(first) = first {
        println!("First frame in {:.3} s", first.as_secs_f64());
    }
    Ok(())
}

fn generate_tone(path: &Path) -> CliResult<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = (|| {
        let mut wav = hound::WavWriter::new(
            BufWriter::new(file),
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for index in 0..88_200 {
            let envelope = index.min(88_199 - index).min(441) as f32 / 441.0;
            let phase = std::f32::consts::TAU * 440.0 * index as f32 / 44_100.0;
            wav.write_sample((phase.sin() * envelope * 6_000.0) as i16)?;
        }
        wav.finalize()
    })();
    result.map_err(io::Error::other)?;
    println!("Wrote a two-second 440 Hz tone to {}", path.display());
    Ok(())
}
