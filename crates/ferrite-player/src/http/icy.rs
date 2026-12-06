use std::{
    io::{self, Read},
    num::NonZeroU32,
};

use reqwest::header::HeaderMap;

use crate::{Error, Result, tags::display_text};

pub(super) fn metadata_interval(headers: &HeaderMap) -> Result<Option<NonZeroU32>> {
    let values = headers.get_all("icy-metaint");
    let mut values = values.iter();
    let Some(interval) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Error::Source("multiple ICY metadata intervals".into()));
    }
    interval
        .to_str()
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .map(Some)
        .ok_or_else(|| Error::Source("invalid ICY metadata interval".into()))
}

pub(super) fn station_name(headers: &HeaderMap) -> Option<String> {
    let name = headers.get("icy-name")?;
    display_text(std::str::from_utf8(name.as_bytes()).ok()?)
}

pub(super) struct IcyReader<R> {
    media: R,
    interval: u32,
    remaining: u32,
}

impl<R: Read> IcyReader<R> {
    pub(super) fn new(media: R, interval: NonZeroU32) -> Self {
        Self {
            media,
            interval: interval.get(),
            remaining: interval.get(),
        }
    }
}

impl<R: Read> Read for IcyReader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut blocks = [0_u8];
            if self.media.read(&mut blocks)? == 0 {
                return Ok(0);
            }
            // A zero byte means no metadata. Otherwise the payload contains
            // this many 16-byte blocks, for a maximum of 4,080 bytes.
            let length = usize::from(blocks[0]) * 16;
            self.media.read_exact(&mut [0; 4_080][..length])?;
            self.remaining = self.interval;
        }
        let limit = output.len().min(self.remaining as usize);
        let count = self.media.read(&mut output[..limit])?;
        self.remaining -= count as u32;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_intervals_and_truncated_metadata_are_errors() {
        let mut headers = HeaderMap::new();
        headers.insert("icy-metaint", "0".parse().unwrap());
        assert!(metadata_interval(&headers).is_err());
        headers.insert("icy-metaint", "4".parse().unwrap());
        headers.append("icy-metaint", "4".parse().unwrap());
        assert!(metadata_interval(&headers).is_err());

        let mut reader = IcyReader::new(&b"abcd\x02short"[..], NonZeroU32::new(4).unwrap());
        let mut audio = [0; 4];
        reader.read_exact(&mut audio).unwrap();
        assert_eq!(&audio, b"abcd");
        assert_eq!(
            reader.read(&mut audio).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
