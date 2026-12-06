use std::{io::Read, vec};

use crate::{Error, Result, media::decode_error};

#[cfg(feature = "aac")]
pub(crate) use mp4::Mp4AacReader;
#[cfg(feature = "webm")]
pub(crate) use webm::WebmOpusReader;

#[cfg(feature = "aac")]
mod mp4;
#[cfg(feature = "webm")]
mod webm;

trait Demux {
    type Event;

    fn feed(&mut self, bytes: Option<&[u8]>) -> std::result::Result<Vec<Self::Event>, String>;
}

struct PacketInput<R, D: Demux> {
    reader: R,
    demuxer: D,
    events: vec::IntoIter<D::Event>,
    eof: bool,
}

impl<R: Read, D: Demux> PacketInput<R, D> {
    fn new(reader: R, demuxer: D) -> Self {
        Self {
            reader,
            demuxer,
            events: Vec::new().into_iter(),
            eof: false,
        }
    }

    fn next(&mut self) -> Result<Option<D::Event>> {
        loop {
            if let Some(event) = self.events.next() {
                return Ok(Some(event));
            }
            if self.eof {
                return Ok(None);
            }
            let mut buffer = [0; 8 * 1024];
            let length = self.reader.read(&mut buffer)?;
            self.eof = length == 0;
            let chunk = (!self.eof).then_some(&buffer[..length]);
            self.events = self.demuxer.feed(chunk).map_err(decode_error)?.into_iter();
        }
    }
}

#[derive(Default)]
struct PcmBuffer {
    samples: Vec<f32>,
    offset: usize,
}

impl PcmBuffer {
    fn read(
        &mut self,
        mut samples: usize,
        output: &mut Vec<f32>,
        mut refill: impl FnMut(&mut Vec<f32>) -> Result<bool>,
    ) -> Result<()> {
        while samples > 0 {
            if self.offset == self.samples.len() {
                self.samples.clear();
                self.offset = 0;
                if !refill(&mut self.samples)? {
                    break;
                }
                if self.samples.iter().any(|sample| !sample.is_finite()) {
                    return Err(Error::Decode("non-finite decoded sample".into()));
                }
            }
            let count = samples.min(self.samples.len() - self.offset);
            output.extend_from_slice(&self.samples[self.offset..self.offset + count]);
            self.offset += count;
            samples -= count;
        }
        Ok(())
    }
}
