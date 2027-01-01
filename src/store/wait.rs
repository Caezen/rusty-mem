//! A limit, in real time, on how long writes wait for other processes. SQLite's own
//! `busy_timeout` adds up the sleeps it asks for, which on a busy PC take far longer.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// The longest sleep between tries, well short of the pause between a capture's batches.
const NAP: u64 = 50;

pub(super) struct Limit {
    /// What all the writes together may wait, and each read.
    total: Duration,
    /// The microseconds the writes have waited so far.
    pub(super) waited: Arc<AtomicU64>,
}

impl Limit {
    pub(super) fn new(total: Duration) -> Limit {
        Limit {
            total,
            waited: Arc::default(),
        }
    }

    /// Before a write.
    pub(super) fn arm(&self, conn: &mut Connection) -> rusqlite::Result<()> {
        let (total, waited) = (self.total, Arc::clone(&self.waited));
        conn.busy_handler(Some(move |tries: i32| {
            if Duration::from_micros(waited.load(Ordering::Relaxed)) >= total {
                return false;
            }
            let began = Instant::now();
            thread::sleep(Duration::from_millis(NAP.min(tries.max(0) as u64 + 1)));
            let slept = began.elapsed().as_micros() as u64;
            waited.fetch_add(slept, Ordering::Relaxed);
            true
        }))
    }

    /// After it: reads wait as SQLite counts it, apart from what the writes have used.
    pub(super) fn disarm(&self, conn: &Connection) -> rusqlite::Result<()> {
        conn.busy_timeout(self.total)
    }
}
