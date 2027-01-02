//! Tells a demo's story (story.rs): the home is made in the API's own
//! requests, each at the time it would have been made, by the person who
//! would have made it.
//!
//! - The clock (`homesm_base::time::set_past`) stands months behind the
//!   machine's when the making begins and goes forward from one moment to
//!   the next. Nobody but the maker is answered meanwhile. It is back at the
//!   machine's time when the making ends, however it ends ([`Clock`]).
//! - It jumps only when nothing is under way: no command without an
//!   outcome, no message on its way to chat's file, no run that waits for
//!   either. A run that waits for a time goes on at that time.
//! - No rule starts by itself meanwhile (`Engine::set_held`): the story runs
//!   those it wants, and a rule that listens in chat answers what is said.
//! - Whatever the API refuses ends the making with the file, the moment and
//!   the answer, but for an entry marked `optional`.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use homesm_base::ids;
use homesm_base::time::{
    DAY, MINUTE, format_rfc3339, machine_ms, now_ms, parse_rfc3339, past as past_ms, set_past,
};
use homesm_base::tz::TimeZone;
use homesm_protocol::method;
use serde_json::{Map, Value as Json, json};
use tokio::time::Instant;

use super::story::{
    self, Chat, Entry, Line, Link, Moment, Move, Piece, Read, Reply, Request as Asked, Run, Say, Story,
    Under, What,
};
use super::when::{self, At};
use super::{Demo, Kept, MODULE, MODULE_WAIT, days, device, folder, let_in, mark, only, past, send, wait};
use crate::core::{Core, lock};
use crate::model::FIRST_HOME;

/// How long, in real time, what a moment started may take before the clock
/// goes on: a command's outcome, a message's way into chat.
const SETTLE: Duration = Duration::from_secs(15);
/// How long, in real time, the home's answer in chat is waited for, and a
/// device that has just joined.
const ANSWER: Duration = Duration::from_secs(5);
/// How often what is waited for is asked.
const ASK_EVERY: Duration = Duration::from_millis(1);
/// Moments that runs wait for, between two of the story, at most.
const STEPS: usize = 500;
/// The simulated module's set-up conversation that puts its own clock at a
/// moment: it then reports what its devices were at that moment.
const WORLD: &str = "clock";
/// History is written after so many moments.
const FLUSH_EVERY: usize = 25;
/// What is shown of a refusal.
const REFUSAL: usize = 2_000;

/// Puts the simulated devices at a moment, or, with none, at the time the
/// program lives in: whatever was set on them since is gone, and they do what
/// their plans say, but for the values of `keep` ([`past::left`]). The module
/// answers once it reported every value that differs.
pub(super) async fn world(core: &Core, at: Option<i64>, keep: &[Json]) -> Result<(), String> {
    let at = at.or_else(|| (past_ms() != 0).then(now_ms));
    let call = |method, params| async move {
        core.host.setup_call(MODULE, method, params).await.map_err(|e| {
            format!(
                "the simulated devices were not put at another moment: {}",
                e.message
            )
        })
    };
    let step = call(method::SETUP_START, json!({ "flow": WORLD })).await?;
    let params = json!({ "flow_id": step["flow_id"], "input": { "at": at, "keep": keep } });
    let done = call(method::SETUP_STEP, params).await?;
    if done["step"]["kind"] != "done" && done["kind"] != "done" {
        return Err(format!(
            "the simulated devices were not put at another moment: {done}"
        ));
    }
    Ok(())
}

/// The simulated module's home file with the demo's start as the moment its
/// households were made (`house.made`). The module counts their days from
/// it, and by itself would write the machine's time there, which is another
/// day than the story's when the demo is tried at another time.
pub(super) fn lived_in(file: &str, now: i64) -> Result<String, String> {
    let made = format!("made: \"{}\"", homesm_base::time::format_rfc3339(now));
    let mut out = String::with_capacity(file.len() + 64);
    let mut lines = file.split_inclusive('\n').peekable();
    let mut said = false;
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("house:").filter(|_| !said) else {
            out.push_str(line);
            continue;
        };
        said = true;
        if let Some((before, after)) = rest.split_once('{') {
            let comma = if after.trim_start().starts_with('}') {
                ""
            } else {
                ", "
            };
            out.push_str(&format!("house:{before}{{{made}{comma}{after}"));
            continue;
        }
        out.push_str(line);
        // As far in as what stands below.
        while let Some(note) = lines.next_if(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) {
            out.push_str(note);
        }
        let below = lines.peek().copied().unwrap_or_default();
        let indent = &below[..below.len() - below.trim_start().len()];
        out.push_str(&format!(
            "{}{made}\n",
            if indent.is_empty() { "  " } else { indent }
        ));
    }
    if said {
        let read: Json = serde_saphyr::from_str(&out)
            .map_err(|e| format!("house: {e} (when it was made is not the file's to say)"))?;
        if read["house"]["made"] != homesm_base::time::format_rfc3339(now) {
            return Err("house: when it was made is not the file's to say: leave \"made\" out".into());
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ the clock

/// The clock while a story is told. Dropped, however the making ended, it
/// leaves the program at the machine's time.
pub struct Clock {
    /// How far behind the machine's clock the program is afterwards: 0, but
    /// in a trial of another day ([`trial`]).
    end: i64,
}

impl Clock {
    fn new(end: i64) -> Clock {
        Clock { end }
    }

    /// When the demo starts, as it goes on with the machine's clock.
    fn end_now(&self) -> i64 {
        machine_ms() - self.end
    }

    /// Goes back to where the story begins.
    fn begin(&self, t: i64) {
        set_past(machine_ms() - t);
    }

    /// Goes forward to `t`, and never beyond the end; a time that has passed
    /// leaves it.
    fn to(&self, t: i64) {
        if t > now_ms() {
            set_past((machine_ms() - t).max(self.end));
        }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        set_past(self.end);
    }
}

/// For a debug build alone: the local time a demo's home is tried at, in
/// place of now (`2027-01-01T18:30`). How a home made on New Year's Eve
/// looks is seen on any day; no release has it.
#[cfg(debug_assertions)]
const TRIAL_ENV: &str = "HOMESM_DEMO_NOW";

/// Reads the trial's now, once the home's time zone is known: how far it is
/// behind the machine's clock, 0 without one.
#[cfg(debug_assertions)]
fn read_trial(tz: &TimeZone) -> i64 {
    let Ok(text) = std::env::var(TRIAL_ENV) else {
        return 0;
    };
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    let at = homesm_base::time::parse_rfc3339(&format!("{text}:00Z")).map(|utc| {
        let day = utc.div_euclid(DAY);
        tz.at_day_time(day, u32::try_from(utc.rem_euclid(DAY) / 1000).unwrap_or(0))
    });
    match at {
        Some(t) => {
            tracing::warn!(
                "a trial: this demo's clock stands at {text} of the home's time ({TRIAL_ENV}), not at the machine's"
            );
            machine_ms() - t
        }
        None => {
            tracing::warn!("{TRIAL_ENV} is not read: {text:?} is no local time such as 2027-01-01T18:30");
            0
        }
    }
}

#[cfg(not(debug_assertions))]
fn read_trial(_tz: &TimeZone) -> i64 {
    0
}

/// A demo home that was made before lives at the trial's time too.
#[cfg(debug_assertions)]
pub(super) fn live_in_the_trial(tz: &TimeZone) {
    let end = read_trial(tz);
    if end != 0 {
        set_past(end);
    }
}

// ------------------------------------------------------------------ before the core opens

/// A story read and checked, and the clock at its beginning: from here to
/// the end of [`make`] the program lives in the home's past.
pub struct Making {
    story: Story,
    clock: Clock,
    /// When the demo starts: what the story counts from.
    now: i64,
}

/// The folder of the story: `given` (`--demo-story`), else the folder `demo`
/// beside the program, when a story is there.
pub(super) fn folder_of(exe: &Path, given: Option<&Path>) -> Option<PathBuf> {
    given.map(Path::to_owned).or_else(|| {
        let beside = exe.parent().unwrap_or(Path::new(".")).join("demo");
        beside.join(story::FILE).is_file().then_some(beside)
    })
}

/// The story a demo's home is to be made from, when the data folder waits
/// for one ([`folder::prepare_folder`]): of `given` (`--demo-story`), else of
/// the folder `demo` beside the program, when a story is there. None: the
/// small home built in. The clock then stands where the story begins, before
/// the core opens, so that all the home holds was made in its past.
pub fn to_make(data: &Path, exe: &Path, given: Option<&Path>) -> Result<Option<Making>, String> {
    if !matches!(folder::folder(data)?, folder::Folder::Unfinished) {
        if given.is_some() {
            tracing::info!(
                "--demo-story is not read: the demo home in {} is made already; an empty data folder makes it anew",
                data.display()
            );
        }
        return Ok(None);
    }
    let Some(of) = folder_of(exe, given) else {
        return Ok(None);
    };
    let failed = |e: String| format!("the demo's story in {}: {e}", of.display());
    let mut clock = Clock::new(0);
    let story = story::read(&of, |tz| {
        clock.end = read_trial(tz);
        clock.end_now()
    })
    .map_err(failed)?;
    let now = clock.end_now();
    clock.begin(At::First.instant(&story.time_zone, now));
    Ok(Some(Making { story, clock, now }))
}

// ------------------------------------------------------------------ the making

/// Tells the story: the first run, the homes and rooms, the simulated
/// devices, the moments in their order, the past the devices would have
/// written. The folder's mark, which says that the home is being made, names
/// its first person once it is finished.
pub(super) async fn make<S>(core: &Arc<Core>, demo: &Demo, app: &S, making: Making) -> Result<(), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    let since = Instant::now();
    let Making { story, clock, now } = making;
    demo.story.store(true, Ordering::Relaxed);
    demo.making.store(true, Ordering::Relaxed);
    let mut m = Maker {
        core,
        demo,
        app,
        story: &story,
        clock,
        now,
        kept: HashMap::new(),
        devices: HashMap::new(),
        runs: Vec::new(),
        started: None,
        world: false,
        requests: 0,
        spent: Spent::default(),
        count: Count::default(),
        missing: HashMap::new(),
    };
    let told = m.tell().await;
    let (requests, spent, count) = (m.requests, m.spent, std::mem::take(&mut m.count));
    // The clock is at the machine's time again, whatever came of it.
    drop(m);
    demo.making.store(false, Ordering::Relaxed);
    told.map_err(|e| format!("the demo's story in {}: {e}", story.folder.display()))?;
    tracing::info!("the story's entries: {count}");
    if count.waited_out > 0 {
        tracing::warn!(
            "the demo's story waited {} times for {} s in vain: something it started has no end",
            count.waited_out,
            SETTLE.as_secs()
        );
    }
    // Said and no more: some notifications are there on some dates alone.
    for (but, (place, _)) in count.stay.iter().filter(|(_, (_, found))| !found) {
        tracing::warn!("a fault in the demo's story: {place}: but: no notification was ever like {but}");
    }
    tracing::info!(
        "the demo home was made from its story in {:.1} s: {requests} requests in {:.1} s, {} times the simulated devices were put at another moment in {:.1} s, waits for what was under way {:.1} s",
        since.elapsed().as_secs_f64(),
        spent.requests.as_secs_f64(),
        spent.moves,
        spent.world.as_secs_f64(),
        spent.waits.as_secs_f64()
    );
    Ok(())
}

struct Maker<'a, S> {
    core: &'a Arc<Core>,
    demo: &'a Demo,
    app: &'a S,
    story: &'a Story,
    clock: Clock,
    /// When the demo starts.
    now: i64,
    /// What entries kept, by name, as the API answered it.
    kept: HashMap<String, Json>,
    /// The simulated devices the story named, by `sim:<id>`: a name stays
    /// the device it was first.
    devices: HashMap<String, String>,
    /// The runs the story started by a trigger, with where it says so: the
    /// home, the rule and the run.
    runs: Vec<(String, [String; 3])>,
    /// The run the entry under way has just started by a trigger.
    started: Option<[String; 3]>,
    /// Whether the simulated devices were put at a moment of the past.
    world: bool,
    requests: usize,
    spent: Spent,
    count: Count,
    /// The names of what was not made, with where it stands in the story.
    missing: HashMap<String, String>,
}

/// Where the time went: a demo that starts is not there for its visitors.
#[derive(Default, Clone, Copy)]
struct Spent {
    requests: Duration,
    world: Duration,
    moves: usize,
    waits: Duration,
}

/// What became of the story's entries.
#[derive(Default)]
struct Count {
    sent: usize,
    /// Left out with their moment: by `on`, by `months`, and as its time has
    /// not come.
    by_day: usize,
    by_month: usize,
    by_time: usize,
    /// Refused, or using what was, and optional: where they stand.
    passed_over: Vec<String>,
    /// How often the story went on before what was under way had ended,
    /// [`SETTLE`] later: a fault of the story or of the maker, each time.
    waited_out: usize,
    /// The notifications that are to stay open, as the story names them: the
    /// entry that does so first, and whether one was ever like it.
    stay: BTreeMap<String, (String, bool)>,
}

impl std::fmt::Display for Count {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} sent; left out {} by \"on\", {} by \"months\", {} as their time has not come; {} passed over",
            self.sent,
            self.by_day,
            self.by_month,
            self.by_time,
            self.passed_over.len()
        )?;
        for (i, p) in self.passed_over.iter().enumerate() {
            write!(f, "{}{p}", if i == 0 { ": " } else { "; " })?;
        }
        Ok(())
    }
}

/// Who asks, and for which home, within a moment: ids.
#[derive(Clone, Default)]
struct Asker {
    who: Option<String>,
    home: Option<String>,
}

/// Why a request came to nothing.
enum Failed {
    /// The API refused it: passed over when the entry is `optional`.
    Refused(String),
    /// It could not be asked.
    Wrong(String),
}

impl Failed {
    fn text(self) -> String {
        match self {
            Failed::Refused(e) | Failed::Wrong(e) => e,
        }
    }
}

impl From<String> for Failed {
    fn from(e: String) -> Failed {
        Failed::Wrong(e)
    }
}

impl<S> Maker<'_, S>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    async fn tell(&mut self) -> Result<(), String> {
        let story = self.story;
        let person = self.first_run().await?;
        let first: usize = story.moments.iter().take_while(|m| m.at == At::First).count();
        let (before, after) = story.moments.split_at(first);
        for m in before {
            self.moment(m).await?;
        }
        self.simulation().await?;
        let zone = &story.time_zone;
        days::install(self.core, FIRST_HOME, &story.no_school, zone.local_day(self.now))?;
        for (n, m) in after.iter().enumerate() {
            self.moment(m).await?;
            if n % FLUSH_EVERY == FLUSH_EVERY - 1 {
                self.core.flush(false).await;
            }
        }
        self.advance(self.now).await;
        self.settle().await;
        self.runs_ended()?;
        let mut put = false;
        if self.world || self.clock.end != 0 {
            self.put_world((self.clock.end != 0).then_some(self.now)).await?;
            put = true;
        }
        self.counted_out().await;
        if let Some(c) = &story.catalogue {
            self.core.market.show(c.clone()).await?;
        }
        let names = self.kept.clone();
        let told = past::Told {
            doc: story.past.as_ref(),
            folder: &story.folder,
            names: &names,
            devices: &self.devices_by_id(),
            now: self.now,
            houses: past::Houses::default(),
        };
        let left = match put {
            true => past::left(self.core, &told).await?,
            false => Vec::new(),
        };
        if !left.is_empty() {
            world(self.core, (self.clock.end != 0).then_some(self.now), &left).await?;
            self.settle().await;
        }
        past::write(self.core, &told).await?;
        self.finish(&person).await
    }

    /// The story is told: the clock goes to its end, everything that sleeps
    /// until a time looks at it anew, and only the visitors' people are left.
    async fn finish(&mut self, person: &str) -> Result<(), String> {
        let homes: Vec<String> = {
            let m = lock(&self.core.model);
            m.places
                .values()
                .filter(|p| m.is_home(&p.id))
                .map(|p| p.id.clone())
                .collect()
        };
        self.clock.to(i64::MAX);
        // Still held: what fell due on the way starts nothing.
        crate::automation::tick(self.core);
        self.core.time_changed(&homes);
        self.demo.making.store(false, Ordering::Relaxed);
        for home in &homes {
            // What the rules know of the home from now on, no longer held.
            crate::automation::pause(self.core, home, false, "");
            let asker = Asker {
                who: Some(person.to_owned()),
                home: Some(home.clone()),
            };
            if let Err(Failed::Refused(e) | Failed::Wrong(e)) =
                self.request("POST", "/hunches/look", None, &asker, &[]).await
            {
                // The hunches' own task looks as well, now that the clock is right.
                tracing::debug!("the hunches of {home} were not looked for: {e}");
            }
        }
        let mut visitors = Vec::new();
        for v in &self.story.visitors {
            let id = self.id(v)?;
            let_in(self.core, self.demo, &id)?;
            visitors.push(id);
        }
        only(self.core, self.demo, &visitors);
        let mut kept = Kept {
            visitors,
            acted: std::mem::take(&mut lock(&self.demo.kept).acted),
            opened: now_ms(),
            ..Kept::default()
        };
        kept.rest_after_s = self
            .story
            .rest
            .as_ref()
            .map_or(story::REST_AFTER_S, |r| r.after_s);
        if let Some(r) = &self.story.rest {
            for (home, scene) in &r.scenes {
                kept.rest.push((self.home(home)?, scene.clone()));
            }
        }
        folder::keep(self.core, &kept).await?;
        *lock(&self.demo.kept) = kept;
        // What chat still holds is written: a start reads the rest as undone.
        crate::chat::idle::tick(self.core).await;
        crate::automation::save_state(self.core).await;
        self.core.flush(false).await;
        mark(self.core, person).await
    }

    // -------------------------------------------------------------- the beginning

    /// The first run, as anyone's: the home, its place and time, its first
    /// person. The password is made here and kept nowhere.
    async fn first_run(&mut self) -> Result<String, String> {
        let mut body = self.story.first_run.clone();
        let password = ids::secret(43);
        body["person"]["password"] = json!(&password);
        let session = self
            .request(
                "POST",
                "/system/setup",
                Some(body),
                &Asker::default(),
                &[password],
            )
            .await
            .map_err(|e| format!("{}: first_run: {}", story::FILE, e.text()))?;
        let person = session["person"].clone();
        let id = person["id"]
            .as_str()
            .ok_or("the first run named no person")?
            .to_owned();
        super::adopt(self.core, self.demo, &id).await?;
        self.kept.insert(self.story.first_person.clone(), person);
        let home = json!({ "id": FIRST_HOME, "name": self.story.first_run["home_name"] });
        self.kept.insert(story::HOME.to_owned(), home);
        Ok(id)
    }

    /// The simulated devices of the story: the module's home file and the
    /// pictures of its cameras are put in its folder before it starts, and
    /// every device is there before the story goes on.
    async fn simulation(&mut self) -> Result<(), String> {
        let Some(file) = &self.story.simulation else {
            return Ok(());
        };
        let dir = self.core.cfg.data_dir.join("modules").join(MODULE);
        let failed = |e: std::io::Error| format!("the simulated devices: {}: {e}", dir.display());
        std::fs::create_dir_all(&dir).map_err(failed)?;
        let devices = std::fs::read_to_string(file).map_err(failed)?;
        let devices = lived_in(&devices, self.now).map_err(|e| format!("{}: {e}", file.display()))?;
        std::fs::write(dir.join("home.yaml"), devices).map_err(failed)?;
        let cameras = self.story.folder.join("pictures").join("cameras");
        if cameras.is_dir() {
            let to = dir.join("cameras");
            std::fs::create_dir_all(&to).map_err(failed)?;
            for e in std::fs::read_dir(&cameras).map_err(failed)?.flatten() {
                if e.path().is_file() {
                    std::fs::copy(e.path(), to.join(e.file_name())).map_err(failed)?;
                }
            }
        }
        let path = format!("/modules/{MODULE}");
        self.request(
            "PATCH",
            &path,
            Some(json!({ "enabled": true })),
            &Asker::default(),
            &[],
        )
        .await
        .map_err(Failed::text)?;
        // Its first snapshot, every device of its file, is read before it runs.
        wait("the simulated module did not start", MODULE_WAIT, || {
            self.core.host.is_running(MODULE)
        })
        .await?;
        let health = self
            .request("GET", &path, None, &Asker::default(), &[])
            .await
            .map_err(Failed::text)?;
        let there = lock(&self.core.model)
            .devices
            .values()
            .filter(|d| d.module == MODULE)
            .count();
        if there == 0 {
            return Err(format!(
                "{}: the simulated module lists no device: {}",
                file.display(),
                health["health"]
            ));
        }
        Ok(())
    }

    // -------------------------------------------------------------- the time

    /// Goes to `t`, when everything before it has come to its end: a run
    /// that waits for a time in between goes on at that time.
    async fn advance(&mut self, t: i64) {
        for step in 0..=STEPS {
            self.settle().await;
            let next = crate::automation::runs_wake(self.core).filter(|n| *n <= t);
            match next {
                Some(n) if step < STEPS => self.jump(n).await,
                Some(_) => tracing::warn!(
                    "the demo's story goes on while a run still waits, after {STEPS} times it waited for"
                ),
                None => break,
            }
        }
        if t > now_ms() {
            self.jump(t).await;
        }
    }

    /// Sets the clock forward to `t`: who sleeps until a time looks at it
    /// again, also when a run's wait ends on the way.
    async fn jump(&self, t: i64) {
        self.clock.to(t);
        crate::automation::tick(self.core);
        self.core.helpers_wake.notify_one();
        self.core.lists_wake.notify_one();
        self.core.calendars_wake.notify_one();
        self.core.presence_wake.notify_one();
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }

    /// Waits until nothing is under way: the clock jumps over no command, no
    /// message and no run between its steps.
    async fn settle(&mut self) {
        let since = Instant::now();
        let core = self.core;
        let mut quiet = 0;
        loop {
            // Work handed to other tasks is seen once they ran.
            tokio::task::yield_now().await;
            let commands = lock(&core.ops).next_deadline().is_some();
            let chat = lock(&core.model)
                .chat
                .homes
                .values()
                .filter_map(|h| h.live.as_ref())
                .any(|l| l.queue.busy());
            let runs = crate::automation::busy(core);
            let people = crate::presence::due(core);
            if !commands && !chat && runs.is_empty() && !people {
                quiet += 1;
                if quiet > 3 {
                    self.spent.waits += since.elapsed();
                    return;
                }
                continue;
            }
            quiet = 0;
            if since.elapsed() > SETTLE {
                self.count.waited_out += 1;
                self.spent.waits += since.elapsed();
                tracing::warn!(
                    "the demo's story goes on without an end of: {}",
                    [
                        (commands, "a command"),
                        (chat, "a message of chat"),
                        (people, "who is at home")
                    ]
                    .iter()
                    .filter(|(on, _)| *on)
                    .map(|(_, what)| (*what).to_owned())
                    .chain(runs)
                    .collect::<Vec<_>>()
                    .join("; ")
                );
                let open = lock(&core.ops).overdue(i64::MAX);
                for id in open {
                    crate::commands::finish(core, &id, "unknown", Some("no answer".into()), None);
                }
                return;
            }
            // A command's own limit, which nobody else watches yet.
            let late = lock(&core.ops).overdue(now_ms());
            for id in late {
                crate::commands::finish(
                    core,
                    &id,
                    "unknown",
                    Some("no answer before the deadline".into()),
                    None,
                );
            }
            crate::automation::tick(core);
            tokio::time::sleep(ASK_EVERY).await;
        }
    }

    // -------------------------------------------------------------- a moment

    async fn moment(&mut self, m: &Moment) -> Result<(), String> {
        let zone = &self.story.time_zone;
        let t = m.instant(zone, self.now);
        let day = zone.local_day(t);
        let months = m.months.is_none_or(|(from, to)| {
            let (_, month, _) = homesm_base::time::civil_from_days(day);
            when::within(&from, &to, &month)
        });
        // A moment is left out for the first of these that keeps it out.
        let why = if !m.on.iter().all(|on| days::on(self.core, FIRST_HOME, on, day)) {
            Some(&mut self.count.by_day)
        } else if !months {
            Some(&mut self.count.by_month)
        } else if t > self.now {
            Some(&mut self.count.by_time)
        } else {
            None
        };
        if let Some(n) = why {
            *n += m.entries.len();
            for e in &m.entries {
                for k in e.names().1 {
                    self.missing.insert(k.to_owned(), m.place.clone());
                }
            }
            return Ok(());
        }
        let at = |e: String| format!("{}: {e}", m.place);
        if m.world {
            self.world_at(t).await.map_err(at)?;
        } else {
            self.advance(t).await;
        }
        let mut by = Asker::default();
        if let Some(w) = &m.who {
            by.who = Some(self.person(w).map_err(at)?);
        }
        if let Some(h) = &m.home {
            by.home = Some(self.home(h).map_err(at)?);
        }
        for (i, e) in m.entries.iter().enumerate() {
            let place = format!("{}, entry {}", m.place, i + 1);
            let (used, kept) = e.names();
            // What an entry that was passed over kept is missing: what uses
            // it is passed over with it.
            let missing = used
                .iter()
                .filter(|n| !self.kept.contains_key(**n) && !kept.contains(n))
                .find_map(|n| self.missing.get(*n).map(|p| (*n, p)));
            let done = match missing {
                Some((n, p)) if e.optional => Err(Failed::Refused(format!(
                    "it uses {{{n}}}, and {p} was passed over or left out"
                ))),
                _ => self.entry(e, by.clone(), t, &place).await,
            };
            match done {
                Ok(()) => {
                    self.count.sent += 1;
                    if let Some(r) = self.started.take() {
                        self.runs.push((place, r));
                    }
                }
                Err(Failed::Refused(why)) if e.optional => {
                    tracing::info!("passed over in the demo's story: {place}: {why}");
                    for k in kept {
                        self.missing.insert(k.to_owned(), place.clone());
                    }
                    self.count.passed_over.push(place);
                }
                Err(Failed::Refused(e) | Failed::Wrong(e)) => return Err(format!("{place}: {e}")),
            }
        }
        Ok(())
    }

    async fn entry(&mut self, e: &Entry, mut by: Asker, t: i64, place: &str) -> Result<(), Failed> {
        if let Some(w) = &e.who {
            by.who = Some(self.person(w)?);
        }
        if let Some(h) = &e.home {
            by.home = Some(self.home(h)?);
        }
        for name in e.devices() {
            self.find(&name).await?;
        }
        match &e.what {
            What::Request(r) => self.asked(r, &by).await,
            What::Chat(c) => self.chat(c, &by, t).await,
            What::Move(m) => self.move_devices(m, &by).await,
            What::Run(r) => self.run(r, &by).await,
            What::Read(r) => self.read_notifications(r, &by, place).await,
        }
    }

    async fn asked(&mut self, r: &Asked, by: &Asker) -> Result<(), Failed> {
        let mut secrets = Vec::new();
        let path = self.path(&r.path)?;
        let body = if let Some(b) = &r.body {
            let mut b = self.fill(b, &mut secrets)?;
            // Whoever is given a sign-in gets a password no one knows.
            if r.path.starts_with("/people") && b.get("user").is_some() && b.get("password").is_none() {
                let password = ids::secret(43);
                b["password"] = json!(&password);
                secrets.push(password);
            }
            Some(("application/json".to_owned(), b.to_string().into_bytes()))
        } else if let Some(f) = &r.file {
            Some((content_type(f).to_owned(), self.file(f)?))
        } else if let Some(form) = &r.form {
            Some(self.form(form)?)
        } else {
            None
        };
        let answer = self.send(&r.method, &path, body, by, &secrets).await?;
        let Some(keep) = &r.keep else {
            return Ok(());
        };
        let answer = match &r.pick {
            None => answer,
            Some(want) => {
                let want = self.fill(&Json::Object(want.clone()), &mut secrets)?;
                picked(answer, &want).ok_or_else(|| {
                    Failed::Refused(format!(
                        "{} {}: its answer holds nothing with {want}",
                        r.method, r.path
                    ))
                })?
            }
        };
        if answer.is_null() {
            return Err(Failed::Wrong(format!(
                "{} {} answers nothing to keep as {keep:?}",
                r.method, r.path
            )));
        }
        self.kept.insert(keep.clone(), answer);
        Ok(())
    }

    /// A file of the story.
    fn file(&self, name: &str) -> Result<Vec<u8>, String> {
        let path = story::inside(&self.story.folder, name)?;
        std::fs::read(&path).map_err(|e| format!("{name} cannot be read: {e}"))
    }

    /// A multipart body: each field a file of the story.
    fn form(&self, fields: &BTreeMap<String, String>) -> Result<(String, Vec<u8>), String> {
        let boundary = format!("homesm-{}", ids::random(24));
        let mut body = Vec::new();
        for (field, name) in fields {
            let file = name.rsplit('/').next().unwrap_or(name);
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{file}\"\r\nContent-Type: {}\r\n\r\n",
                    content_type(name)
                )
                .as_bytes(),
            );
            body.extend_from_slice(&self.file(name)?);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        Ok((format!("multipart/form-data; boundary={boundary}"), body))
    }

    /// Goes to `t`, with the simulated devices as they were then: who is at
    /// home, which doors stand open, what draws power. Someone's leaving
    /// counts at once, not after the time a home waits for it.
    async fn world_at(&mut self, t: i64) -> Result<(), String> {
        self.advance(t).await;
        self.put_world(Some(t)).await?;
        self.counted_out().await;
        Ok(())
    }

    /// Waits until the homes know who is out: first the people, then the
    /// home they left empty.
    async fn counted_out(&mut self) {
        for _ in 0..2 {
            self.settle().await;
            crate::presence::past::count_out(self.core);
        }
        self.settle().await;
    }

    /// Puts the simulated devices at a moment, or back at the machine's
    /// time. The module answers once it reported every value that differs.
    async fn put_world(&mut self, t: Option<i64>) -> Result<(), String> {
        let since = Instant::now();
        world(self.core, t, &[]).await?;
        self.spent.world += since.elapsed();
        self.spent.moves += 1;
        self.world = t.is_some();
        Ok(())
    }

    /// Starts a rule as its trigger would have, and goes on once its run
    /// ended or waits for a time or a person.
    async fn triggered(
        &mut self,
        r: &Run,
        trigger: &str,
        facts: &Map<String, Json>,
        by: &Asker,
    ) -> Result<(), Failed> {
        let rule = r.document.trim_start_matches("rules/");
        let home = by.home.clone().unwrap_or_else(|| FIRST_HOME.to_owned());
        let facts = self.fill(&Json::Object(facts.clone()), &mut Vec::new())?;
        let facts = facts.as_object().cloned().unwrap_or_default();
        let run = match crate::automation::fire_told(self.core, &home, rule, trigger, &facts) {
            Ok(_) if r.ends_at_condition => {
                return Err(Failed::Refused(format!(
                    "{}: its condition held, and \"ends\" says it would not",
                    r.document
                )));
            }
            Ok(run) => run,
            Err(homesm_rules::NotStarted::LeftOut(_)) if r.ends_at_condition => return Ok(()),
            Err(homesm_rules::NotStarted::LeftOut(e)) => {
                return Err(Failed::Refused(format!("{} did not start: {e}", r.document)));
            }
            Err(homesm_rules::NotStarted::Wrong(e)) => return Err(Failed::Wrong(e)),
        };
        self.settle().await;
        let run = [home, rule.to_owned(), run];
        self.ended_well(&run).map_err(Failed::Refused)?;
        self.started = Some(run);
        Ok(())
    }

    /// Says what went wrong in a run that ended with a fault.
    fn ended_well(&self, [home, rule, run]: &[String; 3]) -> Result<(), String> {
        match crate::automation::run_result(self.core, home, rule, run) {
            Some((result, notes)) if result == "error" || result == "finished_with_problems" => Err(format!(
                "rules/{rule}: its run ended with a fault{}",
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(": {notes}")
                }
            )),
            _ => Ok(()),
        }
    }

    /// The runs that went on after their moment ended well too.
    fn runs_ended(&self) -> Result<(), String> {
        for (place, run) in &self.runs {
            self.ended_well(run).map_err(|e| format!("{place}: {e}"))?;
        }
        Ok(())
    }

    async fn run(&mut self, r: &Run, by: &Asker) -> Result<(), Failed> {
        if let Some((trigger, facts)) = &r.trigger {
            return self.triggered(r, trigger, facts, by).await;
        }
        let body = match &r.args {
            Some(a) => Some(json!({ "args": self.fill(a, &mut Vec::new())? })),
            None => None,
        };
        self.request("POST", &format!("/automation/{}/run", r.document), body, by, &[])
            .await?;
        Ok(())
    }

    /// Simulated devices go to another home of the installation, each into
    /// its room there.
    async fn move_devices(&mut self, m: &Move, by: &Asker) -> Result<(), Failed> {
        let home = self.home(&m.home)?;
        for (room, list) in &m.rooms {
            let place = if room.is_empty() {
                None
            } else {
                let model = lock(&self.core.model);
                let found = model
                    .places
                    .values()
                    .find(|p| p.name == *room && model.place_home(&p.id) == Some(home.as_str()))
                    .map(|p| p.id.clone());
                Some(found.ok_or_else(|| format!("move: the home {} has no room named {room:?}", m.home))?)
            };
            for id in list {
                let name = format!("{MODULE}:{id}");
                let did = self.find(&name).await?;
                let mut body = json!({ "home": home });
                if let Some(p) = &place {
                    body["place"] = json!(p);
                }
                self.request("PATCH", &format!("/devices/{did}"), Some(body), by, &[])
                    .await?;
            }
        }
        Ok(())
    }

    /// Someone reads their notifications as on the app's own page, of every
    /// home they may open: each that is open is dismissed, the oldest first,
    /// but for those that stay.
    async fn read_notifications(&mut self, r: &Read, by: &Asker, place: &str) -> Result<(), Failed> {
        let mut stay = Vec::with_capacity(r.but.len());
        for b in &r.but {
            stay.push(self.fill(&Json::Object(b.clone()), &mut Vec::new())?);
        }
        let all = self.request("GET", "/notifications", None, by, &[]).await?;
        for (named, b) in r.but.iter().zip(&stay) {
            let found = all.as_array().is_some_and(|l| l.iter().any(|n| fits(n, b)));
            let known = self
                .count
                .stay
                .entry(Json::Object(named.clone()).to_string())
                .or_insert_with(|| (place.to_owned(), false));
            known.1 |= found;
        }
        let open: Vec<&str> = all
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter(|n| n.get("answered").is_none() && !stay.iter().any(|b| fits(n, b)))
            .filter_map(|n| n["id"].as_str())
            .collect();
        for id in open {
            if self.requests >= story::MAX_REQUESTS {
                return Err(Failed::Wrong(format!(
                    "read: the story has sent {} requests, {} at most",
                    self.requests,
                    story::MAX_REQUESTS
                )));
            }
            self.request(
                "POST",
                &format!("/notifications/{id}/answer"),
                Some(json!({})),
                by,
                &[],
            )
            .await?;
        }
        Ok(())
    }

    // -------------------------------------------------------------- chat

    async fn chat(&mut self, c: &Chat, by: &Asker, t: i64) -> Result<(), Failed> {
        let cv = self.text(&c.conversation)?;
        let mut at = t;
        // The places of the messages said here, in their order, and the ids.
        let mut said: Vec<(i64, String)> = Vec::new();
        let mut last_who: Option<String> = None;
        for (i, line) in c.lines.iter().enumerate() {
            let placed = |f: Failed| match f {
                Failed::Refused(e) => Failed::Refused(format!("line {}: {e}", i + 1)),
                Failed::Wrong(e) => Failed::Wrong(format!("line {}: {e}", i + 1)),
            };
            // The first line comes at the moment itself.
            let after = match line {
                Line::Say(s) => s.after,
                Line::Home { after, .. } | Line::Answer { after, .. } | Line::Read { after, .. } => *after,
            };
            at += (after.unwrap_or(if i == 0 { 0.0 } else { 1.0 }) * MINUTE as f64) as i64;
            self.advance(at.min(self.now)).await;
            let done = match line {
                Line::Say(s) => {
                    let r = self.say(&cv, s, by, &said).await;
                    if let Ok(m) = &r {
                        said.push(m.clone());
                        last_who = Some(s.who.clone());
                    }
                    r.map(|_| ())
                }
                Line::Home { keep, more, .. } => {
                    let who = last_who
                        .clone()
                        .unwrap_or_else(|| self.story.first_person.clone());
                    let after = said.last().map_or(0, |(p, _)| *p);
                    match self.home_said(&cv, &who, by, after).await {
                        Ok(m) => {
                            let place = m["place"].as_i64().unwrap_or(0);
                            let id = m["id"].as_str().unwrap_or_default().to_owned();
                            said.push((place, id.clone()));
                            if let Some(k) = keep {
                                self.kept.insert(k.clone(), m);
                            }
                            self.under(&cv, &id, &who, more, by).await
                        }
                        Err(e) => Err(e),
                    }
                }
                Line::Answer { who, button, .. } => self.press(&cv, who, button, by).await,
                Line::Read { who, .. } => self.read(&cv, who, by).await,
            };
            done.map_err(placed)?;
        }
        Ok(())
    }

    /// What a line links, as a part of its message. An event that is not
    /// there, or that its writer does not see, is left out: the story is
    /// told on every day of the year, and some have no swimming.
    async fn link(&mut self, l: &Link, by: &Asker) -> Result<Option<Json>, Failed> {
        Ok(match l {
            Link::List(l) => Some(json!({ "kind": "ref", "to": "list", "id": self.text(l)? })),
            Link::Place(p) => Some(json!({ "kind": "ref", "to": "place", "id": self.text(p)? })),
            Link::Document(d) => {
                story::document(d).map(|(kind, id)| json!({ "kind": "ref", "to": kind.as_str(), "id": id }))
            }
            Link::Device { device, part } => {
                let mut p = json!({ "kind": "ref", "to": "device", "id": self.text(device)? });
                if let Some(x) = part {
                    p["part"] = json!(x);
                }
                Some(p)
            }
            Link::Event { event, calendar, day } => {
                let calendar = self.text(calendar)?;
                let far = if day.is_some() { DAY } else { AHEAD };
                let day = day.as_deref().unwrap_or("@day:+0");
                let from = self.text(&format!("{} 00:00", day.replacen("@day:", "@at:", 1)))?;
                let to = parse_rfc3339(&from)
                    .map(|t| format_rfc3339(t + far))
                    .ok_or_else(|| format!("{day:?} is no day"))?;
                let path = format!("/calendar/items?from={from}&to={to}&calendars={calendar}");
                let got = self.send("GET", &path, None, by, &[]).await?;
                // One that began before the day is not on it.
                let date = self.text(day)?;
                let mut all = got["items"].as_array().into_iter().flatten();
                let Some(x) = all.find(|x| {
                    let starts = x["starts"].as_str().unwrap_or_default();
                    x["title"] == json!(event) && starts >= from.as_str().min(date.as_str())
                }) else {
                    tracing::info!(
                        "passed over in the demo's story: a link to {event:?}, not there from {date} on"
                    );
                    return Ok(None);
                };
                let mut p = json!({ "kind": "ref", "to": "event", "id": x["event"], "calendar": calendar });
                if x["occurrence"] != x["event"] {
                    p["occurrence"] = x["occurrence"].clone();
                }
                Some(p)
            }
        })
    }

    /// A line someone says; its place and its id.
    async fn say(
        &mut self,
        cv: &str,
        s: &Say,
        by: &Asker,
        said: &[(i64, String)],
    ) -> Result<(i64, String), Failed> {
        let asker = self.as_person(&s.who, by)?;
        let mut parts = self.parts(&s.text)?;
        for l in &s.links {
            parts.extend(self.link(l, &asker).await?);
        }
        let mut body = json!({ "client_id": key(), "parts": parts });
        match &s.reply {
            None => {}
            Some(Reply::Kept(k)) => body["reply_to"] = json!(self.text(k)?),
            Some(Reply::Back(n)) => {
                let to = said.len().checked_sub(*n).and_then(|i| said.get(i));
                let (_, id) = to
                    .ok_or_else(|| format!("reply: only {} messages were said here before it", said.len()))?;
                body["reply_to"] = json!(id);
            }
        }
        if let Some(p) = &s.picture {
            let small = s.small.clone().unwrap_or_else(|| story::small_of(p));
            let form = self.form(&BTreeMap::from([
                ("picture".to_owned(), p.clone()),
                ("small".to_owned(), small),
            ]))?;
            let up = self
                .send("POST", "/chat/pictures", Some(form), &asker, &[])
                .await?;
            body["picture"] = up["id"].clone();
        }
        let path = format!("/chat/conversations/{cv}/messages");
        let m = self.request("POST", &path, Some(body), &asker, &[]).await?;
        let m = m["message"].clone();
        let place = m["place"].as_i64().unwrap_or(0);
        let id = m["id"].as_str().unwrap_or_default().to_owned();
        if let Some(k) = &s.keep {
            self.kept.insert(k.clone(), m);
        }
        self.under(cv, &id, &s.who, &s.more, by).await?;
        Ok((place, id))
    }

    /// What is put under a message: reactions, a pin, who has read it.
    async fn under(
        &mut self,
        cv: &str,
        id: &str,
        writer: &str,
        more: &Under,
        by: &Asker,
    ) -> Result<(), Failed> {
        let at = format!("/chat/conversations/{cv}/messages/{id}");
        for (who, emoji) in &more.react {
            let asker = self.as_person(who, by)?;
            self.request(
                "PUT",
                &format!("{at}/reactions"),
                Some(json!({ "emoji": emoji })),
                &asker,
                &[],
            )
            .await?;
        }
        if let Some(p) = &more.pin {
            let asker = self.as_person(writer, by)?;
            let body = match p {
                Json::String(until) => json!({ "until": self.text(until)? }),
                _ => json!({}),
            };
            self.request("PUT", &format!("{at}/pin"), Some(body), &asker, &[])
                .await?;
        }
        if !more.read.is_empty() {
            self.read(cv, &more.read, by).await?;
        }
        Ok(())
    }

    /// People have read all there is in a conversation.
    async fn read(&mut self, cv: &str, who: &[String], by: &Asker) -> Result<(), Failed> {
        for w in who {
            let asker = self.as_person(w, by)?;
            let page = self.newest(cv, &asker, 1).await?;
            let body = json!({ "seq": page["conversation"]["seq"], "epoch": page["epoch"] });
            self.request(
                "POST",
                &format!("/chat/conversations/{cv}/read"),
                Some(body),
                &asker,
                &[],
            )
            .await?;
        }
        Ok(())
    }

    async fn newest(&mut self, cv: &str, asker: &Asker, n: u32) -> Result<Json, Failed> {
        let path = format!("/chat/conversations/{cv}/messages?limit={n}");
        self.request("GET", &path, None, asker, &[]).await
    }

    /// The home's first message after the one at the place `after`, waited
    /// for: a rule that listened there writes it.
    async fn home_said(&mut self, cv: &str, who: &str, by: &Asker, after: i64) -> Result<Json, Failed> {
        let asker = self.as_person(who, by)?;
        let since = Instant::now();
        loop {
            self.settle().await;
            let page = self.newest(cv, &asker, 20).await?;
            let found = page["messages"].as_array().and_then(|l| {
                l.iter().find(|m| {
                    m["author"]["kind"] == "home"
                        && m["kind"] != "system"
                        && m["place"].as_i64().is_some_and(|p| p > after)
                })
            });
            if let Some(m) = found {
                return Ok(m.clone());
            }
            if since.elapsed() > ANSWER {
                return Err(Failed::Refused(
                    "wait: the home said nothing: no rule that listens there heard the words before it, or it answers elsewhere".into(),
                ));
            }
            tokio::time::sleep(ASK_EVERY).await;
        }
    }

    /// Someone presses a button of the home's newest message that has any:
    /// by the button's id, or by its words.
    async fn press(&mut self, cv: &str, who: &str, button: &str, by: &Asker) -> Result<(), Failed> {
        let asker = self.as_person(who, by)?;
        self.settle().await;
        let page = self.newest(cv, &asker, 50).await?;
        let list = page["messages"].as_array().cloned().unwrap_or_default();
        let message = list
            .iter()
            .rev()
            .find(|m| m["buttons"].as_array().is_some_and(|b| !b.is_empty()))
            .ok_or_else(|| Failed::Refused("answer: no message of the home has buttons there now".into()))?;
        let buttons = message["buttons"].as_array().cloned().unwrap_or_default();
        let found = buttons
            .iter()
            .find(|b| b["id"] == button || b["label"] == button)
            .and_then(|b| b["id"].as_str());
        let Some(b) = found else {
            let has: Vec<&str> = buttons.iter().filter_map(|b| b["id"].as_str()).collect();
            return Err(Failed::Refused(format!(
                "answer: the message has no button {button:?}, but: {}",
                has.join(", ")
            )));
        };
        let id = message["id"].as_str().unwrap_or_default();
        self.request(
            "POST",
            &format!("/chat/conversations/{cv}/messages/{id}/answer"),
            Some(json!({ "button": b })),
            &asker,
            &[],
        )
        .await?;
        Ok(())
    }

    /// A line's words as the parts of a message: `@{mia}` mentions someone,
    /// `@home` the home and `@everyone` everyone; an address is a link.
    fn parts(&self, text: &str) -> Result<Vec<Json>, String> {
        let mut out: Vec<Json> = Vec::new();
        let mut words = String::new();
        let flush = |words: &mut String, out: &mut Vec<Json>| {
            if !words.is_empty() {
                out.push(json!({ "kind": "text", "text": std::mem::take(words) }));
            }
        };
        for p in story::pieces(text) {
            match p {
                Piece::Name(n) => {
                    let id = self.plain(n)?;
                    if words.ends_with('@') {
                        words.pop();
                        flush(&mut words, &mut out);
                        let kind = if id.starts_with("g_") { "group" } else { "person" };
                        out.push(json!({ "kind": kind, kind: id }));
                    } else {
                        words.push_str(&id);
                    }
                }
                Piece::Text(t) => {
                    let mut rest = t;
                    while let Some((before, kind, after)) = first_special(rest) {
                        words.push_str(before);
                        flush(&mut words, &mut out);
                        out.push(match kind {
                            Special::Home => json!({ "kind": "home" }),
                            Special::Everyone => json!({ "kind": "everyone" }),
                            Special::Link(url) => json!({ "kind": "link", "url": url }),
                        });
                        rest = after;
                    }
                    words.push_str(rest);
                }
            }
        }
        flush(&mut words, &mut out);
        Ok(out)
    }

    // -------------------------------------------------------------- names

    /// What a name stands for: `shop` the id of what was kept, `shop.a.b` a
    /// field of it (a number the place in a list), `sim:<id>` a device.
    fn value(&self, name: &str) -> Result<Json, String> {
        if story::device_name(name) {
            return self
                .devices
                .get(name)
                .map(|d| json!(d))
                .ok_or_else(|| format!("no device is {name}"));
        }
        let (first, rest) = name.split_once('.').map_or((name, None), |(a, b)| (a, Some(b)));
        let kept = self.kept.get(first).ok_or_else(|| {
            format!("nothing is kept as {{{first}}}: its entry was passed over or left out")
        })?;
        let Some(rest) = rest else {
            return match kept {
                Json::String(s) => Ok(json!(s)),
                _ => kept.get("id").filter(|i| i.is_string()).cloned().ok_or_else(|| {
                    format!(
                        "{{{first}}}: what is kept has no id; name a field of it, one of: {}",
                        fields(kept)
                    )
                }),
            };
        };
        let mut v = kept;
        for f in rest.split('.') {
            let next = match v {
                Json::Array(a) => f.parse::<usize>().ok().and_then(|i| a.get(i)),
                v => v.get(f),
            };
            v = next.ok_or_else(|| format!("{{{name}}}: there is no {f:?}, but: {}", fields(v)))?;
        }
        Ok(v.clone())
    }

    /// What a name stands for as words of a text.
    fn plain(&self, name: &str) -> Result<String, String> {
        match self.value(name)? {
            Json::String(s) => Ok(s),
            v @ (Json::Number(_) | Json::Bool(_)) => Ok(v.to_string()),
            _ => Err(format!("{{{name}}} is a list or an object, no text")),
        }
    }

    /// The id a name of a person or a home stands for: written `mark`,
    /// `{mark}` or `{home.id}`.
    fn id(&self, name: &str) -> Result<String, String> {
        if name.contains('{') {
            self.text(name)
        } else {
            self.plain(name)
        }
    }

    fn person(&self, name: &str) -> Result<String, String> {
        let id = self.id(name)?;
        let_in(self.core, self.demo, &id).map_err(|_| format!("as: {name:?} is no person of the home"))?;
        Ok(id)
    }

    fn as_person(&self, name: &str, by: &Asker) -> Result<Asker, String> {
        Ok(Asker {
            who: Some(self.person(name)?),
            home: by.home.clone(),
        })
    }

    fn home(&self, name: &str) -> Result<String, String> {
        let id = if name.starts_with("p_") {
            name.to_owned()
        } else {
            self.id(name)?
        };
        if lock(&self.core.model).is_home(&id) {
            Ok(id)
        } else {
            Err(format!("home: {name:?} is no home of the story"))
        }
    }

    /// The core's id of a device the story names, kept from the first time:
    /// one that has just joined is waited for.
    async fn find(&mut self, name: &str) -> Result<String, String> {
        if let Some(d) = self.devices.get(name) {
            return Ok(d.clone());
        }
        let (module, id) = name.split_once(':').unwrap_or((MODULE, name));
        let look = || {
            if module == MODULE {
                device(self.core, id)
            } else {
                lock(&self.core.model).device_id_for(module, id).cloned()
            }
        };
        let since = Instant::now();
        let found = loop {
            if let Some(d) = look() {
                break d;
            }
            if since.elapsed() > ANSWER {
                return Err(format!("no device is {name}: the simulation has none of this id"));
            }
            tokio::time::sleep(ASK_EVERY).await;
        };
        self.devices.insert(name.to_owned(), found.clone());
        Ok(found)
    }

    /// The simulated devices by the simulation's own ids: those the story
    /// named, which stay what they were, and all the others.
    fn devices_by_id(&self) -> HashMap<String, String> {
        let mut out: HashMap<String, String> = lock(&self.core.model)
            .devices
            .values()
            .filter(|d| d.module == MODULE)
            .map(|d| (d.module_device.clone(), d.id.clone()))
            .collect();
        for (name, id) in &self.devices {
            if let Some(sim) = name.strip_prefix("sim:") {
                out.insert(sim.to_owned(), id.clone());
            }
        }
        out
    }

    /// A text with its names replaced.
    fn text(&self, s: &str) -> Result<String, String> {
        if story::device_name(s) {
            return self.plain(s);
        }
        if let Some(r) = when::written(s, &self.story.time_zone, self.now) {
            return r;
        }
        let mut out = String::new();
        for p in story::pieces(s) {
            match p {
                Piece::Text(t) => out.push_str(t),
                Piece::Name(n) => out.push_str(&self.plain(n)?),
            }
        }
        Ok(out)
    }

    /// A body with everything a story may write in it: names in values and
    /// as whole keys, days and instants, a key and a secret made here.
    fn fill(&self, v: &Json, secrets: &mut Vec<String>) -> Result<Json, String> {
        Ok(match v {
            Json::String(s) if s == "@key" => json!(key()),
            Json::String(s) if s == "@secret" => {
                let secret = ids::secret(43);
                secrets.push(secret.clone());
                json!(secret)
            }
            Json::String(s) => match story::pieces(s).as_slice() {
                // A field that is no text stays what it is.
                [Piece::Name(n)] => self.value(n)?,
                _ => json!(self.text(s)?),
            },
            Json::Array(a) => Json::Array(
                a.iter()
                    .map(|x| self.fill(x, secrets))
                    .collect::<Result<_, _>>()?,
            ),
            Json::Object(o) => {
                let mut out = Map::new();
                for (k, x) in o {
                    let key = match story::key_name(k) {
                        Some(n) => self.plain(n)?,
                        None => k.clone(),
                    };
                    let x = self.fill(x, secrets)?;
                    if out.insert(key, x).is_some() {
                        return Err(format!(
                            "the key {k:?} stands for one the same object has already"
                        ));
                    }
                }
                Json::Object(out)
            }
            other => other.clone(),
        })
    }

    /// A path with its names replaced, each escaped as a part of a path is.
    fn path(&self, path: &str) -> Result<String, String> {
        let mut out = String::new();
        for seg in path.split('/').skip(1) {
            out.push('/');
            if story::device_name(seg) {
                out.push_str(&self.plain(seg)?);
                continue;
            }
            for p in story::pieces(seg) {
                match p {
                    Piece::Text(t) => out.push_str(t),
                    Piece::Name(n) => {
                        for b in self.plain(n)?.bytes() {
                            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                                out.push(char::from(b));
                            } else {
                                out.push_str(&format!("%{b:02X}"));
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    // -------------------------------------------------------------- the requests

    async fn request(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Json>,
        by: &Asker,
        secrets: &[String],
    ) -> Result<Json, Failed> {
        let body = body.map(|b| ("application/json".to_owned(), b.to_string().into_bytes()));
        self.send(method, path, body, by, secrets).await
    }

    /// One request, its answer. A refusal says what was asked and what was
    /// answered, without the secrets that were in it.
    async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<(String, Vec<u8>)>,
        by: &Asker,
        secrets: &[String],
    ) -> Result<Json, Failed> {
        self.requests += 1;
        let full = match by.home.as_deref() {
            Some(h) if h != FIRST_HOME => format!("/homes/{h}/api{path}"),
            _ => path.to_owned(),
        };
        let since = Instant::now();
        let answer = send(self.app, method, &full, body, by.who.as_deref()).await;
        self.spent.requests += since.elapsed();
        let (status, bytes) = answer?;
        if !status.is_success() {
            let mut said = String::from_utf8_lossy(&bytes).into_owned();
            for s in secrets {
                said = said.replace(s.as_str(), "(a secret)");
            }
            let said: String = said.chars().take(REFUSAL).collect();
            return Err(Failed::Refused(format!(
                "{method} {full} was answered {status}: {said}"
            )));
        }
        if method != "GET" {
            let person = by.who.clone().or_else(|| self.demo.first());
            if let Some(p) = person {
                lock(&self.demo.kept).acted.insert(p, now_ms());
            }
        }
        if bytes.is_empty() {
            return Ok(Json::Null);
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or(Json::Null))
    }
}

/// How far ahead an event a line links is looked for, as far as the calendar
/// answers at once.
const AHEAD: i64 = 90 * DAY;

/// A key a client makes: 32 hex digits, new each time.
fn key() -> String {
    let mut bytes = [0u8; 16];
    // Without the system's random source the key is of zeros, and the second
    // message with it is refused.
    let _ = ids::fill(&mut bytes);
    crate::marketplace::package::hex(&bytes)
}

/// What a kept answer can be asked for, in an error.
fn fields(v: &Json) -> String {
    match v {
        Json::Object(o) => o.keys().take(40).cloned().collect::<Vec<_>>().join(", "),
        Json::Array(a) => format!("a list of {}", a.len()),
        _ => "a value without fields".into(),
    }
}

/// The first element of an answered list whose fields are `want`'s: of the
/// answer itself, or of the one list it holds.
fn picked(answer: Json, want: &Json) -> Option<Json> {
    let list = match answer {
        Json::Array(a) => a,
        Json::Object(o) => o.into_iter().find_map(|(_, v)| match v {
            Json::Array(a) => Some(a),
            _ => None,
        })?,
        _ => return None,
    };
    list.into_iter().find(|x| fits(x, want))
}

/// Whether every field `want` names is equal in `x`.
fn fits(x: &Json, want: &Json) -> bool {
    want.as_object()
        .is_some_and(|w| w.iter().all(|(k, v)| x.get(k) == Some(v)))
}

enum Special<'a> {
    Home,
    Everyone,
    Link(&'a str),
}

/// The first of `@home`, `@everyone` and an address in a text, with what is
/// before it and after it.
fn first_special(t: &str) -> Option<(&str, Special<'_>, &str)> {
    let word_ends = |i: usize| {
        t.get(i..)
            .and_then(|r| r.chars().next())
            .is_none_or(|c| !c.is_alphanumeric() && c != '_')
    };
    let mention = |w: &str| {
        t.match_indices(w)
            .map(|(i, _)| i)
            .find(|i| word_ends(i + w.len()))
    };
    let link = [t.find("https://"), t.find("http://")]
        .into_iter()
        .flatten()
        .min();
    let at = [
        mention("@home").map(|i| (i, 0)),
        mention("@everyone").map(|i| (i, 1)),
        link.map(|i| (i, 2)),
    ]
    .into_iter()
    .flatten()
    .min()?;
    let (i, kind) = at;
    let (len, special) = match kind {
        0 => ("@home".len(), Special::Home),
        1 => ("@everyone".len(), Special::Everyone),
        _ => {
            let rest = t.get(i..)?;
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let url = rest.get(..end)?.trim_end_matches(['.', ',', ')', '!', '?']);
            (url.len(), Special::Link(url))
        }
    };
    Some((t.get(..i)?, special, t.get(i + len..)?))
}

/// A file's content type, by its name.
fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default() {
        "webp" => "image/webp",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "ics" => "text/calendar",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "html" => "text/html",
        _ => "application/octet-stream",
    }
}
