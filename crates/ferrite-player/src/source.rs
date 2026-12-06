use std::{
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    pin::Pin,
};

use tokio_util::sync::CancellationToken;

use crate::Result;

/// The caller selects the trust boundary before resolving the input.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Input {
    File(PathBuf),
    Http(String),
    Custom(String),
}

/// A media stream from a source. Implementations should bound their read latency.
pub struct MediaStream {
    reader: StreamReader,
    #[cfg(feature = "http")]
    pub(crate) http_budget: crate::http::TransferBudget,
    #[cfg(feature = "http")]
    pub(crate) station: Option<String>,
}

enum StreamReader {
    Forward(Box<dyn Read + Send>),
    File(File),
    #[cfg(feature = "http")]
    HttpRange(Box<crate::http::RangeReader>),
}

impl MediaStream {
    fn from_reader(reader: StreamReader) -> Self {
        Self {
            reader,
            #[cfg(feature = "http")]
            http_budget: Default::default(),
            #[cfg(feature = "http")]
            station: None,
        }
    }

    #[cfg(feature = "http")]
    pub(crate) fn with_http(
        mut self,
        budget: crate::http::TransferBudget,
        station: Option<String>,
    ) -> Self {
        self.http_budget = budget;
        self.station = station;
        self
    }
    /// Wrap a forward-only blocking reader. Reads run on the manager's bounded worker pool.
    pub fn new(reader: impl Read + Send + 'static) -> Self {
        Self::from_reader(StreamReader::Forward(Box::new(reader)))
    }

    pub(crate) fn from_file(file: File) -> Self {
        Self::from_reader(StreamReader::File(file))
    }

    #[cfg(feature = "http")]
    pub(crate) fn from_http_range(reader: crate::http::RangeReader) -> Self {
        Self::from_reader(StreamReader::HttpRange(Box::new(reader)))
    }

    #[cfg(feature = "http")]
    pub(crate) fn http_identity(&self) -> Option<&crate::http::HttpIdentity> {
        match &self.reader {
            StreamReader::HttpRange(reader) => Some(reader.identity()),
            _ => None,
        }
    }

    pub(crate) fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        match &mut self.reader {
            StreamReader::Forward(reader) => reader.read(output),
            StreamReader::File(file) => file.read(output),
            #[cfg(feature = "http")]
            StreamReader::HttpRange(reader) => reader.read(output),
        }
    }

    pub(crate) fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        match &mut self.reader {
            StreamReader::Forward(_) => Err(io::ErrorKind::Unsupported.into()),
            StreamReader::File(file) => file.seek(position),
            #[cfg(feature = "http")]
            StreamReader::HttpRange(reader) => reader.seek(position),
        }
    }
}

/// A read-only cancellation signal that a source can retain in its reader or I/O task.
#[derive(Clone)]
pub struct SourceCancellation(CancellationToken);

impl SourceCancellation {
    /// Completes when playback, probing, or source opening is abandoned.
    pub async fn cancelled(&self) {
        self.0.cancelled().await;
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// Source request and cooperative cancellation signal.
pub struct SourceRequest<'a> {
    pub(crate) input: &'a Input,
    pub(crate) cancel: CancellationToken,
    #[cfg(feature = "http")]
    pub(crate) http: &'a crate::http::HttpSource,
    #[cfg(feature = "http")]
    pub(crate) http_budget: &'a crate::http::TransferBudget,
}

impl SourceRequest<'_> {
    pub fn input(&self) -> &Input {
        self.input
    }

    /// Open an HTTP(S) media URL using the manager's proxy, destination,
    /// cancellation, and cumulative byte-budget policies.
    #[cfg(feature = "http")]
    pub async fn open_http(&self, url: &str) -> Result<MediaStream> {
        self.http
            .open(url, self.cancel.clone(), self.http_budget.clone())
            .await
    }

    pub fn cancellation(&self) -> SourceCancellation {
        SourceCancellation(self.cancel.clone())
    }
}

/// The asynchronous result of asking a source to open an input.
pub type SourceFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<MediaStream>>> + Send + 'a>>;

/// A registered source. Return `Ok(None)` for inputs this source does not own.
/// Built-in file and HTTP inputs are dispatched directly to their own policies.
pub trait AudioSource: Send + Sync {
    fn open<'a>(&'a self, request: SourceRequest<'a>) -> SourceFuture<'a>;
}
