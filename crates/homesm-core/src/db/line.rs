//! The line to the writer thread: what is asked of the databases, done in
//! the order it was asked.
//!
//! A call waits for one of [`super::QUEUE`] places. A write no one waits for
//! cannot wait for a place, so it takes one of [`BEHIND`] more when they are
//! taken. What modules found ([`Found`]) comes a message for each device
//! while a whole network joins, far faster than a disk takes it one by one:
//! what comes while such a save is the last in line joins it, each device in
//! it once as it is now, and is written in one transaction. So there is at
//! most one between two other jobs, and it needs no place to be kept.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::params;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use super::{Dbs, QUEUE};
use crate::core::lock;
use crate::model::{DeviceRec, ValueKey};

/// Writes no one waits for that are kept once every place is taken.
pub(super) const BEHIND: usize = 8 * 1024;

pub(super) type Run = Box<dyn FnOnce(&mut Dbs) + Send>;

/// What modules found and `home.db` does not have yet: devices, new or
/// changed, and the numbers of values that had none.
#[derive(Default)]
pub(super) struct Found {
    devices: Vec<DeviceRec>,
    /// Where each device is in `devices`, by its id.
    at: HashMap<String, usize>,
    values: Vec<(i64, ValueKey)>,
}

impl Found {
    fn add(&mut self, devices: Vec<DeviceRec>, values: Vec<(i64, ValueKey)>) {
        for d in devices {
            match self.at.get(&d.id).and_then(|i| self.devices.get_mut(*i)) {
                Some(older) => *older = d,
                None => {
                    self.at.insert(d.id.clone(), self.devices.len());
                    self.devices.push(d);
                }
            }
        }
        self.values.extend(values);
    }

    fn write(self, home: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
        let tx = home.unchecked_transaction()?;
        for d in &self.devices {
            let info = serde_json::to_string(&d.info).unwrap_or_default();
            let parts = serde_json::to_string(&d.parts).unwrap_or_else(|_| "{}".into());
            let r = tx.execute(
                "INSERT INTO device (id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts, home)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(id) DO UPDATE SET name = ?4, kind = ?5, kind_declared_by = ?6, place = ?7, hidden = ?8, info = ?10, parts = ?11, home = ?12",
                params![d.id, d.module, d.module_device, d.name, d.kind, d.kind_declared_by, d.place, d.hidden as i64, d.added, info, parts, d.home],
            );
            if let Err(e) = r {
                tracing::warn!("saving device {}: {e}", d.id);
            }
        }
        for (id, k) in &self.values {
            let r = tx.execute(
                "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, k.0, k.1, k.2, k.3],
            );
            if let Err(e) = r {
                tracing::warn!("saving the number of a value of device {}: {e}", k.0);
            }
        }
        tx.commit()
    }
}

/// A save that waits: empty once the writer took it, and then closed to more.
type Open = Arc<Mutex<Option<Found>>>;

enum Work {
    Run(Run),
    Save(Open),
}

/// A job in line, with its place until the writer takes it.
pub(super) struct Job {
    work: Work,
    place: Option<OwnedSemaphorePermit>,
}

impl Job {
    /// Does it, on the writer thread.
    pub(super) fn run(self, dbs: &mut Dbs) {
        drop(self.place);
        match self.work {
            Work::Run(f) => f(dbs),
            Work::Save(open) => {
                let found = lock(&open).take();
                if let Some(Err(e)) = found.map(|f| f.write(&dbs.home)) {
                    tracing::warn!("saving what modules found: {e}");
                }
            }
        }
    }
}

pub(super) struct Line {
    jobs: mpsc::UnboundedSender<Job>,
    places: Arc<Semaphore>,
    behind: Arc<Semaphore>,
    /// The last job in line, when it is a save. Held while a job is put in
    /// line, so that it is the last.
    last: Mutex<Option<Open>>,
}

impl Line {
    pub(super) fn new() -> (Line, mpsc::UnboundedReceiver<Job>) {
        let (jobs, writer) = mpsc::unbounded_channel();
        let line = Line {
            jobs,
            places: Arc::new(Semaphore::new(QUEUE)),
            behind: Arc::new(Semaphore::new(BEHIND)),
            last: Mutex::new(None),
        };
        (line, writer)
    }

    /// Puts a job in line once there is a place, without holding a thread.
    /// False when the writer has stopped.
    pub(super) async fn wait(&self, f: Run) -> bool {
        let Ok(place) = self.places.clone().acquire_owned().await else {
            return false;
        };
        self.put(f, place)
    }

    /// Puts a job in line now. False when it was not kept: the writer has
    /// stopped, or is [`BEHIND`] writes behind.
    pub(super) fn now(&self, f: Run) -> bool {
        let free = |places: &Arc<Semaphore>| places.clone().try_acquire_owned().ok();
        match free(&self.places).or_else(|| free(&self.behind)) {
            Some(place) => self.put(f, place),
            None => false,
        }
    }

    fn put(&self, f: Run, place: OwnedSemaphorePermit) -> bool {
        let mut last = lock(&self.last);
        *last = None;
        let job = Job {
            work: Work::Run(f),
            place: Some(place),
        };
        self.jobs.send(job).is_ok()
    }

    /// Saves what modules found: with the last job in line when that is
    /// such a save, else as a job of its own.
    pub(super) fn save(&self, devices: Vec<DeviceRec>, values: Vec<(i64, ValueKey)>) {
        let mut last = lock(&self.last);
        if let Some(open) = last.as_ref()
            && let Some(found) = lock(open).as_mut()
        {
            found.add(devices, values);
            return;
        }
        let mut found = Found::default();
        found.add(devices, values);
        let open: Open = Arc::new(Mutex::new(Some(found)));
        *last = Some(open.clone());
        let _ = self.jobs.send(Job {
            work: Work::Save(open),
            place: self.places.clone().try_acquire_owned().ok(),
        });
    }

    /// Jobs in line that hold a place.
    #[cfg(test)]
    pub(super) fn waiting(&self) -> usize {
        (QUEUE - self.places.available_permits()) + (BEHIND - self.behind.available_permits())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(done: &Arc<Mutex<Vec<usize>>>, n: usize) -> Run {
        let done = done.clone();
        Box::new(move |_| lock(&done).push(n))
    }

    /// Writes no one waits for are kept behind a full line, in the order
    /// they were asked, up to the limit; past it one is refused, and the
    /// next is kept again once the writer took one.
    #[test]
    fn writes_are_kept_behind_a_full_line_up_to_the_limit() {
        let (line, mut jobs) = Line::new();
        let done = Arc::new(Mutex::new(Vec::new()));
        for n in 0..QUEUE + BEHIND {
            assert!(line.now(step(&done, n)));
        }
        assert_eq!(line.waiting(), QUEUE + BEHIND);
        assert!(!line.now(step(&done, 0)), "past the limit");
        drop(jobs.try_recv().unwrap());
        assert!(line.now(step(&done, 0)), "the place the writer gave back");
        drop(jobs);
        assert!(!line.now(step(&done, 0)), "the writer has stopped");
    }

    /// What modules find joins the last job in line when that is such a
    /// save the writer has not taken, and only then.
    #[test]
    fn saves_that_follow_each_other_are_one_job() {
        let (line, mut jobs) = Line::new();
        let done = Arc::new(Mutex::new(Vec::new()));
        let value = |id: i64| {
            let names = (
                "d_1".to_owned(),
                "main".to_owned(),
                "level".to_owned(),
                id.to_string(),
            );
            vec![(id, ValueKey::from(names))]
        };
        let ids = |job: Job| match job.work {
            Work::Save(open) => {
                let found = lock(&open).take().unwrap();
                found.values.iter().map(|v| v.0).collect()
            }
            Work::Run(_) => Vec::new(),
        };
        line.save(Vec::new(), value(1));
        line.save(Vec::new(), value(2));
        assert!(line.now(step(&done, 0)));
        line.save(Vec::new(), value(3));
        assert_eq!(line.waiting(), 3);
        assert_eq!(ids(jobs.try_recv().unwrap()), [1, 2]);
        assert_eq!(ids(jobs.try_recv().unwrap()), [0; 0]);
        assert_eq!(ids(jobs.try_recv().unwrap()), [3]);
        // The last one is taken: the next is a job of its own.
        line.save(Vec::new(), value(4));
        assert_eq!(ids(jobs.try_recv().unwrap()), [4]);
        assert!(jobs.try_recv().is_err());
    }
}
