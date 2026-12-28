//! The probe ledger's one writer thread. A `probe!` hands its line over and returns: no lock, no syscall and no
//! rotation on the caller's thread (Joel, 2026-12-11: "avoid serial blocking, it can literally slow down a thread to
//! a stall"). Before this every probe took one process-wide mutex, wrote and flushed on whichever thread called it,
//! the engine's included, and rotated the ledger under that lock.
//!
//! A line it cannot write is counted in `continuum_base::probe_writes`, never dropped silently: a backlog past its
//! bound, a writer that ended, a write or flush the disk refused. [`LineWriter::settled`] is the barrier a stop's settle
//! waits on, so the failures it reports cover every line handed over before it (Codex on #6208 at 162fbe5fa7).

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;

use continuum_base::probe_writes::count_failure;

enum Job {
    Line(Vec<u8>),
    /// Answered once every line before it is written and flushed.
    Barrier(Answer),
}

/// Who a barrier answers: a sync caller blocked on it (a sink's drop), or a task awaiting it (a stop's settle). The
/// same barrier either way; a task never blocks a runtime worker, and a sync caller never needs a runtime.
enum Answer {
    Blocked(Sender<()>),
    Awaited(tokio::sync::oneshot::Sender<()>),
}

/// The handle a sink writes lines through.
pub struct LineWriter {
    jobs: Sender<Job>,
    /// Bytes handed over and not yet written.
    queued: Arc<AtomicU64>,
    /// The most bytes the backlog holds; a line past it is counted and dropped rather than wait.
    bound: u64,
}

impl LineWriter {
    /// Start the writer thread over `out`.
    pub fn spawn(out: Box<dyn Write + Send>, bound: u64) -> std::io::Result<Self> {
        let (jobs, received) = mpsc::channel();
        let queued = Arc::new(AtomicU64::new(0));
        let draining = Arc::clone(&queued);
        std::thread::Builder::new().name("probe-ledger".into()).spawn(move || run(received, out, &draining))?;
        Ok(Self { jobs, queued, bound })
    }

    /// Hand one line over. Never waits.
    pub fn line(&self, line: Vec<u8>) {
        let bytes = line.len() as u64;
        if self.queued.load(Ordering::Relaxed).saturating_add(bytes) > self.bound {
            count_failure();
            return;
        }
        self.queued.fetch_add(bytes, Ordering::Relaxed);
        if self.jobs.send(Job::Line(line)).is_err() {
            self.queued.fetch_sub(bytes, Ordering::Relaxed);
            count_failure();
        }
    }

    /// Wait until every line handed over before this call is written and flushed, or counted as failed. `false` when
    /// the writer has ended.
    pub fn settled(&self) -> bool {
        let (done, answered) = mpsc::channel();
        self.jobs.send(Job::Barrier(Answer::Blocked(done))).is_ok() && answered.recv().is_ok()
    }

    /// [`Self::settled`], awaited: the caller's task waits, never a worker blocked on its behalf.
    pub async fn settle(&self) -> bool {
        let (done, answered) = tokio::sync::oneshot::channel();
        self.jobs.send(Job::Barrier(Answer::Awaited(done))).is_ok() && answered.await.is_ok()
    }
}

/// Write every line in order, flushing whenever the queue empties, so a reader tailing the ledger sees each burst.
fn run(received: Receiver<Job>, mut out: Box<dyn Write + Send>, queued: &AtomicU64) {
    loop {
        let job = match received.try_recv() {
            Ok(job) => job,
            Err(TryRecvError::Empty) => {
                if out.flush().is_err() {
                    count_failure();
                }
                match received.recv() {
                    Ok(job) => job,
                    Err(_) => return,
                }
            }
            Err(TryRecvError::Disconnected) => {
                if out.flush().is_err() {
                    count_failure();
                }
                return;
            }
        };
        match job {
            Job::Line(line) => {
                queued.fetch_sub(line.len() as u64, Ordering::Relaxed);
                if out.write_all(&line).is_err() {
                    count_failure();
                }
            }
            Job::Barrier(done) => {
                if out.flush().is_err() {
                    count_failure();
                }
                // the waiter may have gone: nothing is owed to it then
                let _ = match done {
                    Answer::Blocked(done) => done.send(()).is_ok(),
                    Answer::Awaited(done) => done.send(()).is_ok(),
                };
            }
        }
    }
}
