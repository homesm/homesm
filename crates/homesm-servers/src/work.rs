//! A server's task. None of these servers pushes anything, so each is read
//! on an exact timer: due at once, then every interval from when it was
//! due, and 5 s after a first failed read. Commands wait for a read under
//! way and run one at a time between reads; the server is read again at
//! once after one. The state of the conversation (a session, a kept
//! connection) moves into each request and comes back with its outcome, so
//! the task always answers its messages at once.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_modkit::Notifier;
use homesm_protocol::{CommandParams, OpState, Operation};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::store::{Seen, Ups};

/// After a first failed read, the next one this soon.
pub const RETRY: Duration = Duration::from_secs(5);
/// A server is offline after this many failed reads in a row.
pub const OFFLINE_AFTER: u32 = 2;
/// Commands waiting for one server, at most.
const QUEUED: usize = 4;
/// Devices waiting to be forgotten while a request is under way, at most:
/// more than a NUT server's UPSes.
const FORGET: usize = 16;
/// The time a server has to end its session when it is removed.
const STOP: Duration = Duration::from_secs(3);

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the module asks of a server's task.
#[derive(Debug)]
pub enum ToServer {
    Command(Box<CommandParams>),
    /// Stop following one of its devices (a UPS of a NUT server).
    Forget(String),
    Stop,
}

/// What a server's task tells the module.
#[derive(Debug)]
pub enum FromServer {
    /// What a NAS or AdGuard Home is changed: keep it.
    Seen { id: String, seen: Box<Seen> },
    /// What the UPSes of a NUT server are changed: keep them.
    Ups { id: String, ups: Vec<Ups> },
    /// Something the person should know and fix (an account refused, another
    /// certificate), or `None` once it is gone.
    Problem { id: String, problem: Option<String> },
}

/// When to read next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// On the timer.
    Interval,
    /// After a first failure: soon.
    Retry,
    /// At once (after a command).
    Now,
}

/// One kind of server.
pub trait Work: Sized + Send + 'static {
    /// How often it is read.
    fn interval(&self) -> Duration;
    /// Reads it and reports what it says.
    fn read(self) -> impl Future<Output = (Self, Next)> + Send;
    /// Carries out a command the module has checked, and reports its
    /// outcome as the command's operation.
    fn command(self, p: CommandParams) -> impl Future<Output = (Self, Next)> + Send;
    /// Stops following one of its devices.
    fn forget(&mut self, _device: &str) {}
    /// Ends its session, when it is removed.
    fn stop(self) -> impl Future<Output = ()> + Send {
        async {}
    }
}

async fn opt<T>(f: &mut Option<BoxFuture<T>>) -> T {
    match f {
        Some(f) => f.await,
        None => std::future::pending().await,
    }
}

/// Serves one server until the module stops it.
pub async fn serve<W: Work>(work: W, mut rx: mpsc::Receiver<ToServer>, notifier: Notifier) {
    let interval = work.interval();
    let mut slot = Some(work);
    let mut busy: Option<BoxFuture<(W, Next)>> = None;
    let mut queue: VecDeque<CommandParams> = VecDeque::new();
    // Devices to forget once a request under way is back.
    let mut forget: Vec<String> = Vec::new();
    let mut due = Instant::now();
    loop {
        if busy.is_none()
            && let Some(p) = queue.pop_front()
            && let Some(w) = slot.take()
        {
            busy = Some(Box::pin(w.command(p)));
        }
        tokio::select! {
            (mut w, next) = opt(&mut busy) => {
                busy = None;
                for d in forget.drain(..) {
                    w.forget(&d);
                }
                slot = Some(w);
                let now = Instant::now();
                match next {
                    Next::Interval => {
                        due += interval;
                        if due <= now {
                            due = now + interval;
                        }
                    }
                    Next::Retry => due = now + RETRY.min(interval),
                    Next::Now => due = now,
                }
            }
            _ = tokio::time::sleep_until(due), if busy.is_none() && queue.is_empty() => {
                if let Some(w) = slot.take() {
                    busy = Some(Box::pin(w.read()));
                }
            }
            m = rx.recv() => match m {
                Some(ToServer::Command(p)) => {
                    if queue.len() < QUEUED {
                        queue.push_back(*p);
                    } else {
                        notifier.operation(
                            Operation::new(&p.op, OpState::Failed)
                                .error("The server has too many commands waiting; try again in a moment."),
                        );
                    }
                }
                Some(ToServer::Forget(device)) => match slot.as_mut() {
                    Some(w) => w.forget(&device),
                    None if forget.len() < FORGET => forget.push(device),
                    None => {}
                },
                Some(ToServer::Stop) | None => {
                    for p in queue.drain(..) {
                        notifier.operation(
                            Operation::new(&p.op, OpState::Failed).error("The server was removed."),
                        );
                    }
                    if let Some(w) = slot.take() {
                        let _ = tokio::time::timeout(STOP, w.stop()).await;
                    }
                    return;
                }
            },
        }
    }
}
