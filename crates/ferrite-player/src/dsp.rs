use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction, audioadapter_buffers::direct::InterleavedSlice,
};

use crate::{AudioFormat, Error, Result, media::Decoder};

const INPUT_CHUNK: usize = 512;

pub(crate) struct Pipeline {
    decoder: Decoder,
    format: AudioFormat,
    source_channels: usize,
    input: Vec<f32>,
    converted: Vec<f32>,
    resampling: Option<Resampling>,
    offset: usize,
    eof: bool,
}

struct Resampling {
    resampler: Async<f32>,
    skip: usize,
    read: u64,
    written: u64,
}

impl Pipeline {
    /// Prepare the DSP and return the number of output frames still to discard.
    pub(crate) fn new(
        mut decoder: Decoder,
        format: AudioFormat,
        start: u64,
        range_seek: bool,
    ) -> Result<(Self, u64)> {
        let source_rate = decoder.metadata.sample_rate;
        let base = if (start != 0 || range_seek) && decoder.can_jump_to_sample() {
            let (source, output) = wav_seek_base(start, source_rate, format.sample_rate);
            if source != 0 || range_seek {
                decoder.seek_wav(source)?;
            }
            output
        } else {
            0
        };
        let source_channels = usize::from(decoder.metadata.channels);
        let channels = usize::from(format.channels);
        let resampling = if source_rate == format.sample_rate {
            None
        } else {
            let resampler = Async::new_sinc(
                f64::from(format.sample_rate) / f64::from(source_rate),
                1.0,
                &SincInterpolationParameters {
                    sinc_len: 128,
                    f_cutoff: None,
                    oversampling_factor: 128,
                    interpolation: SincInterpolationType::Linear,
                    window: WindowFunction::BlackmanHarris2,
                },
                INPUT_CHUNK,
                channels,
                FixedAsync::Input,
            )
            .map_err(conversion_error)?;
            Some(Resampling {
                skip: resampler.output_delay(),
                read: 0,
                written: 0,
                resampler,
            })
        };
        let output_frames = resampling
            .as_ref()
            .map_or(INPUT_CHUNK, |state| state.resampler.output_frames_max());
        Ok((
            Self {
                decoder,
                format,
                source_channels,
                input: Vec::with_capacity(INPUT_CHUNK * source_channels.max(channels)),
                converted: Vec::with_capacity(output_frames * channels),
                resampling,
                offset: 0,
                eof: false,
            },
            start - base,
        ))
    }

    pub(crate) fn next(&mut self, frames: usize) -> Result<Option<Vec<f32>>> {
        let mut samples = Vec::with_capacity(frames * usize::from(self.format.channels));
        let count = self.consume(frames, Some(&mut samples))?;
        Ok((count != 0).then_some(samples))
    }

    pub(crate) fn discard(&mut self, frames: usize) -> Result<()> {
        if self.consume(frames, None)? != frames {
            return Err(Error::SeekOutOfRange);
        }
        Ok(())
    }

    fn consume(&mut self, frames: usize, mut output: Option<&mut Vec<f32>>) -> Result<usize> {
        let channels = usize::from(self.format.channels);
        let target = frames * channels;
        let mut consumed = 0;
        while consumed < target {
            if self.offset == self.converted.len() && !self.refill()? {
                break;
            }
            let count = (target - consumed).min(self.converted.len() - self.offset);
            if let Some(samples) = &mut output {
                samples.extend_from_slice(&self.converted[self.offset..self.offset + count]);
            }
            self.offset += count;
            consumed += count;
        }
        Ok(consumed / channels)
    }

    fn refill(&mut self) -> Result<bool> {
        self.offset = 0;
        self.converted.clear();
        let channels = usize::from(self.format.channels);
        loop {
            self.input.clear();
            if !self.eof {
                self.decoder.read(INPUT_CHUNK, &mut self.input)?;
                self.eof = self.input.len() < INPUT_CHUNK * self.source_channels;
            }
            let actual = self.input.len() / self.source_channels;
            convert_channels(&mut self.input, self.source_channels, channels);
            let Some(state) = &mut self.resampling else {
                std::mem::swap(&mut self.input, &mut self.converted);
                return Ok(actual != 0);
            };

            state.read += actual as u64;
            let target = state.read * u64::from(self.format.sample_rate)
                / u64::from(self.decoder.metadata.sample_rate);
            if self.eof && state.written >= target {
                return Ok(false);
            }
            // Feed silence after the last input to flush the filter, then trim
            // startup delay and stop at the original duration in output samples.
            self.input.resize(INPUT_CHUNK * channels, 0.0);
            let capacity = state.resampler.output_frames_max();
            self.converted.resize(capacity * channels, 0.0);
            let input = InterleavedSlice::new(&self.input, channels, INPUT_CHUNK)
                .map_err(conversion_error)?;
            let mut output = InterleavedSlice::new_mut(&mut self.converted, channels, capacity)
                .map_err(conversion_error)?;
            let (_, written) = state
                .resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(conversion_error)?;
            let skip = state.skip.min(written);
            state.skip -= skip;
            let mut valid = written - skip;
            if self.eof {
                valid = valid.min((target - state.written) as usize);
            }
            state.written += valid as u64;
            self.offset = skip * channels;
            self.converted.truncate((skip + valid) * channels);
            if valid != 0 {
                return Ok(true);
            }
        }
    }
}

fn wav_seek_base(target: u64, input_rate: u32, output_rate: u32) -> (u64, u64) {
    if input_rate == output_rate {
        return (target, target);
    }
    let (mut divisor, mut remainder) = (u64::from(input_rate), u64::from(output_rate));
    while remainder != 0 {
        (divisor, remainder) = (remainder, divisor % remainder);
    }
    let source_stride = u64::from(input_rate) / divisor;
    let output_stride = u64::from(output_rate) / divisor;
    // An integer alignment preserves resampler phase. Start before the target
    // so the sinc filter has real audio history at the first delivered sample.
    let preroll = (2 * INPUT_CHUNK as u64).div_ceil(source_stride);
    let base = (target / output_stride).saturating_sub(preroll);
    (base * source_stride, base * output_stride)
}

fn convert_channels(samples: &mut Vec<f32>, input_channels: usize, output_channels: usize) {
    match (input_channels, output_channels) {
        (1, 2) => {
            let frames = samples.len();
            samples.resize(frames * 2, 0.0);
            for i in (0..frames).rev() {
                let sample = samples[i];
                samples[2 * i] = sample;
                samples[2 * i + 1] = sample;
            }
        }
        (2, 1) => {
            let frames = samples.len() / 2;
            for i in 0..frames {
                samples[i] = 0.5 * samples[2 * i] + 0.5 * samples[2 * i + 1];
            }
            samples.truncate(frames);
        }
        _ => {}
    }
}

fn conversion_error(error: impl std::fmt::Display) -> Error {
    Error::Conversion(error.to_string())
}
