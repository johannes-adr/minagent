//! Scheduled calls: a script asks (`schedule.call` in `execute_javascript`) for an exported
//! function of a skill module to be called later, once or repeatedly. The harness knows
//! nothing about what it is for: timers, alarms and reminders are skill code on top.
//!
//! One JSON file per job lives in `schedules/` next to the settings file, so that jobs
//! survive a restart. The loop in [`Schedules::run`] sleeps until the next job is due and
//! hands it to a [`Fire`] function; a job that was due while the program was off fires at
//! startup, told how late it is. A job stores the [`Rights`] of the call that created it and
//! runs with exactly those.

use crate::config::write_private;
use crate::widgets::Rights;
use futures::future::BoxFuture;
use jiff::civil::{DateTime, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use rig_core::serde_json::{self, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// The directory next to the settings file.
pub const DIR: &str = "schedules";
/// More jobs are refused, so that a script in a loop can't fill the disk.
pub const MAX_JOBS: usize = 200;
/// The JSON of a job's arguments.
const MAX_ARGS: usize = 16 * 1024;
/// How far ahead a job may be.
const MAX_AHEAD_SECS: i64 = 366 * 24 * 3600;
/// The loop looks at the clock at least this often, so that a clock that jumps (the machine
/// slept, the time was set) does not make a job late by more than this.
const MAX_SLEEP: Duration = Duration::from_secs(30);

/// The schedules directory next to the settings file.
pub fn path_for(config: &Path) -> PathBuf {
    config.with_file_name(DIR)
}

/// How a job repeats. The time of day stays that of its first due time, in the time zone.
#[derive(Clone, Debug, PartialEq)]
pub enum Repeat {
    Daily,
    /// Monday to Friday.
    Weekdays,
    Weekly(Vec<Weekday>),
}

const DAYS: [(&str, Weekday); 7] = [
    ("mo", Weekday::Monday),
    ("tu", Weekday::Tuesday),
    ("we", Weekday::Wednesday),
    ("th", Weekday::Thursday),
    ("fr", Weekday::Friday),
    ("sa", Weekday::Saturday),
    ("su", Weekday::Sunday),
];

/// A weekday by its two-letter code, English or German (`mo`, `di`, `mi`, `do`, `so`...) or
/// a longer name starting with it (`mon`, `montag`).
fn weekday(name: &str) -> Option<Weekday> {
    let name = name.trim().to_ascii_lowercase();
    let german = [("di", Weekday::Tuesday), ("mi", Weekday::Wednesday), ("do", Weekday::Thursday), ("so", Weekday::Sunday)];
    let key = name.get(..2)?;
    DAYS.iter().chain(german.iter()).find(|(code, _)| *code == key).map(|(_, day)| *day).filter(|_| name.len() <= 10)
}

impl Repeat {
    /// `daily`, `weekdays` or `weekly:mo,fr`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim().to_ascii_lowercase();
        match text.as_str() {
            "daily" => return Ok(Self::Daily),
            "weekdays" => return Ok(Self::Weekdays),
            _ => {}
        }
        let wrong = || format!("repeat {text:?} is not daily, weekdays or weekly:mo,fr");
        let days = text.strip_prefix("weekly:").ok_or_else(wrong)?;
        let mut list = Vec::new();
        for name in days.split(',') {
            let day = weekday(name).ok_or_else(wrong)?;
            if !list.contains(&day) {
                list.push(day);
            }
        }
        if list.is_empty() {
            return Err(wrong());
        }
        list.sort_by_key(|day| day.to_monday_zero_offset());
        Ok(Self::Weekly(list))
    }

    /// The text [`Repeat::parse`] reads.
    pub fn text(&self) -> String {
        match self {
            Self::Daily => "daily".into(),
            Self::Weekdays => "weekdays".into(),
            Self::Weekly(days) => {
                let codes: Vec<&str> = days.iter().filter_map(|d| DAYS.iter().find(|(_, x)| x == d).map(|(c, _)| *c)).collect();
                format!("weekly:{}", codes.join(","))
            }
        }
    }

    fn allows(&self, day: Weekday) -> bool {
        match self {
            Self::Daily => true,
            Self::Weekdays => day.to_monday_zero_offset() < 5,
            Self::Weekly(days) => days.contains(&day),
        }
    }

    /// The first time after `floor` that is on an allowed day at `time` o'clock.
    fn next(&self, time: Time, floor: Timestamp, tz: &TimeZone) -> Result<Timestamp, String> {
        let mut date = tz.to_datetime(floor).date();
        // A week plus the day itself always holds an allowed day; a day with no such time
        // (a daylight saving gap) is moved by the zone's rules.
        for _ in 0..9 {
            if self.allows(date.weekday()) {
                let at = tz.to_zoned_datetime(date.to_datetime(time)).map_err(|e| e.to_string())?.timestamp();
                if at > floor {
                    return Ok(at);
                }
            }
            date = date.tomorrow().map_err(|e| e.to_string())?;
        }
        Err("no next time found".into())
    }
}

/// When a new job is due.
#[derive(Clone, Debug, PartialEq)]
pub enum When {
    /// Seconds from now.
    In(f64),
    /// Local time (in the configured zone) as `YYYY-MM-DDTHH:MM[:SS]`, with an offset or `Z`
    /// for an absolute time, or `HH:MM` for the next time the clock shows it.
    At(String),
}

/// The time `text` names (see [`When::At`]).
pub fn parse_at(text: &str, tz: &TimeZone, now: Timestamp) -> Result<Timestamp, String> {
    let text = text.trim();
    // (jiff reads the time out of a whole date and time too, so look at the characters first.)
    let bare = text.contains(':') && text.bytes().all(|b| b.is_ascii_digit() || b == b':');
    if let Some(time) = text.parse::<Time>().ok().filter(|_| bare) {
        let today = tz.to_datetime(now).date();
        for date in [Some(today), today.tomorrow().ok()].into_iter().flatten() {
            let at = tz.to_zoned_datetime(date.to_datetime(time)).map_err(|e| e.to_string())?.timestamp();
            if at > now {
                return Ok(at);
            }
        }
    }
    if let Ok(at) = text.parse::<Timestamp>() {
        return Ok(at);
    }
    match text.parse::<DateTime>() {
        // A date alone would be midnight, which nobody means by it.
        Ok(local) if text.len() > 10 => Ok(tz.to_zoned_datetime(local).map_err(|e| e.to_string())?.timestamp()),
        _ => Err(format!("`at` {text:?} is not a time like 2026-12-01T07:00 (local time) or 07:00")),
    }
}

/// What a script asks for with `schedule.call`.
#[derive(Clone, Debug)]
pub struct NewJob {
    pub when: When,
    pub repeat: Option<Repeat>,
    pub module: String,
    pub function: String,
    pub args: Value,
    pub device: Option<String>,
    pub rights: Rights,
}

/// A scheduled call.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    /// Unix time in seconds.
    pub due: i64,
    pub repeat: Option<Repeat>,
    pub module: String,
    pub function: String,
    pub args: Value,
    pub device: Option<String>,
    pub rights: Rights,
    pub created: i64,
}

impl Job {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "due": self.due,
            "repeat": self.repeat.as_ref().map(Repeat::text),
            "module": self.module,
            "fn": self.function,
            "args": self.args,
            "device": self.device,
            "rights": self.rights.to_json(),
            "created": self.created,
        })
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let text = |key: &str| value[key].as_str().map(str::to_owned).ok_or(format!("{key} is missing"));
        Ok(Self {
            id: text("id")?,
            due: value["due"].as_i64().ok_or("due is missing")?,
            repeat: match value["repeat"].as_str() {
                Some(repeat) => Some(Repeat::parse(repeat)?),
                None => None,
            },
            module: text("module")?,
            function: text("fn")?,
            args: value["args"].clone(),
            device: value["device"].as_str().map(str::to_owned),
            rights: Rights::from_json(&value["rights"]),
            created: value["created"].as_i64().unwrap_or_default(),
        })
    }

    /// What a script sees: the due time as ISO text with offset in `tz` and as milliseconds.
    pub fn to_script(&self, tz: &TimeZone) -> Value {
        let due = Timestamp::from_second(self.due).map(|t| iso(t, tz)).unwrap_or_default();
        json!({
            "id": self.id,
            "due": due,
            "dueMs": self.due * 1000,
            "repeat": self.repeat.as_ref().map(Repeat::text),
            "module": self.module,
            "fn": self.function,
            "args": self.args,
            "device": self.device,
        })
    }
}

/// `t` in `tz` as `2026-12-01T07:00:00+01:00`, which JavaScript's `Date` reads.
pub fn iso(t: Timestamp, tz: &TimeZone) -> String {
    tz.to_zoned_datetime(tz.to_datetime(t)).map_or_else(|_| t.to_string(), |z| z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string())
}

/// What the loop does with a job that is due: runs it. `late` is how many seconds overdue it is.
pub type Fire = Arc<dyn Fn(Job, i64) -> BoxFuture<'static, ()> + Send + Sync>;

/// All jobs, kept in sync with the files.
pub struct Schedules {
    dir: PathBuf,
    tz: TimeZone,
    jobs: Mutex<Vec<Job>>,
    /// Wakes the loop when the next due time may have changed.
    wake: Notify,
}

impl Schedules {
    /// Loads the jobs in `dir`; files that are not jobs are skipped with a warning.
    pub fn load(dir: PathBuf, tz: TimeZone) -> Result<Arc<Self>, String> {
        let mut jobs = Vec::new();
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
                    let read = || -> Result<Job, String> {
                        let bytes = std::fs::read(entry.path()).map_err(|e| e.to_string())?;
                        Job::from_json(&serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)
                    };
                    match read() {
                        Ok(job) => jobs.push(job),
                        Err(e) => eprintln!("schedules: skipped {}: {e}", entry.path().display()),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
        jobs.sort_by_key(|job| job.due);
        Ok(Arc::new(Self { dir, tz, jobs: Mutex::new(jobs), wake: Notify::new() }))
    }

    pub fn tz(&self) -> &TimeZone {
        &self.tz
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn save(&self, job: &Job) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("could not create {}: {e}", self.dir.display()))?;
        let mut bytes = serde_json::to_vec_pretty(&job.to_json()).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_private(&self.file(&job.id), &bytes)
    }

    fn forget(&self, id: &str) {
        let _ = std::fs::remove_file(self.file(id));
    }

    /// Adds a job.
    pub fn add(&self, new: NewJob) -> Result<Job, String> {
        self.add_at(new, Timestamp::now())
    }

    fn add_at(&self, new: NewJob, now: Timestamp) -> Result<Job, String> {
        if new.args.to_string().len() > MAX_ARGS {
            return Err(format!("args are longer than {MAX_ARGS} bytes"));
        }
        let due = match (&new.when, &new.repeat) {
            (When::In(_), Some(_)) => return Err("`repeat` needs `at`, not `in`".into()),
            (When::In(secs), None) if secs.is_finite() && *secs >= 0.0 => {
                Timestamp::from_second(now.as_second() + secs.round() as i64).map_err(|e| e.to_string())?
            }
            (When::In(_), _) => return Err("`in` is a number of seconds, 0 or more".into()),
            (When::At(text), repeat) => {
                let at = parse_at(text, &self.tz, now)?;
                match repeat {
                    // A repeating job whose first time has passed starts at its next one.
                    Some(repeat) if at <= now => repeat.next(self.tz.to_datetime(at).time(), now, &self.tz)?,
                    None if at.as_second() < now.as_second() => return Err(format!("`at` {text:?} is in the past")),
                    _ => at,
                }
            }
        };
        if due.as_second() - now.as_second() > MAX_AHEAD_SECS {
            return Err("a job may be at most a year ahead".into());
        }
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.len() >= MAX_JOBS {
            return Err(format!("there are {MAX_JOBS} scheduled jobs already"));
        }
        let mut id = new_id();
        while jobs.iter().any(|j| j.id == id) {
            id = new_id();
        }
        let job = Job {
            id,
            due: due.as_second(),
            repeat: new.repeat,
            module: new.module,
            function: new.function,
            args: new.args,
            device: new.device,
            rights: new.rights,
            created: now.as_second(),
        };
        self.save(&job)?;
        jobs.push(job.clone());
        jobs.sort_by_key(|job| job.due);
        drop(jobs);
        self.wake.notify_one();
        Ok(job)
    }

    /// The jobs, soonest first; only those of `module` if given.
    pub fn list(&self, module: Option<&str>) -> Vec<Job> {
        let jobs = self.jobs.lock().unwrap();
        jobs.iter().filter(|j| module.is_none_or(|m| j.module == m)).cloned().collect()
    }

    /// Removes a job; whether there was one.
    pub fn cancel(&self, id: &str) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let before = jobs.len();
        jobs.retain(|j| j.id != id);
        let found = jobs.len() != before;
        drop(jobs);
        if found {
            self.forget(id);
            self.wake.notify_one();
        }
        found
    }

    /// The jobs due at `now` with how late they are. A job that repeats gets its next time
    /// (after `now`, so jobs missed while the program was off fire once, not once per
    /// missed time), the others are removed. This happens before the call, so that a call
    /// that crashes the program can not ring again after a restart.
    fn take_due(&self, now: Timestamp) -> Vec<(Job, i64)> {
        let mut jobs = self.jobs.lock().unwrap();
        let mut due = Vec::new();
        for job in jobs.iter_mut().filter(|j| j.due <= now.as_second()) {
            due.push((job.clone(), now.as_second() - job.due));
            let next = job.repeat.as_ref().and_then(|repeat| {
                let time = self.tz.to_datetime(Timestamp::from_second(job.due).ok()?).time();
                repeat.next(time, now, &self.tz).ok()
            });
            match next {
                Some(next) => {
                    job.due = next.as_second();
                    if let Err(e) = self.save(job) {
                        eprintln!("schedules: {e}");
                    }
                }
                // Marked for removal below.
                None => job.due = i64::MIN,
            }
        }
        for (job, _) in &due {
            if !jobs.iter().any(|j| j.id == job.id && j.due != i64::MIN) {
                self.forget(&job.id);
            }
        }
        jobs.retain(|j| j.due != i64::MIN);
        jobs.sort_by_key(|job| job.due);
        due
    }

    /// How long until the next job is due (at most [`MAX_SLEEP`]).
    fn sleep(&self, now: Timestamp) -> Duration {
        let first = self.jobs.lock().unwrap().first().map(|j| j.due);
        let secs = first.map_or(MAX_SLEEP.as_secs() as i64, |due| due - now.as_second());
        Duration::from_secs(secs.clamp(0, MAX_SLEEP.as_secs() as i64) as u64)
    }

    /// Fires jobs when they are due, for as long as the program runs.
    pub async fn run(self: Arc<Self>, fire: Fire) {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            // A job added while the due ones are collected leaves a permit for the wait below.
            let now = Timestamp::now();
            for (job, late) in self.take_due(now) {
                tokio::spawn(fire(job, late));
            }
            let wait = self.sleep(Timestamp::now());
            tokio::select! {
                _ = tokio::time::sleep(wait.max(Duration::from_millis(50))) => {}
                _ = &mut woken => {}
            }
        }
    }
}

/// A short random id, 8 hex digits.
fn new_id() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 4];
    let random = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if random.is_err() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A line that tells the model what time it is, in `tz`: `Montag, 2026-11-30, 14:05 (Europe/Berlin)`.
pub fn now_line(tz: &TimeZone, now: Timestamp) -> String {
    let local = tz.to_datetime(now);
    let name = tz.iana_name().unwrap_or("local time");
    let day = match local.date().weekday() {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    };
    format!("{day}, {} {} ({name})", local.date(), local.strftime("%H:%M"))
}

/// The zone named by `AGENT_TIMEZONE` (an IANA name), else the system's.
pub fn zone(name: Option<&str>) -> Result<TimeZone, String> {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => TimeZone::get(name).map_err(|e| format!("AGENT_TIMEZONE {name:?} is not a time zone name like Europe/Berlin: {e}")),
        None => Ok(TimeZone::system()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin() -> TimeZone {
        TimeZone::get("Europe/Berlin").unwrap()
    }

    /// A time in Berlin as a timestamp.
    fn at(text: &str) -> Timestamp {
        parse_at(text, &berlin(), "2000-01-01T00:00:00Z".parse().unwrap()).unwrap()
    }

    fn local(t: i64) -> String {
        iso(Timestamp::from_second(t).unwrap(), &berlin())
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_schedules_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn new_job(when: When, repeat: Option<Repeat>) -> NewJob {
        NewJob {
            when,
            repeat,
            module: "skill:timers/scripts/timer.js".into(),
            function: "ring".into(),
            args: json!({"label": "Nudeln"}),
            device: Some("kitchen".into()),
            rights: Rights { hosts: vec!["a.example".into()], writes: true },
        }
    }

    #[test]
    fn repeats_are_parsed_and_printed() {
        assert_eq!(Repeat::parse("daily"), Ok(Repeat::Daily));
        assert_eq!(Repeat::parse(" Weekdays "), Ok(Repeat::Weekdays));
        let weekly = Repeat::parse("weekly:fr,Mo,montag,do").unwrap();
        assert_eq!(weekly, Repeat::Weekly(vec![Weekday::Monday, Weekday::Thursday, Weekday::Friday]));
        assert_eq!(weekly.text(), "weekly:mo,th,fr");
        assert_eq!(Repeat::parse(&weekly.text()), Ok(weekly));
        assert_eq!(Repeat::parse("weekly:di,mi,so").unwrap().text(), "weekly:tu,we,su");
        for bad in ["", "weekly", "weekly:", "weekly:xx", "monthly", "weekly:mo,,fr"] {
            assert!(Repeat::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn at_is_local_time_in_the_zone() {
        // Winter and summer time differ in the offset.
        assert_eq!(at("2026-12-01T07:00").to_string(), "2026-12-01T06:00:00Z");
        assert_eq!(at("2026-07-01T07:00:30").to_string(), "2026-07-01T05:00:30Z");
        assert_eq!(at("2026-12-01 07:00").to_string(), "2026-12-01T06:00:00Z");
        // An offset makes it absolute.
        assert_eq!(at("2026-12-01T07:00:00+05:00").to_string(), "2026-12-01T02:00:00Z");
        assert_eq!(at("2026-12-01T07:00:00Z").to_string(), "2026-12-01T07:00:00Z");
        assert!(parse_at("tomorrow", &berlin(), Timestamp::now()).is_err());
        assert!(parse_at("2026-12-01", &berlin(), Timestamp::now()).is_err());
    }

    #[test]
    fn a_bare_time_is_the_next_time_the_clock_shows_it() {
        let now = at("2026-12-01T10:00");
        assert_eq!(parse_at("11:30", &berlin(), now).unwrap(), at("2026-12-01T11:30"));
        assert_eq!(parse_at("07:00", &berlin(), now).unwrap(), at("2026-12-02T07:00"));
    }

    #[test]
    fn a_repeat_goes_to_the_next_allowed_day_at_the_same_time() {
        let tz = berlin();
        let time = tz.to_datetime(at("2026-12-04T07:00")).time(); // a Friday
        let next = |repeat: &str, after: &str| iso(Repeat::parse(repeat).unwrap().next(time, at(after), &tz).unwrap(), &tz);
        assert_eq!(next("daily", "2026-12-04T07:00"), "2026-12-05T07:00:00+01:00");
        assert_eq!(next("daily", "2026-12-04T06:00"), "2026-12-04T07:00:00+01:00");
        // Friday evening: the weekend is skipped.
        assert_eq!(next("weekdays", "2026-12-04T07:00"), "2026-12-07T07:00:00+01:00");
        assert_eq!(next("weekdays", "2026-12-05T12:00"), "2026-12-07T07:00:00+01:00");
        assert_eq!(next("weekly:mo,fr", "2026-12-04T07:00"), "2026-12-07T07:00:00+01:00");
        assert_eq!(next("weekly:mo,fr", "2026-12-07T08:00"), "2026-12-11T07:00:00+01:00");
        assert_eq!(next("weekly:fr", "2026-12-04T07:00"), "2026-12-11T07:00:00+01:00");
        // The wall clock time holds across the change to winter time (2026-10-25).
        assert_eq!(next("daily", "2026-10-24T07:00"), "2026-10-25T07:00:00+01:00");
        // A time inside the gap of the change to summer time (2026-03-29, 02:00 to 03:00) moves on.
        let gap = tz.to_datetime(at("2026-03-28T02:30")).time();
        let after = Repeat::Daily.next(gap, at("2026-03-28T03:00"), &tz).unwrap();
        assert_eq!(iso(after, &tz), "2026-03-29T03:30:00+02:00");
    }

    #[test]
    fn a_job_file_round_trips_and_keeps_the_rights_of_its_creator() {
        let dir = dir("roundtrip");
        let schedules = Schedules::load(dir.clone(), berlin()).unwrap();
        let now = at("2026-12-01T10:00");
        let job = schedules.add_at(new_job(When::In(600.0), None), now).unwrap();
        assert_eq!(job.due, now.as_second() + 600);
        assert_eq!(job.rights, Rights { hosts: vec!["a.example".into()], writes: true });
        let repeating = schedules.add_at(new_job(When::At("2026-12-02T07:00".into()), Some(Repeat::Weekdays)), now).unwrap();
        assert_eq!(repeating.due, at("2026-12-02T07:00").as_second());

        let reloaded = Schedules::load(dir.clone(), berlin()).unwrap();
        assert_eq!(reloaded.list(None), vec![job.clone(), repeating.clone()]);
        let mut again = reloaded.list(Some("skill:timers/scripts/timer.js"));
        assert_eq!(again.remove(0).args, json!({"label": "Nudeln"}));
        assert!(reloaded.list(Some("skill:other/x.js")).is_empty());
        let script = job.to_script(&berlin());
        assert_eq!(script["due"], "2026-12-01T10:10:00+01:00");
        assert_eq!(script["fn"], "ring");

        assert!(reloaded.cancel(&job.id) && !reloaded.cancel(&job.id));
        assert_eq!(Schedules::load(dir.clone(), berlin()).unwrap().list(None), vec![repeating]);
        // A file that is not a job is skipped.
        std::fs::write(dir.join("junk.json"), "{}").unwrap();
        assert_eq!(Schedules::load(dir.clone(), berlin()).unwrap().list(None).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_jobs_are_refused() {
        let schedules = Schedules::load(dir("refused"), berlin()).unwrap();
        let now = at("2026-12-01T10:00");
        let refused = |new: NewJob| schedules.add_at(new, now).unwrap_err();
        assert!(refused(new_job(When::In(-1.0), None)).contains("seconds"));
        assert!(refused(new_job(When::In(f64::NAN), None)).contains("seconds"));
        assert!(refused(new_job(When::In(60.0), Some(Repeat::Daily))).contains("repeat"));
        assert!(refused(new_job(When::At("2026-11-30T07:00".into()), None)).contains("past"));
        assert!(refused(new_job(When::At("2028-01-01T07:00".into()), None)).contains("year"));
        let big = NewJob { args: json!("x".repeat(MAX_ARGS)), ..new_job(When::In(1.0), None) };
        assert!(refused(big).contains("args"));
        assert!(schedules.list(None).is_empty());
        // A repeat whose first time passed starts at its next one.
        let job = schedules.add_at(new_job(When::At("2026-12-01T07:00".into()), Some(Repeat::Daily)), now).unwrap();
        assert_eq!(job.due, at("2026-12-02T07:00").as_second());
        for _ in 1..MAX_JOBS {
            schedules.add_at(new_job(When::In(5.0), None), now).unwrap();
        }
        assert!(refused(new_job(When::In(5.0), None)).contains("scheduled jobs already"));
    }

    #[test]
    fn due_jobs_are_removed_or_rescheduled_before_they_run() {
        let dir = dir("due");
        let schedules = Schedules::load(dir.clone(), berlin()).unwrap();
        let start = at("2026-12-04T06:00");
        let once = schedules.add_at(new_job(When::In(60.0), None), start).unwrap();
        let daily = schedules.add_at(new_job(When::At("2026-12-04T07:00".into()), Some(Repeat::Daily)), start).unwrap();
        let later = schedules.add_at(new_job(When::In(7200.0), None), start).unwrap();

        assert!(schedules.take_due(start).is_empty());
        let fired = schedules.take_due(Timestamp::from_second(start.as_second() + 61).unwrap());
        assert_eq!(fired.len(), 1);
        assert_eq!((fired[0].0.id.as_str(), fired[0].1), (once.id.as_str(), 1));
        assert!(!dir.join(format!("{}.json", once.id)).exists());

        // The daily job was missed by two days: it fires once, late, and goes to the next time.
        let now = at("2026-12-06T07:30");
        let fired = schedules.take_due(now);
        assert_eq!(fired.len(), 2);
        assert!(fired.iter().any(|(j, _)| j.id == later.id));
        let late = fired.iter().find(|(j, _)| j.id == daily.id).unwrap().1;
        assert_eq!(late, 2 * 86_400 + 1800);
        let left = schedules.list(None);
        assert_eq!(left.len(), 1);
        assert_eq!(local(left[0].due), "2026-12-07T07:00:00+01:00");
        assert_eq!(Schedules::load(dir.clone(), berlin()).unwrap().list(None), left);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sleeping_is_until_the_next_job_but_never_long() {
        let schedules = Schedules::load(dir("sleep"), berlin()).unwrap();
        let now = at("2026-12-01T10:00");
        assert_eq!(schedules.sleep(now), MAX_SLEEP);
        schedules.add_at(new_job(When::In(5.0), None), now).unwrap();
        assert_eq!(schedules.sleep(now), Duration::from_secs(5));
        assert_eq!(schedules.sleep(Timestamp::from_second(now.as_second() + 99).unwrap()), Duration::ZERO);
    }

    #[tokio::test]
    async fn the_loop_fires_due_jobs_and_wakes_for_new_ones() {
        let schedules = Schedules::load(dir("loop"), berlin()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fire: Fire = Arc::new(move |job, late| {
            let tx = tx.clone();
            Box::pin(async move {
                let _ = tx.send((job.function, late));
            })
        });
        tokio::spawn(schedules.clone().run(fire));
        // The loop is asleep for 30 s when this job arrives; the add wakes it.
        tokio::time::sleep(Duration::from_millis(100)).await;
        schedules.add(new_job(When::In(0.0), None)).unwrap();
        let (function, late) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert_eq!(function, "ring");
        assert!(late <= 1);
        assert!(schedules.list(None).is_empty());
    }

    #[test]
    fn the_model_is_told_the_local_time() {
        assert_eq!(now_line(&berlin(), at("2026-11-30T14:05")), "Monday, 2026-11-30 14:05 (Europe/Berlin)");
        assert!(zone(Some("Europe/Berlin")).is_ok());
        assert!(zone(Some("Mars/Base")).unwrap_err().contains("AGENT_TIMEZONE"));
        assert!(zone(None).is_ok() && zone(Some(" ")).is_ok());
    }
}
