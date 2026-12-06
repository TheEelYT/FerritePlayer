use std::{
    io,
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use crate::Error;

#[derive(Clone, Default)]
pub(crate) struct TransferBudget(Option<Arc<Limited>>);

struct Limited {
    limit: u64,
    remaining: AtomicU64,
    exceeded: AtomicBool,
}

impl TransferBudget {
    pub(crate) fn new(limit: Option<NonZeroU64>) -> Self {
        Self(limit.map(|limit| {
            Arc::new(Limited {
                limit: limit.get(),
                remaining: AtomicU64::new(limit.get()),
                exceeded: AtomicBool::new(false),
            })
        }))
    }

    // Replacement seeks may have two bodies open briefly. Charge both to
    // the same counter, including bytes already fetched into their queues.
    pub(super) fn admit(&self, bytes: usize) -> usize {
        let Some(state) = &self.0 else { return bytes };
        let mut remaining = state.remaining.load(Ordering::Relaxed);
        let admitted = loop {
            let admitted = remaining.min(bytes as u64);
            match state.remaining.compare_exchange_weak(
                remaining,
                remaining - admitted,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break admitted as usize,
                Err(current) => remaining = current,
            }
        };
        if admitted < bytes {
            state.exceeded.store(true, Ordering::Relaxed);
        }
        admitted
    }

    pub(super) fn allow_request(&self) -> io::Result<()> {
        if let Some(state) = &self.0
            && state.remaining.load(Ordering::Relaxed) == 0
        {
            state.exceeded.store(true, Ordering::Relaxed);
            return Err(io::Error::other(Error::HttpByteLimit {
                limit: state.limit,
            }));
        }
        Ok(())
    }

    pub(super) fn error(&self) -> io::Error {
        io::Error::other(Error::HttpByteLimit {
            limit: self
                .0
                .as_ref()
                .expect("a limited body exceeded its budget")
                .limit,
        })
    }

    pub(crate) fn classify(&self, error: Error) -> Error {
        match &self.0 {
            Some(state) if state.exceeded.load(Ordering::Relaxed) => {
                Error::HttpByteLimit { limit: state.limit }
            }
            _ => error,
        }
    }
}
