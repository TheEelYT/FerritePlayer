use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore, broadcast, mpsc};
use tokio_util::sync::{CancellationToken, DropGuard};

#[cfg(feature = "http")]
use crate::http::TransferBudget;

use crate::{
    AudioFormat, AudioFrame, AudioSource, Error, FrameData, Input, Output, PlaybackEvent,
    PlaybackState, Result, SourceRequest, TrackMetadata,
    dsp::Pipeline,
    duration,
    media::{Decoder, open_local, validate_format},
};

/// Limits and source policies shared by a manager's players.
#[derive(Clone, Debug)]
pub struct ManagerConfig {
    pub max_players: usize,
    pub max_open_streams: usize,
    pub max_workers: usize,
    /// Allow explicit file inputs. Enable only for callers trusted to select paths.
    pub allow_local_files: bool,
    /// Also allow private, loopback, and other non-public HTTP destinations.
    pub allow_private_http: bool,
    /// A per-playback budget for HTTP media body bytes, shared across seeks.
    /// Probes and new playback requests each get a fresh budget.
    pub max_http_bytes: Option<NonZeroU64>,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        Self {
            max_players: 32,
            max_open_streams: 64,
            max_workers: cores.clamp(2, 8),
            allow_local_files: false,
            allow_private_http: false,
            max_http_bytes: None,
        }
    }
}

/// Output framing and buffer configuration for one player.
#[derive(Clone, Copy, Debug)]
pub struct PlayerConfig {
    pub format: AudioFormat,
    pub output: Output,
    pub frame_duration_ms: u16,
    pub buffer_frames: usize,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            format: AudioFormat {
                sample_rate: 48_000,
                channels: 2,
            },
            output: Output::Pcm,
            frame_duration_ms: 20,
            buffer_frames: 20,
        }
    }
}

impl PlayerConfig {
    fn frame_samples(self) -> Result<usize> {
        validate_format(self.format)?;
        if !(1..=100).contains(&self.frame_duration_ms)
            || !(1..=256).contains(&self.buffer_frames)
            || usize::from(self.frame_duration_ms) * self.buffer_frames > 2_000
        {
            return Err(Error::InvalidConfig(
                "frame duration must be 1–100 ms, with 1–256 frames totaling at most 2 seconds",
            ));
        }
        let samples_ms = self.format.sample_rate * u32::from(self.frame_duration_ms);
        if !samples_ms.is_multiple_of(1_000) {
            return Err(Error::InvalidConfig(
                "frame duration must represent a whole number of samples",
            ));
        }
        #[cfg(feature = "opus")]
        if let Output::Opus { bitrate } = self.output
            && (self.format.sample_rate != 48_000
                || self.frame_duration_ms != 20
                || !(6_000..=510_000).contains(&bitrate))
        {
            return Err(Error::InvalidConfig(
                "Opus requires 48 kHz, 20 ms frames, and 6–510 kbps",
            ));
        }
        Ok((samples_ms / 1_000) as usize)
    }
}

struct Shared {
    config: ManagerConfig,
    players: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    workers: Arc<Semaphore>,
    sources: RwLock<Vec<Arc<dyn AudioSource>>>,
    #[cfg(feature = "http")]
    http: crate::http::HttpSource,
}

/// Creates players and owns shared source, connection, and worker resources.
#[derive(Clone)]
pub struct AudioPlayerManager(Arc<Shared>);

struct Opened {
    decoder: Decoder,
    restart: Option<RestartSource>,
    slot: OwnedSemaphorePermit,
}

/// Original 48 kHz stereo Opus packets from a validated local source.
///
/// Each packet represents exactly 20 ms. The snapshot holds one player slot
/// until it is dropped. Use the output adapter to pace playback and track
/// consumption.
#[cfg(feature = "opus")]
pub struct StereoOpusTrack {
    metadata: TrackMetadata,
    packets: std::vec::IntoIter<Vec<u8>>,
    _slot: OwnedSemaphorePermit,
}

#[cfg(feature = "opus")]
impl StereoOpusTrack {
    pub fn metadata(&self) -> &TrackMetadata {
        &self.metadata
    }
}

#[cfg(feature = "opus")]
impl Iterator for StereoOpusTrack {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Self::Item> {
        self.packets.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.packets.size_hint()
    }
}

#[cfg(feature = "opus")]
impl ExactSizeIterator for StereoOpusTrack {}

impl AudioPlayerManager {
    pub fn new(config: ManagerConfig) -> Result<Self> {
        Self::from_config(
            config,
            #[cfg(feature = "http")]
            crate::WebProxy::Direct,
        )
    }

    /// Create a manager with one routing policy for its web requests.
    #[cfg(feature = "http")]
    pub fn new_with_web_proxy(config: ManagerConfig, proxy: crate::WebProxy) -> Result<Self> {
        Self::from_config(config, proxy)
    }

    fn from_config(
        config: ManagerConfig,
        #[cfg(feature = "http")] proxy: crate::WebProxy,
    ) -> Result<Self> {
        if [
            config.max_players,
            config.max_open_streams,
            config.max_workers,
        ]
        .iter()
        .any(|&limit| !(1..=Semaphore::MAX_PERMITS).contains(&limit))
        {
            return Err(Error::InvalidConfig(
                "manager limits must be positive semaphore capacities",
            ));
        }
        Ok(Self(Arc::new(Shared {
            players: Arc::new(Semaphore::new(config.max_players)),
            streams: Arc::new(Semaphore::new(config.max_open_streams)),
            workers: Arc::new(Semaphore::new(config.max_workers)),
            sources: RwLock::new(Vec::new()),
            #[cfg(feature = "http")]
            http: crate::http::HttpSource::new(config.allow_private_http, proxy)?,
            config,
        })))
    }

    /// Register a trusted extension. Sources are tried in registration order for custom inputs.
    pub async fn register_source(&self, source: impl AudioSource + 'static) {
        self.0.sources.write().await.push(Arc::new(source));
    }

    pub fn create_player(&self, config: PlayerConfig) -> Result<Player> {
        let frame_samples = config.frame_samples()?;
        let slot = self.player_slot()?;
        Ok(Player {
            manager: self.clone(),
            config,
            frame_samples,
            events: broadcast::channel(32).0,
            session: None,
            position: 0,
            volume: 1.0,
            paused: false,
            _slot: slot,
        })
    }

    fn player_slot(&self) -> Result<OwnedSemaphorePermit> {
        self.0
            .players
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Capacity("player"))
    }

    /// Prepare a bounded, immutable snapshot for compatible Opus passthrough.
    ///
    /// Returns `None` for other inputs and streams that require PCM processing.
    /// Eligible files are stereo Ogg Opus, with 20 ms stereo packets, unity
    /// source gain, zero pre-skip, and no final trim. The snapshot is capped at
    /// 60 seconds and 1 MiB of audio packets. Local file policy and the
    /// manager's player, open-stream, and worker limits apply.
    #[cfg(feature = "opus")]
    pub async fn prepare_stereo_opus(&self, input: &Input) -> Result<Option<StereoOpusTrack>> {
        if !matches!(input, Input::File(_)) {
            return Ok(None);
        }
        let slot = self.player_slot()?;
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let opened = self
            .open(
                input,
                &cancel,
                #[cfg(feature = "http")]
                None,
            )
            .await?;
        self.0
            .run(&cancel, move || {
                let Opened {
                    mut decoder,
                    slot: _stream_slot,
                    ..
                } = opened;
                let Some(packets) = decoder.collect_stereo_opus_packets()? else {
                    return Ok(None);
                };
                let mut metadata = decoder.metadata;
                metadata.duration = Some(Duration::from_millis(packets.len() as u64 * 20));
                Ok(Some(StereoOpusTrack {
                    metadata,
                    packets: packets.into_iter(),
                    _slot: slot,
                }))
            })
            .await
    }

    /// Read technical metadata and close the stream. Playing the input opens a fresh stream.
    pub async fn probe(&self, input: &Input) -> Result<TrackMetadata> {
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let opened = self
            .open(
                input,
                &cancel,
                #[cfg(feature = "http")]
                None,
            )
            .await?;
        Ok(opened.decoder.metadata)
    }

    async fn open(
        &self,
        input: &Input,
        cancel: &CancellationToken,
        #[cfg(feature = "http")] inherited_budget: Option<&TransferBudget>,
    ) -> Result<Opened> {
        #[cfg(feature = "http")]
        let budget = inherited_budget
            .cloned()
            .unwrap_or_else(|| TransferBudget::new(self.0.config.max_http_bytes));
        let slot = self
            .0
            .streams
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Capacity("open stream"))?;
        let stream = match input {
            Input::File(_) if !self.0.config.allow_local_files => {
                return Err(Error::LocalFileDenied);
            }
            Input::File(_) => None,
            _ => Some(
                tokio::time::timeout(
                    Duration::from_secs(15),
                    self.open_source(
                        input,
                        cancel,
                        #[cfg(feature = "http")]
                        budget,
                    ),
                )
                .await
                .map_err(|_| Error::Source("stream open timed out".into()))??,
            ),
        };
        let path = match input {
            Input::File(path) => Some(path.clone()),
            _ => None,
        };
        #[cfg(feature = "http")]
        let requested = input.clone();
        let job_cancel = cancel.clone();
        self.0
            .run(cancel, move || {
                let (stream, restart) = match (stream, path) {
                    (Some(stream), _) => {
                        #[cfg(feature = "http")]
                        let restart = stream
                            .http_identity()
                            .cloned()
                            .filter(|_| matches!(requested, Input::Http(_)))
                            .map(|identity| RestartSource {
                                input: requested,
                                http: Some(identity),
                            });
                        #[cfg(not(feature = "http"))]
                        let restart = None;
                        (stream, restart)
                    }
                    (None, Some(path)) => {
                        let path = std::path::absolute(path)?;
                        (
                            open_local(&path)?,
                            Some(RestartSource {
                                input: Input::File(path),
                                #[cfg(feature = "http")]
                                http: None,
                            }),
                        )
                    }
                    (None, None) => return Err(Error::UnsupportedSource),
                };
                let decoder = Decoder::open(stream, job_cancel)?;
                Ok(Opened {
                    decoder,
                    restart,
                    slot,
                })
            })
            .await
    }

    async fn open_source(
        &self,
        input: &Input,
        cancel: &CancellationToken,
        #[cfg(feature = "http")] budget: TransferBudget,
    ) -> Result<crate::MediaStream> {
        #[cfg(feature = "http")]
        if let Input::Http(url) = input {
            return self.0.http.open(url, cancel.clone(), budget).await;
        }
        if let Input::Custom(_) = input {
            let sources = self.0.sources.read().await.clone();
            for source in sources {
                let request = SourceRequest {
                    input,
                    cancel: cancel.clone(),
                    #[cfg(feature = "http")]
                    http: &self.0.http,
                    #[cfg(feature = "http")]
                    http_budget: &budget,
                };
                if let Some(stream) = source.open(request).await? {
                    return Ok(stream);
                }
            }
        }
        Err(Error::UnsupportedSource)
    }
}

impl Shared {
    async fn run<T: Send + 'static>(
        &self,
        cancel: &CancellationToken,
        job: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let slot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            slot = self.workers.clone().acquire_owned() => slot.map_err(|_| Error::Cancelled)?,
        };
        let job_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if job_cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            job()
        })
        .await
        .map_err(|error| Error::Worker(error.to_string()))?
    }
}

/// A subscription to one player's bounded lifecycle event queue.
pub struct PlaybackEvents(broadcast::Receiver<PlaybackEvent>);

/// The event queue was closed, or the subscriber missed events.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EventReceiveError {
    #[error("player event queue closed")]
    Closed,
    #[error("subscriber missed {0} playback events")]
    Lagged(u64),
}

impl PlaybackEvents {
    pub async fn recv(&mut self) -> std::result::Result<PlaybackEvent, EventReceiveError> {
        self.0.recv().await.map_err(|error| match error {
            broadcast::error::RecvError::Closed => EventReceiveError::Closed,
            broadcast::error::RecvError::Lagged(count) => EventReceiveError::Lagged(count),
        })
    }
}

const STALL_AFTER: Duration = Duration::from_millis(500);

type FrameResult = Result<Option<(FrameData, usize)>>;

#[derive(PartialEq, Eq)]
struct RestartSource {
    input: Input,
    #[cfg(feature = "http")]
    http: Option<crate::http::HttpIdentity>,
}

impl RestartSource {
    fn is_remote(&self) -> bool {
        matches!(self.input, Input::Http(_))
    }
}

struct RestartTrack {
    #[cfg(feature = "http")]
    http_budget: TransferBudget,
    source: RestartSource,
    metadata: TrackMetadata,
}

struct Prepared {
    render: Render,
    restart: Option<RestartTrack>,
    metadata: TrackMetadata,
    position: u64,
}

struct Session {
    restart: Option<RestartTrack>,
    frames: mpsc::Receiver<FrameResult>,
    stalled: bool,
    volume: Arc<AtomicU32>,
    _cancel: DropGuard,
    #[cfg(feature = "opus")]
    lookahead: Option<u32>,
}

/// A single consumer's independent playback handle. Dropping it cancels its stream.
pub struct Player {
    manager: AudioPlayerManager,
    config: PlayerConfig,
    frame_samples: usize,
    events: broadcast::Sender<PlaybackEvent>,
    session: Option<Session>,
    position: u64,
    volume: f32,
    paused: bool,
    _slot: OwnedSemaphorePermit,
}

impl Player {
    /// Open and start an input. On failure, the previous track can continue.
    pub async fn play(&mut self, input: &Input) -> Result<TrackMetadata> {
        self.play_from(input, Duration::ZERO).await
    }

    /// Open an input at the requested position. Nonzero starts require seekable audio.
    /// On failure or cancellation the current session is preserved.
    pub async fn play_from(&mut self, input: &Input, position: Duration) -> Result<TrackMetadata> {
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let prepared = match self.prepare(input, position, None, &cancel).await {
            Ok(prepared) => prepared,
            Err(error) => {
                self.emit(PlaybackEvent::Failed {
                    message: error.to_string(),
                });
                return Err(error);
            }
        };
        let replaced = self.session.is_some();
        let metadata = self.install(prepared, cancel, guard);
        self.paused = false;
        if replaced {
            self.emit(PlaybackEvent::Replaced);
        }
        self.emit(PlaybackEvent::Loaded(metadata.clone()));
        self.emit(PlaybackEvent::Started);
        Ok(metadata)
    }

    /// Seek the active input and return the position of the next output sample.
    ///
    /// A successful seek discards pending engine frames and retains pause and volume
    /// state. The output consumer should discard its queued frames and reset any
    /// decoder consuming raw Opus. A failure or dropped future preserves the session.
    /// Seeking reopens the input and requires a spare open-stream slot while
    /// preparing the new position.
    pub async fn seek(&mut self, position: Duration) -> Result<Duration> {
        let session = self.session.as_ref().ok_or(Error::NoActiveTrack)?;
        let track = session.restart.as_ref().ok_or(Error::SeekUnsupported)?;
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let prepared = self
            .prepare(&track.source.input, position, Some(track), &cancel)
            .await?;
        self.install(prepared, cancel, guard);
        let position = self.position();
        self.emit(PlaybackEvent::Seeked { position });
        Ok(position)
    }

    async fn prepare(
        &self,
        input: &Input,
        time: Duration,
        previous: Option<&RestartTrack>,
        cancel: &CancellationToken,
    ) -> Result<Prepared> {
        let can_reopen = matches!(input, Input::File(_))
            || (cfg!(feature = "http") && matches!(input, Input::Http(_)));
        if !time.is_zero() && !can_reopen {
            return Err(Error::SeekUnsupported);
        }
        let mut opened = self
            .manager
            .open(
                input,
                cancel,
                #[cfg(feature = "http")]
                previous.map(|track| &track.http_budget),
            )
            .await?;
        let metadata = opened.decoder.metadata.clone();
        let source = opened
            .restart
            .take()
            .filter(|source| !source.is_remote() || opened.decoder.can_jump_to_sample());
        if previous.is_some_and(|previous| {
            source.as_ref() != Some(&previous.source) || previous.metadata != metadata
        }) {
            return Err(Error::Source("audio changed since playback started".into()));
        }
        if !time.is_zero() && source.is_none() {
            return Err(Error::SeekUnsupported);
        }
        let range_seek = source.as_ref().is_some_and(RestartSource::is_remote)
            && (!time.is_zero() || previous.is_some());
        let restart = source.map(|source| RestartTrack {
            #[cfg(feature = "http")]
            http_budget: opened.decoder.http_budget.clone(),
            source,
            metadata: metadata.clone(),
        });
        let config = self.config;
        let position = opened
            .decoder
            .output_position(time, config.format.sample_rate)?;
        let (mut render, mut remaining) = self
            .manager
            .0
            .run(cancel, move || {
                Render::new(opened, config, position, range_seek)
            })
            .await?;
        // Release the worker between chunks so a distant seek cannot monopolize it.
        while remaining != 0 {
            let chunk = remaining.min(u64::from(config.format.sample_rate / 10));
            render = self
                .manager
                .0
                .run(cancel, move || {
                    render.pipeline.discard(chunk as usize)?;
                    Ok(render)
                })
                .await?;
            remaining -= chunk;
        }
        Ok(Prepared {
            render,
            restart,
            metadata,
            position,
        })
    }

    fn install(
        &mut self,
        prepared: Prepared,
        cancel: CancellationToken,
        guard: DropGuard,
    ) -> TrackMetadata {
        let Prepared {
            render,
            restart,
            metadata,
            position,
        } = prepared;
        let (send, frames) = mpsc::channel(self.config.buffer_frames);
        let volume = Arc::new(AtomicU32::new(self.volume.to_bits()));
        let manager = self.manager.clone();
        #[cfg(feature = "opus")]
        let lookahead = render.opus.as_ref().map(|encoder| encoder.lookahead as u32);
        tokio::spawn(produce(
            manager,
            cancel,
            send,
            volume.clone(),
            render,
            self.frame_samples,
        ));
        self.session = Some(Session {
            restart,
            frames,
            stalled: false,
            volume,
            _cancel: guard,
            #[cfg(feature = "opus")]
            lookahead,
        });
        self.position = position;
        metadata
    }

    pub fn state(&self) -> PlaybackState {
        match (self.session.is_some(), self.paused) {
            (false, _) => PlaybackState::Idle,
            (true, true) => PlaybackState::Paused,
            (true, false) => PlaybackState::Playing,
        }
    }

    /// The media position of the next frame, excluding adapter-side latency.
    pub fn position(&self) -> Duration {
        duration(self.position, self.config.format.sample_rate)
    }

    pub fn subscribe(&self) -> PlaybackEvents {
        PlaybackEvents(self.events.subscribe())
    }

    /// Suspend delivery. The producer may fill the configured queue while paused.
    pub fn pause(&mut self) {
        if self.state() == PlaybackState::Playing {
            self.paused = true;
            self.emit(PlaybackEvent::Paused);
        }
    }

    pub fn resume(&mut self) {
        if self.state() == PlaybackState::Paused {
            self.paused = false;
            self.emit(PlaybackEvent::Resumed);
        }
    }

    /// Cancel the active stream and discard queued audio.
    pub fn stop(&mut self) {
        if self.session.take().is_some() {
            self.paused = false;
            self.emit(PlaybackEvent::Stopped);
        }
    }

    /// Set a linear gain from 0 to 2. Buffered frames retain their prior gain.
    pub fn set_volume(&mut self, volume: f32) -> Result<()> {
        if !(0.0..=2.0).contains(&volume) {
            return Err(Error::InvalidConfig(
                "volume must be finite and between 0 and 2",
            ));
        }
        self.volume = volume;
        if let Some(session) = &self.session {
            session.volume.store(volume.to_bits(), Ordering::Relaxed);
        }
        Ok(())
    }

    /// The encoder delay, in samples per channel, for the current Opus stream.
    #[cfg(feature = "opus")]
    pub fn opus_lookahead(&self) -> Option<u32> {
        self.session.as_ref().and_then(|session| session.lookahead)
    }

    /// Report how many sample frames an output adapter was unable to supply.
    /// Active output adapters can use this to report silence inserted for a deadline.
    pub fn report_underrun(&self, missing_frames: u64) {
        if self.state() == PlaybackState::Playing && missing_frames != 0 {
            self.emit(PlaybackEvent::BufferUnderrun { missing_frames });
        }
    }

    /// Receive the next frame. While paused this returns [Error::Paused].
    /// Dropping this receive future leaves the stream and pending frame intact.
    pub async fn next_frame(&mut self) -> Result<Option<AudioFrame>> {
        if self.paused {
            return Err(Error::Paused);
        }
        let position = self.position();
        let Some(session) = &mut self.session else {
            return Ok(None);
        };
        let received = if session.stalled {
            session.frames.recv().await
        } else {
            match tokio::time::timeout(STALL_AFTER, session.frames.recv()).await {
                Ok(frame) => frame,
                Err(_) => {
                    session.stalled = true;
                    let _ = self.events.send(PlaybackEvent::Stalled { position });
                    session.frames.recv().await
                }
            }
        };
        let result = received.unwrap_or_else(|| {
            Err(Error::Worker(
                "playback task exited before reporting completion".into(),
            ))
        });
        match result {
            Ok(Some((data, sample_frames))) => {
                if std::mem::take(&mut session.stalled) {
                    self.emit(PlaybackEvent::StallRecovered { position });
                }
                self.position += sample_frames as u64;
                Ok(Some(AudioFrame {
                    data,
                    format: self.config.format,
                    position,
                    sample_frames,
                }))
            }
            Ok(None) => {
                self.session = None;
                self.emit(PlaybackEvent::Ended);
                Ok(None)
            }
            Err(error) => {
                self.session = None;
                self.emit(PlaybackEvent::Failed {
                    message: error.to_string(),
                });
                Err(error)
            }
        }
    }

    fn emit(&self, event: PlaybackEvent) {
        let _ = self.events.send(event);
    }
}

async fn produce(
    manager: AudioPlayerManager,
    cancel: CancellationToken,
    send: mpsc::Sender<FrameResult>,
    volume: Arc<AtomicU32>,
    mut render: Render,
    frames: usize,
) {
    loop {
        // Backpressure never occupies a blocking worker.
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            permit = send.reserve() => match permit { Ok(permit) => permit, Err(_) => break },
        };
        let gain = f32::from_bits(volume.load(Ordering::Relaxed));
        let result = manager
            .0
            .run(&cancel, move || {
                let frame = render.next(frames, gain)?;
                Ok((render, frame))
            })
            .await;
        match result {
            Ok((next, Some(frame))) => {
                render = next;
                permit.send(Ok(Some(frame)));
            }
            Ok((completed, None)) => {
                drop(completed);
                permit.send(Ok(None));
                break;
            }
            Err(error) => {
                permit.send(Err(error));
                break;
            }
        }
    }
}

struct Render {
    pipeline: Pipeline,
    channels: usize,
    #[cfg(feature = "opus")]
    opus: Option<OpusEncoder>,
    _slot: OwnedSemaphorePermit,
}

impl Render {
    fn new(
        opened: Opened,
        config: PlayerConfig,
        position: u64,
        range_seek: bool,
    ) -> Result<(Self, u64)> {
        let (pipeline, remaining) =
            Pipeline::new(opened.decoder, config.format, position, range_seek)?;
        Ok((
            Self {
                pipeline,
                channels: usize::from(config.format.channels),
                #[cfg(feature = "opus")]
                opus: match config.output {
                    Output::Pcm => None,
                    Output::Opus { bitrate } => {
                        Some(OpusEncoder::new(config.format.channels, bitrate)?)
                    }
                },
                _slot: opened.slot,
            },
            remaining,
        ))
    }

    fn next(&mut self, frames: usize, gain: f32) -> Result<Option<(FrameData, usize)>> {
        let mut pcm = self.pipeline.next(frames)?;
        if let Some(samples) = &mut pcm {
            for sample in samples {
                if !sample.is_finite() {
                    return Err(Error::Conversion(
                        "non-finite sample after resampling".into(),
                    ));
                }
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        }
        #[cfg(feature = "opus")]
        if let Some(encoder) = &mut self.opus {
            return encoder.packet(pcm, frames, self.channels);
        }
        Ok(pcm.map(|samples| {
            let frames = samples.len() / self.channels;
            (FrameData::Pcm(samples), frames)
        }))
    }
}

#[cfg(feature = "opus")]
struct OpusEncoder {
    encoder: opus::Encoder,
    lookahead: usize,
    tail: usize,
}

#[cfg(feature = "opus")]
impl OpusEncoder {
    fn new(channels: u16, bitrate: u32) -> Result<Self> {
        let channels = if channels == 1 {
            opus::Channels::Mono
        } else {
            opus::Channels::Stereo
        };
        let mut encoder =
            opus::Encoder::new(48_000, channels, opus::Application::Audio).map_err(opus_error)?;
        encoder
            .set_bitrate(opus::Bitrate::Bits(bitrate as i32))
            .map_err(opus_error)?;
        let lookahead = encoder.get_lookahead().map_err(opus_error)? as usize;
        Ok(Self {
            encoder,
            lookahead,
            tail: 0,
        })
    }

    fn packet(
        &mut self,
        pcm: Option<Vec<f32>>,
        frames: usize,
        channels: usize,
    ) -> Result<Option<(FrameData, usize)>> {
        let mut pcm = match pcm {
            Some(pcm) => pcm,
            None if self.tail != 0 => Vec::new(),
            None => return Ok(None),
        };
        let valid = pcm.len() / channels;
        let padding = frames - valid;
        self.tail = if valid == 0 {
            self.tail
        } else {
            self.lookahead
        }
        .saturating_sub(padding);
        pcm.resize(frames * channels, 0.0);
        let mut packet = vec![0; 1_500];
        let written = self
            .encoder
            .encode_float(&pcm, &mut packet)
            .map_err(opus_error)?;
        packet.truncate(written);
        Ok(Some((FrameData::Opus(packet), valid)))
    }
}

#[cfg(feature = "opus")]
fn opus_error(error: opus::Error) -> Error {
    Error::Opus(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::{future::ready, path::PathBuf};

    use super::*;

    #[tokio::test]
    async fn dropping_a_pending_seek_keeps_the_old_session() {
        let manager = AudioPlayerManager::new(ManagerConfig {
            allow_local_files: true,
            max_workers: 1,
            max_open_streams: 2,
            ..ManagerConfig::default()
        })
        .unwrap();
        let mut player = manager
            .create_player(PlayerConfig {
                buffer_frames: 1,
                ..PlayerConfig::default()
            })
            .unwrap();
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.flac");
        player.play(&Input::File(file)).await.unwrap();

        let permit = manager.0.workers.clone().acquire_owned().await.unwrap();
        {
            let mut seek = std::pin::pin!(player.seek(Duration::from_millis(100)));
            tokio::select! {
                biased;
                result = &mut seek => panic!("seek should be waiting for a worker, got {result:?}"),
                _ = ready(()) => {}
            }
            assert_eq!(manager.0.streams.available_permits(), 0);
        }
        assert_eq!(manager.0.streams.available_permits(), 1);
        drop(permit);

        assert_eq!(player.state(), PlaybackState::Playing);
        assert_eq!(
            player.next_frame().await.unwrap().unwrap().position,
            Duration::ZERO
        );
    }
}
