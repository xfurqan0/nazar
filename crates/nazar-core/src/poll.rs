//! The poll floor and the watch accelerator: how every reader in this crate keeps itself
//! current. The role `fs-watch.ts` and the timers around it played in the TypeScript.
//!
//! **Poll is the floor, a watch is only an accelerator, a failed watch is silent.** A
//! filesystem watch is the cheap way to hear that a file moved, but its delivery is not a
//! contract: it can fail to start (the directory does not exist yet), die later, or — on
//! macOS — arrive late and coalesced. So a reader is refreshed on a fixed timer whatever
//! happens, and a watch, when one can be had, only brings the next pass forward. The bound
//! is "interval plus one pass" everywhere.
//!
//! ## The pieces
//!
//! - A reader implements [`Refresh`]: one synchronous pass over its sources. It learns
//!   *why* it is running ([`Cause`]), what time it is ([`Pass::now_ms`], from an injected
//!   [`Clock`]), and declares what it would like watched ([`Pass::watch`]); it never
//!   creates a watch or a timer itself.
//! - [`Poller`] runs a reader on its own thread: a start pass, then every timer in
//!   [`PollOptions::timers`] (the first is the poll floor, [`DEFAULT_POLL_INTERVAL`]; a
//!   registry adds its 25 s liveness gate as a second), plus a debounced pass after a watch
//!   event and an immediate one after [`Poller::kick`].
//! - [`Driver`] runs the same schedule with no thread and no real time: a test calls
//!   [`Driver::advance`] and gets back exactly the passes that fell due, each run with a
//!   [`ManualClock`] set to the moment it was due.
//!
//! ## Watches
//!
//! This build ships **poll-only**: no watcher crate is linked, and [`PollOptions::watch`]
//! defaults to `None`. A [`WatchFactory`] is the seam where one plugs in (the `notify`
//! crate, if the shell wants sub-second latency back); the poller already does everything
//! around it — attempts each declared target after every pass, drops a target the reader
//! stopped declaring, forgets a watch that reported a failure and retries it after the next
//! pass, debounces events by [`DEFAULT_DEBOUNCE`] — and the tests drive all of that with a
//! fake factory. Without one, latency is bounded by the 2 s floor, the same bound the
//! TypeScript promised on a platform where its watch failed.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

/// The floor every reader is polled at.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How long after the last watch event a watch-triggered pass waits.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(100);

/// Wall-clock time, injectable. Every age and every "last seen" in a snapshot is computed
/// from one of these and never from `SystemTime::now()` directly.
pub trait Clock: Send + Sync {
    /// Epoch milliseconds, possibly fractional.
    fn now_ms(&self) -> f64;
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    /// Whole milliseconds, as `Date.now()` answered: every stamp on the wire that comes from
    /// this clock (`generatedAt`, `lastSeenAt`, an ending's `at`) is an integer, as it was.
    fn now_ms(&self) -> f64 {
        crate::js::system_time_ms(SystemTime::now()).floor()
    }
}

/// A clock a test sets by hand.
#[derive(Debug, Default)]
pub struct ManualClock {
    ms: Mutex<f64>,
}

impl ManualClock {
    /// A clock reading `ms`.
    #[must_use]
    pub fn new(ms: f64) -> Self {
        ManualClock { ms: Mutex::new(ms) }
    }

    /// Set the time.
    pub fn set(&self, ms: f64) {
        *self
            .ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ms;
    }

    /// Move the time forward.
    pub fn advance(&self, ms: f64) {
        let mut now = self
            .ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now += ms;
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> f64 {
        *self
            .ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A clock shared between a reader, its poller and a test.
pub type SharedClock = Arc<dyn Clock>;

/// Why a pass is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    /// The first pass, run as the poller starts.
    Start,
    /// Timer `n` of [`PollOptions::timers`] fell due; `Timer(0)` is the poll floor.
    Timer(usize),
    /// A watch reported a change and the debounce ran out.
    Watch,
    /// Somebody called [`Poller::kick`] or [`Driver::kick`].
    Kick,
}

/// One pass's context: why it runs, what time it is, and what the reader wants watched.
#[derive(Debug, Clone, PartialEq)]
pub struct Pass {
    cause: Cause,
    now_ms: f64,
    watch: Vec<PathBuf>,
}

impl Pass {
    /// A pass, for a test that calls a reader's [`Refresh::refresh`] directly.
    #[must_use]
    pub fn new(cause: Cause, now_ms: f64) -> Self {
        Pass {
            cause,
            now_ms,
            watch: Vec::new(),
        }
    }

    /// Why this pass is running.
    #[must_use]
    pub fn cause(&self) -> Cause {
        self.cause
    }

    /// The clock's reading when the pass started.
    #[must_use]
    pub fn now_ms(&self) -> f64 {
        self.now_ms
    }

    /// Ask for `target` to be watched until a later pass stops asking. A file or a
    /// directory; it need not exist. Whether a watch is actually held is the poller's
    /// business and never changes what the reader may assume: the timer runs regardless.
    pub fn watch(&mut self, target: impl Into<PathBuf>) {
        let target = target.into();
        if !self.watch.contains(&target) {
            self.watch.push(target);
        }
    }

    /// What this pass asked to have watched.
    #[must_use]
    pub fn watched(&self) -> &[PathBuf] {
        &self.watch
    }
}

/// A reader that refreshes itself from disk in one synchronous pass.
///
/// A pass never panics on anything it reads — a missing directory is an answer, a broken
/// file is a warning — and publishes what it found through the reader's own channel or
/// shared snapshot. If one does panic, the poller's thread ends and [`Poller::stop`]
/// returns `None`.
pub trait Refresh: Send + 'static {
    /// Run one pass.
    fn refresh(&mut self, pass: &mut Pass);
}

/// What a watch reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// Something under the target changed. What changed is not reported, because a pass
    /// rescans either way and not every platform says.
    Changed,
    /// The watch died. The poller drops it and tries again after the next pass.
    Failed,
}

/// What a watch calls back with. Called from the watcher's own thread.
pub type WatchCallback = Arc<dyn Fn(WatchEvent) + Send + Sync>;

/// A held watch. Dropping it stops the watch.
pub trait WatchHandle: Send {}

impl<T: Send> WatchHandle for T {}

/// Builds a watch for one file or directory.
pub trait WatchFactory: Send + Sync {
    /// Start watching `target`.
    ///
    /// # Errors
    ///
    /// When the target cannot be watched. The poller treats that as "the poll covers it",
    /// silently.
    fn watch(&self, target: &Path, on_event: WatchCallback) -> io::Result<Box<dyn WatchHandle>>;
}

/// How a reader is scheduled.
#[derive(Clone)]
pub struct PollOptions {
    /// Periodic timers. The first is the poll floor; any others are the reader's own (the
    /// registry's liveness gate). Each fires at its period after the start pass, then
    /// every period; a timer that fell behind skips the ticks it missed.
    pub timers: Vec<Duration>,
    /// How long a watch-triggered pass waits after the last event.
    pub debounce: Duration,
    /// The watch accelerator, or `None` for poll-only (the default in this build).
    pub watch: Option<Arc<dyn WatchFactory>>,
}

impl Default for PollOptions {
    fn default() -> Self {
        PollOptions {
            timers: vec![DEFAULT_POLL_INTERVAL],
            debounce: DEFAULT_DEBOUNCE,
            watch: None,
        }
    }
}

impl fmt::Debug for PollOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PollOptions")
            .field("timers", &self.timers)
            .field("debounce", &self.debounce)
            .field("watch", &self.watch.is_some())
            .finish()
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The schedule, on a millisecond timeline that starts at zero. Shared by [`Poller`] and
/// [`Driver`], so the two cannot disagree about when a pass is due.
#[derive(Debug, Clone)]
struct Schedule {
    periods: Vec<u64>,
    next: Vec<u64>,
    debounce: u64,
    watch_due: Option<u64>,
    kicked: bool,
}

impl Schedule {
    fn new(options: &PollOptions, anchor: u64) -> Self {
        let periods: Vec<u64> = options.timers.iter().map(|d| millis(*d).max(1)).collect();
        let next = periods.iter().map(|period| anchor + period).collect();
        Schedule {
            periods,
            next,
            debounce: millis(options.debounce),
            watch_due: None,
            kicked: false,
        }
    }

    /// A watch event restarts the debounce, as `clearTimeout` plus `setTimeout` did.
    fn on_watch(&mut self, now: u64) {
        self.watch_due = Some(now + self.debounce);
    }

    fn on_kick(&mut self) {
        self.kicked = true;
    }

    fn deadline(&self) -> Option<u64> {
        if self.kicked {
            return Some(0);
        }
        self.next.iter().copied().chain(self.watch_due).min()
    }

    /// The next pass due at `now`, in a fixed order: kick, watch, then the timers.
    fn take_due(&mut self, now: u64) -> Option<Cause> {
        if self.kicked {
            self.kicked = false;
            return Some(Cause::Kick);
        }
        if self.watch_due.is_some_and(|due| due <= now) {
            self.watch_due = None;
            return Some(Cause::Watch);
        }
        for (index, due) in self.next.iter_mut().enumerate() {
            if *due <= now {
                *due += self.periods[index];
                if *due <= now {
                    *due = now + self.periods[index];
                }
                return Some(Cause::Timer(index));
            }
        }
        None
    }
}

/// The watches a poller holds.
struct Watches {
    factory: Option<Arc<dyn WatchFactory>>,
    held: BTreeMap<PathBuf, Box<dyn WatchHandle>>,
}

impl Watches {
    fn new(factory: Option<Arc<dyn WatchFactory>>) -> Self {
        Watches {
            factory,
            held: BTreeMap::new(),
        }
    }

    fn sync(&mut self, wanted: &[PathBuf], callback: &dyn Fn(&Path) -> WatchCallback) {
        let Some(factory) = self.factory.clone() else {
            return;
        };
        self.held.retain(|path, _| wanted.contains(path));
        for target in wanted {
            if self.held.contains_key(target) {
                continue;
            }
            // A target that cannot be watched is covered by the poll. Silently.
            if let Ok(handle) = factory.watch(target, callback(target)) {
                self.held.insert(target.clone(), handle);
            }
        }
    }

    fn forget(&mut self, target: &Path) {
        self.held.remove(target);
    }
}

enum Message {
    Changed,
    Failed(PathBuf),
    Kick,
    Stop,
}

/// A reader running on its own thread, on the schedule in [`PollOptions`].
pub struct Poller<R: Refresh> {
    tx: Sender<Message>,
    thread: Option<JoinHandle<R>>,
}

impl<R: Refresh> fmt::Debug for Poller<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Poller")
            .field("running", &self.thread.is_some())
            .finish()
    }
}

impl<R: Refresh> Poller<R> {
    /// Start `reader` on a thread named `name`. The start pass runs on that thread before
    /// any timer.
    ///
    /// # Errors
    ///
    /// Only when the thread cannot be spawned.
    pub fn start(
        name: &str,
        reader: R,
        clock: SharedClock,
        options: PollOptions,
    ) -> io::Result<Self> {
        Self::spawn(name, reader, clock, options, None)
    }

    /// Take over a reader whose start pass the caller already ran, on its own thread, with
    /// `first` the pass it ran. The watches that pass asked for are taken at once and the
    /// timers count from now; no second start pass runs.
    ///
    /// This is how the join starts: every reader's first pass runs before the first
    /// snapshot is published, as `await start()` did in the TypeScript, and the poller only
    /// keeps it current from there.
    ///
    /// # Errors
    ///
    /// Only when the thread cannot be spawned.
    pub fn resume(
        name: &str,
        reader: R,
        clock: SharedClock,
        options: PollOptions,
        first: &Pass,
    ) -> io::Result<Self> {
        Self::spawn(name, reader, clock, options, Some(first.watched().to_vec()))
    }

    fn spawn(
        name: &str,
        reader: R,
        clock: SharedClock,
        options: PollOptions,
        resumed: Option<Vec<PathBuf>>,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Message>();
        let events = tx.clone();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let mut reader = reader;
                let started = Instant::now();
                let elapsed = || millis(started.elapsed());
                let callback = |target: &Path| -> WatchCallback {
                    let events = events.clone();
                    let target = target.to_path_buf();
                    Arc::new(move |event| {
                        let message = match event {
                            WatchEvent::Changed => Message::Changed,
                            WatchEvent::Failed => Message::Failed(target.clone()),
                        };
                        // The poller may have stopped; a late event has nowhere to go.
                        let _ = events.send(message);
                    })
                };
                let mut watches = Watches::new(options.watch.clone());
                let run = |reader: &mut R, cause: Cause, watches: &mut Watches| {
                    let mut pass = Pass::new(cause, clock.now_ms());
                    reader.refresh(&mut pass);
                    watches.sync(pass.watched(), &callback);
                };

                match &resumed {
                    Some(watched) => watches.sync(watched, &callback),
                    None => run(&mut reader, Cause::Start, &mut watches),
                }
                let mut schedule = Schedule::new(&options, elapsed());
                loop {
                    let message = match schedule.deadline() {
                        Some(due) => {
                            rx.recv_timeout(Duration::from_millis(due.saturating_sub(elapsed())))
                        }
                        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match message {
                        Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(Message::Changed) => schedule.on_watch(elapsed()),
                        Ok(Message::Failed(target)) => watches.forget(&target),
                        Ok(Message::Kick) => schedule.on_kick(),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    while let Some(cause) = schedule.take_due(elapsed()) {
                        run(&mut reader, cause, &mut watches);
                    }
                }
                drop(watches);
                reader
            })?;
        Ok(Poller {
            tx,
            thread: Some(thread),
        })
    }

    /// Ask for a pass now, ahead of the timer.
    pub fn kick(&self) {
        let _ = self.tx.send(Message::Kick);
    }

    /// Stop the thread after the pass in progress, and hand the reader back. `None` when
    /// the reader panicked.
    pub fn stop(mut self) -> Option<R> {
        let _ = self.tx.send(Message::Stop);
        self.thread.take()?.join().ok()
    }
}

impl<R: Refresh> Drop for Poller<R> {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.tx.send(Message::Stop);
            let _ = thread.join();
        }
    }
}

/// The same schedule with no thread and no real time, for tests.
///
/// The driver owns the timeline: it sets the [`ManualClock`] to `epoch + t` before each pass
/// it runs at time `t`, so a reader's ages and verdicts can be asserted to the millisecond.
pub struct Driver<R: Refresh> {
    reader: R,
    clock: Arc<ManualClock>,
    epoch: f64,
    now: u64,
    schedule: Schedule,
    watched: Vec<PathBuf>,
}

impl<R: Refresh> fmt::Debug for Driver<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Driver")
            .field("now", &self.now)
            .field("watched", &self.watched)
            .finish()
    }
}

impl<R: Refresh> Driver<R> {
    /// Run the start pass at the clock's current reading, which becomes time zero.
    pub fn start(reader: R, clock: Arc<ManualClock>, options: &PollOptions) -> Self {
        let epoch = clock.now_ms();
        let mut driver = Driver {
            reader,
            clock,
            epoch,
            now: 0,
            schedule: Schedule::new(options, 0),
            watched: Vec::new(),
        };
        driver.run(Cause::Start);
        driver
    }

    fn run(&mut self, cause: Cause) {
        self.clock.set(self.epoch + self.now as f64);
        let mut pass = Pass::new(cause, self.clock.now_ms());
        self.reader.refresh(&mut pass);
        self.watched = pass.watch;
    }

    fn run_due(&mut self, out: &mut Vec<Cause>) {
        while let Some(cause) = self.schedule.take_due(self.now) {
            self.run(cause);
            out.push(cause);
        }
    }

    /// Let `by` pass. Every pass that falls due runs at its due time, in order; the clock
    /// ends at the new time. Returns the causes of the passes that ran.
    pub fn advance(&mut self, by: Duration) -> Vec<Cause> {
        let target = self.now + millis(by);
        let mut out = Vec::new();
        while let Some(due) = self.schedule.deadline() {
            if due > target {
                break;
            }
            self.now = self.now.max(due);
            self.run_due(&mut out);
        }
        self.now = target;
        self.clock.set(self.epoch + self.now as f64);
        out
    }

    /// A watch fires now. The pass follows after the debounce.
    pub fn watch_event(&mut self) {
        self.schedule.on_watch(self.now);
    }

    /// Run a kicked pass now.
    pub fn kick(&mut self) -> Vec<Cause> {
        self.schedule.on_kick();
        let mut out = Vec::new();
        self.run_due(&mut out);
        out
    }

    /// Milliseconds since the start pass.
    #[must_use]
    pub fn elapsed_ms(&self) -> u64 {
        self.now
    }

    /// What the last pass asked to have watched.
    #[must_use]
    pub fn watched(&self) -> &[PathBuf] {
        &self.watched
    }

    /// The reader.
    #[must_use]
    pub fn reader(&self) -> &R {
        &self.reader
    }

    /// The reader, mutably.
    pub fn reader_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Hand the reader back.
    #[must_use]
    pub fn into_reader(self) -> R {
        self.reader
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Records every pass it is given, and asks for one path to be watched.
    #[derive(Default)]
    struct Recorder {
        passes: Vec<(Cause, f64)>,
        target: Option<PathBuf>,
        sink: Option<Sender<Cause>>,
    }

    impl Refresh for Recorder {
        fn refresh(&mut self, pass: &mut Pass) {
            self.passes.push((pass.cause(), pass.now_ms()));
            if let Some(target) = &self.target {
                pass.watch(target.clone());
            }
            if let Some(sink) = &self.sink {
                let _ = sink.send(pass.cause());
            }
        }
    }

    const EPOCH: f64 = 1_788_800_000_000.0;

    fn driver(options: &PollOptions) -> Driver<Recorder> {
        Driver::start(
            Recorder::default(),
            Arc::new(ManualClock::new(EPOCH)),
            options,
        )
    }

    #[test]
    fn the_floor_fires_every_two_seconds_whatever_else_happens() {
        let mut driver = driver(&PollOptions::default());
        assert_eq!(driver.reader().passes, vec![(Cause::Start, EPOCH)]);
        assert!(driver.advance(Duration::from_millis(1999)).is_empty());
        assert_eq!(
            driver.advance(Duration::from_millis(1)),
            vec![Cause::Timer(0)]
        );
        assert_eq!(
            driver.advance(Duration::from_secs(6)),
            vec![Cause::Timer(0); 3]
        );
        let times: Vec<f64> = driver.reader().passes.iter().map(|p| p.1 - EPOCH).collect();
        assert_eq!(times, vec![0.0, 2000.0, 4000.0, 6000.0, 8000.0]);
    }

    #[test]
    fn a_second_timer_keeps_its_own_period() {
        let options = PollOptions {
            timers: vec![DEFAULT_POLL_INTERVAL, Duration::from_secs(25)],
            ..PollOptions::default()
        };
        let mut driver = driver(&options);
        let causes = driver.advance(Duration::from_secs(50));
        let gates: Vec<f64> = driver
            .reader()
            .passes
            .iter()
            .filter(|p| p.0 == Cause::Timer(1))
            .map(|p| p.1 - EPOCH)
            .collect();
        assert_eq!(gates, vec![25_000.0, 50_000.0]);
        assert_eq!(causes.iter().filter(|c| **c == Cause::Timer(0)).count(), 25);
    }

    #[test]
    fn a_watch_event_brings_the_next_pass_forward_after_the_debounce() {
        let mut driver = driver(&PollOptions::default());
        driver.advance(Duration::from_millis(500));
        driver.watch_event();
        assert!(driver.advance(Duration::from_millis(99)).is_empty());
        assert_eq!(driver.advance(Duration::from_millis(1)), vec![Cause::Watch]);
        // A burst restarts the debounce: one pass, 100 ms after the last event.
        driver.watch_event();
        driver.advance(Duration::from_millis(50));
        driver.watch_event();
        driver.advance(Duration::from_millis(50));
        driver.watch_event();
        assert_eq!(
            driver.advance(Duration::from_millis(100)),
            vec![Cause::Watch]
        );
        // And the floor never moved.
        assert_eq!(
            driver.advance(Duration::from_millis(1200)),
            vec![Cause::Timer(0)]
        );
        assert_eq!(driver.elapsed_ms(), 2000);
    }

    #[test]
    fn a_kick_runs_at_once() {
        let mut driver = driver(&PollOptions::default());
        assert_eq!(driver.kick(), vec![Cause::Kick]);
        assert_eq!(driver.reader().passes.len(), 2);
    }

    #[test]
    fn the_driver_reports_what_the_reader_asked_to_watch() {
        let mut driver = Driver::start(
            Recorder {
                target: Some(PathBuf::from("sessions")),
                ..Recorder::default()
            },
            Arc::new(ManualClock::new(0.0)),
            &PollOptions::default(),
        );
        assert_eq!(driver.watched(), &[PathBuf::from("sessions")]);
        driver.reader_mut().target = None;
        driver.advance(DEFAULT_POLL_INTERVAL);
        assert!(driver.watched().is_empty());
    }

    #[test]
    fn a_timer_that_fell_behind_skips_the_ticks_it_missed() {
        let options = PollOptions::default();
        let mut schedule = Schedule::new(&options, 0);
        assert_eq!(schedule.take_due(9_000), Some(Cause::Timer(0)));
        assert_eq!(schedule.take_due(9_000), None);
        assert_eq!(schedule.deadline(), Some(11_000));
    }

    /// A fake watch: records each target and hands the callback to the test.
    #[derive(Default)]
    struct FakeWatches {
        callbacks: Mutex<Vec<(PathBuf, WatchCallback)>>,
        live: Arc<AtomicUsize>,
        refuse: AtomicBool,
    }

    struct FakeHandle(Arc<AtomicUsize>);

    impl Drop for FakeHandle {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl WatchFactory for FakeWatches {
        fn watch(
            &self,
            target: &Path,
            on_event: WatchCallback,
        ) -> io::Result<Box<dyn WatchHandle>> {
            if self.refuse.load(Ordering::SeqCst) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            self.callbacks
                .lock()
                .unwrap()
                .push((target.to_path_buf(), on_event));
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeHandle(self.live.clone())))
        }
    }

    fn next(rx: &mpsc::Receiver<Cause>) -> Cause {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("a pass within ten seconds")
    }

    #[test]
    fn the_thread_polls_takes_a_watch_and_survives_losing_it() {
        let (tx, rx) = mpsc::channel();
        let factory = Arc::new(FakeWatches::default());
        let poller = Poller::start(
            "poll-test",
            Recorder {
                target: Some(PathBuf::from("target")),
                sink: Some(tx),
                ..Recorder::default()
            },
            Arc::new(SystemClock),
            PollOptions {
                timers: vec![Duration::from_millis(30)],
                debounce: Duration::from_millis(5),
                watch: Some(factory.clone()),
            },
        )
        .unwrap();

        assert_eq!(next(&rx), Cause::Start);
        assert_eq!(next(&rx), Cause::Timer(0));
        assert_eq!(factory.live.load(Ordering::SeqCst), 1, "one watch held");

        // A change event brings a pass forward.
        let callback = factory.callbacks.lock().unwrap()[0].1.clone();
        callback(WatchEvent::Changed);
        while next(&rx) != Cause::Watch {}

        // A failed watch is dropped silently, retried after the next pass, and the poll
        // never stopped.
        callback(WatchEvent::Failed);
        while factory.callbacks.lock().unwrap().len() < 2 {
            next(&rx);
        }
        assert_eq!(factory.live.load(Ordering::SeqCst), 1);

        poller.kick();
        while next(&rx) != Cause::Kick {}

        let reader = poller.stop().expect("the reader comes back");
        assert!(reader.passes.len() >= 4);
        assert_eq!(
            factory.live.load(Ordering::SeqCst),
            0,
            "the watch ends with the poller"
        );
    }

    #[test]
    fn a_resumed_poller_runs_no_second_start_pass_and_holds_the_first_passes_watches() {
        let (tx, rx) = mpsc::channel();
        let factory = Arc::new(FakeWatches::default());
        let mut reader = Recorder {
            target: Some(PathBuf::from("target")),
            sink: Some(tx),
            ..Recorder::default()
        };
        let mut first = Pass::new(Cause::Start, 0.0);
        reader.refresh(&mut first);
        assert_eq!(next(&rx), Cause::Start);
        let poller = Poller::resume(
            "poll-resumed",
            reader,
            Arc::new(SystemClock),
            PollOptions {
                timers: vec![Duration::from_millis(20)],
                debounce: Duration::from_millis(5),
                watch: Some(factory.clone()),
            },
            &first,
        )
        .unwrap();
        assert_eq!(next(&rx), Cause::Timer(0), "the timer, not a second start");
        assert_eq!(
            factory.callbacks.lock().unwrap()[0].0,
            PathBuf::from("target")
        );
        let reader = poller.stop().unwrap();
        assert_eq!(
            reader.passes.iter().filter(|p| p.0 == Cause::Start).count(),
            1
        );
    }

    #[test]
    fn a_watch_that_cannot_be_had_changes_nothing() {
        let (tx, rx) = mpsc::channel();
        let factory = Arc::new(FakeWatches::default());
        factory.refuse.store(true, Ordering::SeqCst);
        let poller = Poller::start(
            "poll-refused",
            Recorder {
                target: Some(PathBuf::from("absent")),
                sink: Some(tx),
                ..Recorder::default()
            },
            Arc::new(SystemClock),
            PollOptions {
                timers: vec![Duration::from_millis(10)],
                debounce: Duration::from_millis(5),
                watch: Some(factory.clone()),
            },
        )
        .unwrap();
        assert_eq!(next(&rx), Cause::Start);
        assert_eq!(next(&rx), Cause::Timer(0));
        assert_eq!(next(&rx), Cause::Timer(0));
        drop(poller);
        assert_eq!(factory.live.load(Ordering::SeqCst), 0);
    }
}
