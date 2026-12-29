//! The machine-wide sandbox slots (issue 504, decision 304): `[resources] sandbox_slots = N` in
//! `config.toml` lets at most N commands that create a local sandbox run on this machine at once.
//! Unset, nothing here touches the disk.
//!
//! A slot is a lock file, `slot-<k>.json` for k in 1..=N, in the per-user local data folder
//! ([`slots_dir`]), never under a base dir or the config dir, so every base dir and config dir of
//! one user on one machine shares them. The file names its holder: the process (pid and start
//! time, so a reused pid isn't mistaken for it), the command line, the task id when there is one,
//! and since when. A command holds one slot from its [`take`] until the [`Slot`] is dropped; inside
//! one thread a second [`take`] while one is held is the same slot, so a command that goes on to
//! another (`task run` to its review, `task loop` to a task's phases) never waits on itself.
//!
//! A command that finds no free slot waits: it writes a ticket in `queue/` (its name sorts by
//! arrival), looks again every [`POLL`], and takes a slot only when fewer older tickets are live
//! than slots are free, so waiting commands start in arrival order. It prints who holds the slot
//! once, and again when the holder changes. `--no-wait` ([`Gate::no_wait`]) refuses instead,
//! naming the holder, without writing anything. A slot or ticket whose process is gone is taken
//! over, a slot with one line naming the dead holder. Ctrl-C while waiting removes this process's
//! ticket (and any slot it holds) and exits. In `task loop` the wait also polls the loop's stop
//! request ([`Gate::stop`], issue 570): a stop gives up the ticket, or the slot just taken, and
//! the command fails with [`Stopped`], having created nothing.
//!
//! `cloud_slots = N` in lathe's config (issue 599, decision 317; its count is the caller's)
//! limits the commands that create a cloud sandbox the same way, in a pool of its own
//! ([`Pool::Cloud`], taken with [`take_cloud`]): its own folder next to the sandbox slots'
//! ([`cloud_slots_dir`]), and its own held slot per thread, so a cloud command and a local one
//! never wait on each other.
//!
//! `[review_slots]` in lathe's config (issue 757, decision 371; the count is the caller's) limits
//! the reviews of one provider the same way, a pool per provider ([`Pool::Review`], taken with
//! [`take_review`], in `review-slots-<provider>` folders next to the sandbox slots'). Unlike the
//! other two it is never unset: the defaults are 1 for OpenAI, 1 for Google and 3 for Anthropic.
//! Only a gate with [`Gate::review_slots`] takes one, so tests never touch the machine's folder
//! unless they ask.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Once, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::GlobalConfig;
use crate::harness::Harness;
use crate::shared::lock;
use crate::shared::process::{Process, ProcessProbe, SystemProbe};
use crate::shared::time::{format_timestamp, now};

/// The environment variable naming the loop's stop file to a command it runs as a child, whose
/// review wait obeys it (issue 757).
pub const REVIEW_STOP_FILE_ENV: &str = "SBXM_LOOP_REVIEW_STOP_FILE";

/// How often a waiting command looks at the slots again.
pub const POLL: Duration = Duration::from_secs(5);

/// The folder of the waiting commands' tickets, inside the slots folder.
const QUEUE: &str = "queue";

/// The provider a review counts against (issue 757): that of its reviewer harness, as
/// [`Harness::provider_secret`] names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenAi,
    Google,
    Anthropic,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::OpenAi, Provider::Google, Provider::Anthropic];

    /// The provider `harness` calls: claude and pi anthropic, codex openai, antigravity google.
    pub fn of(harness: Harness) -> Self {
        match harness.provider_secret() {
            "openai" => Provider::OpenAi,
            "google" => Provider::Google,
            _ => Provider::Anthropic,
        }
    }

    /// Its key in `[review_slots]`.
    pub fn name(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::Google => "google",
            Provider::Anthropic => "anthropic",
        }
    }
}

/// The pools of slots: a command creating local sandboxes takes a sandbox slot, one creating
/// cloud sandboxes a cloud slot, never both; a review takes a review slot of its provider too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pool {
    /// `sandbox_slots` (decision 304).
    Local,
    /// `cloud_slots` (issue 599, decision 317).
    Cloud,
    /// `[review_slots]`, one pool per provider (issue 757).
    Review(Provider),
}

impl Pool {
    /// The setting that sizes it.
    fn setting(self) -> &'static str {
        match self {
            Pool::Local => "sandbox_slots",
            Pool::Cloud => "cloud_slots",
            Pool::Review(_) => "review_slots",
        }
    }

    /// The setting with its value, as a refusal names it.
    fn setting_is(self, count: u32) -> String {
        match self {
            Pool::Review(provider) => {
                format!("[review_slots] {} = {count}", provider.name())
            }
            pool => format!("{} = {count}", pool.setting()),
        }
    }

    /// One of its slots, in messages.
    fn noun(self) -> &'static str {
        match self {
            Pool::Local => "sandbox slot",
            Pool::Cloud => "cloud slot",
            Pool::Review(_) => "review slot",
        }
    }

    /// Its folder's name, inside `<per-user local data folder>/sbxm`.
    fn folder(self) -> &'static str {
        match self {
            Pool::Local => "slots",
            Pool::Cloud => "cloud-slots",
            Pool::Review(Provider::OpenAi) => "review-slots-openai",
            Pool::Review(Provider::Google) => "review-slots-google",
            Pool::Review(Provider::Anthropic) => "review-slots-anthropic",
        }
    }

    /// The file that holds its setting, as a message names it.
    fn file(self) -> &'static str {
        match self {
            Pool::Local => "config.toml",
            Pool::Cloud | Pool::Review(_) => "lathe's config.toml",
        }
    }

    fn real_dir(self) -> Result<PathBuf> {
        self.dir_in(dirs::data_local_dir())
    }

    /// Its folder inside `local_data`, the per-user local data folder if there is one.
    fn dir_in(self, local_data: Option<PathBuf>) -> Result<PathBuf> {
        local_data
            .map(|dir| dir.join("sbxm").join(self.folder()))
            .with_context(|| {
                // Without `[review_slots]` the default counts apply, so a review still needs
                // its folder; the other two pools have no limit when their key is unset.
                let fix = match self {
                    Pool::Review(_) => "a review can't run without it".to_owned(),
                    Pool::Local | Pool::Cloud => format!(
                        "delete {} from {} to run without a limit",
                        self.setting(),
                        self.file()
                    ),
                };
                format!(
                    "cannot find the per-user local data folder the {}s live in; {fix}",
                    self.noun()
                )
            })
    }
}

/// `<per-user local data folder>/sbxm/slots` (`%LOCALAPPDATA%\sbxm\slots` on Windows).
pub fn slots_dir() -> Result<PathBuf> {
    Pool::Local.real_dir()
}

/// `<per-user local data folder>/sbxm/cloud-slots`, next to [`slots_dir`].
pub fn cloud_slots_dir() -> Result<PathBuf> {
    Pool::Cloud.real_dir()
}

/// What a sandbox-creating command takes its slot with; tests replace the folder, the probe, the
/// waiting and the files' registry.
#[derive(Clone)]
pub struct Gate {
    /// The sandbox slots folder; `None` is [`slots_dir`]. The cloud slots live next to it, in
    /// `cloud-slots`.
    pub dir: Option<PathBuf>,
    /// `--no-wait`: refuse at once instead of waiting for a free slot.
    pub no_wait: bool,
    /// Whether a review takes a review slot (issue 757): on for the real commands' gates, off
    /// for [`Gate::default`], so a test that doesn't ask for it never touches the machine's
    /// slots folder.
    pub review_slots: bool,
    pub probe: Arc<dyn ProcessProbe>,
    /// How a waiting command waits between two looks.
    pub sleep: Arc<dyn Fn(Duration) + Send + Sync>,
    /// The command line a slot file names.
    pub command: String,
    /// Whether a wait catches Ctrl-C to remove this process's files before it exits (the real
    /// command; never in tests, which share one process).
    pub catch_ctrl_c: bool,
    /// The files this process wrote, removed on Ctrl-C.
    pub registry: Arc<Registry>,
    /// `task loop`'s stop request (issue 570): asked before the wait, at each look while waiting
    /// and once more after the slot is taken; when it says stop, the ticket and the slot are given
    /// up and [`take`] fails with [`Stopped`]. `None` for every other command.
    pub stop: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// The loop's stop request as a review's wait sees it (issue 757): asked only once the review
    /// has to wait, never before a free slot is taken, since a stop lets a running task finish
    /// (decision 317(12)). Set for every command a loop runs, whether or not its sandbox and cloud
    /// slot waits obey [`Gate::stop`].
    pub review_stop: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Default for Gate {
    fn default() -> Self {
        Gate {
            dir: None,
            no_wait: false,
            review_slots: false,
            probe: Arc::new(SystemProbe),
            sleep: Arc::new(std::thread::sleep),
            command: command_line(),
            catch_ctrl_c: false,
            registry: Arc::clone(&GLOBAL),
            stop: None,
            review_stop: None,
        }
    }
}

impl Gate {
    /// The real command's gate, with `--no-wait` as given.
    pub fn real(no_wait: bool) -> Self {
        let gate = Gate {
            no_wait,
            review_slots: true,
            catch_ctrl_c: true,
            ..Gate::default()
        };
        match std::env::var_os(REVIEW_STOP_FILE_ENV) {
            Some(file) => gate.review_stopped_by_file(PathBuf::from(file)),
            None => gate,
        }
    }

    /// `self`, whose review wait also ends once `file` exists: the loop's stop file.
    pub fn review_stopped_by_file(mut self, file: PathBuf) -> Self {
        if file.as_os_str().is_empty() {
            return self;
        }
        let before = self.review_stop.take();
        self.review_stop = Some(Arc::new(move || {
            before.as_ref().is_some_and(|stop| stop()) || fs::symlink_metadata(&file).is_ok()
        }));
        self
    }

    fn dir(&self, pool: Pool) -> Result<PathBuf> {
        match (&self.dir, pool) {
            (Some(dir), Pool::Local) => Ok(dir.clone()),
            (Some(dir), pool) => Ok(dir.with_file_name(pool.folder())),
            (None, pool) => pool.real_dir(),
        }
    }

    /// Whether the loop this command runs in asked to stop.
    fn stop_asked(&self, pool: Pool) -> bool {
        let stop = match pool {
            Pool::Review(_) => &self.review_stop,
            _ => &self.stop,
        };
        stop.as_ref().is_some_and(|stop| stop())
    }
}

/// [`take`] given up on `task loop`'s stop request (issue 570): no slot is held, no ticket is
/// left, and nothing was created.
#[derive(Debug, Default)]
pub struct Stopped {
    /// For a review's wait (issue 757): the command that goes on with its task, which exists and
    /// is left as it is.
    pub resume: Option<String>,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.resume {
            Some(resume) => write!(
                f,
                "stopped on request while waiting for a review slot; the task is saved, continue it with `{resume}`"
            ),
            None => f.write_str("stopped on request while waiting for a slot; nothing was created"),
        }
    }
}

impl std::error::Error for Stopped {}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate")
            .field("dir", &self.dir)
            .field("no_wait", &self.no_wait)
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

/// The running program's name and this process's arguments.
fn command_line() -> String {
    std::iter::once(program_name(std::env::current_exe().ok().as_deref()))
        .chain(std::env::args().skip(1))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The file name of the executable at `exe`, without its folder and without `.exe` in any case;
/// `sbxm` when there is none to read.
fn program_name(exe: Option<&Path>) -> String {
    let name = exe.and_then(|exe| {
        if exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            exe.file_stem()
        } else {
            exe.file_name()
        }
    });
    name.map_or_else(|| "sbxm".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// What a slot file and a ticket hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    #[serde(flatten)]
    pub process: Process,
    /// Tells two files of one process apart, so a file is only ever removed by what made it.
    pub token: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// When it took the slot or started waiting.
    pub since: String,
}

impl Holder {
    /// `<command> (task <id>, process <pid>, since <time>)`.
    pub fn describe(&self) -> String {
        let task = self
            .task
            .as_ref()
            .map(|id| format!("task {id}, "))
            .unwrap_or_default();
        format!(
            "{} ({task}process {}, since {})",
            self.command, self.process.pid, self.since
        )
    }
}

/// The slot and ticket files this process wrote and still owns, so a Ctrl-C can remove them
/// before the process exits ([`release_all`]).
#[derive(Debug, Default)]
pub struct Registry(Mutex<Vec<(PathBuf, String)>>);

impl Registry {
    fn add(&self, path: &Path, me: &str) {
        if let Ok(mut files) = self.0.lock() {
            files.push((path.to_owned(), me.to_owned()));
        }
    }

    fn forget(&self, path: &Path) {
        if let Ok(mut files) = self.0.lock() {
            files.retain(|(p, _)| p != path);
        }
    }

    /// Removes every file still registered that still holds what this process wrote.
    pub fn release(&self) {
        let files = match self.0.lock() {
            Ok(mut files) => std::mem::take(&mut *files),
            Err(_) => return,
        };
        for (path, me) in files {
            remove_if_mine(&path, &me);
        }
    }
}

static GLOBAL: LazyLock<Arc<Registry>> = LazyLock::new(Arc::default);

/// The slot waits of this process now, for Ctrl-C's message (issue 785): one lock holds the
/// count and the review commands, so the handler never sees a review wait half registered.
static WAITS: Mutex<Waits> = Mutex::new(Waits {
    ordinary: 0,
    reviews: Vec::new(),
});

struct Waits {
    /// Waits for a slot whose task doesn't exist yet: Ctrl-C ends them with nothing created.
    ordinary: usize,
    /// The resume commands of the review waits: their tasks exist, so Ctrl-C says how to go on.
    reviews: Vec<String>,
}

fn waits() -> std::sync::MutexGuard<'static, Waits> {
    WAITS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Test only: runs while a wait is being registered (the lock held), for the review wait whose
/// resume command it was set for, so a test can read the waits from another thread mid-way.
#[cfg(test)]
type RegisterHook = Option<(String, Box<dyn Fn() + Send>)>;

#[cfg(test)]
static REGISTER_HOOK: Mutex<RegisterHook> = Mutex::new(None);

#[cfg(test)]
fn register_hook(resume: Option<&str>) {
    let hook = REGISTER_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((only, hook)) = hook.as_ref()
        && Some(only.as_str()) == resume
    {
        hook();
    }
}

/// What Ctrl-C says about the waits in progress, from one look at them.
fn interrupt_messages() -> Vec<String> {
    let waits = waits();
    let mut lines: Vec<String> = waits
        .reviews
        .iter()
        .map(|resume| {
            format!(
                "stopped while waiting for a review slot; the task is saved, continue it with `{resume}`"
            )
        })
        .collect();
    if waits.ordinary > 0 {
        lines.push("stopped while waiting for a slot; nothing was created".to_owned());
    }
    lines
}

/// Removes this process's slot and ticket files (the real gates'): what Ctrl-C does before the
/// process exits, here or in `task loop`'s own handler.
pub fn release_all() {
    GLOBAL.release();
}

fn remove_if_mine(path: &Path, me: &str) {
    if fs::read_to_string(path).is_ok_and(|text| text == me) {
        let _ = fs::remove_file(path);
    }
}

/// A file made with `create_new` that this process owns until it is dropped.
#[derive(Debug)]
struct Owned {
    path: PathBuf,
    me: String,
    registry: Arc<Registry>,
}

impl Owned {
    fn create(path: &Path, me: &str, registry: &Arc<Registry>) -> std::io::Result<Self> {
        let mut file = lock::create_new_file(path)?;
        if let Err(e) = file.write_all(me.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        registry.add(path, me);
        Ok(Owned {
            path: path.to_owned(),
            me: me.to_owned(),
            registry: Arc::clone(registry),
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.registry.forget(&self.path);
        remove_if_mine(&self.path, &self.me);
    }
}

/// A command's sandbox slot, given back when the last handle to it is dropped (on return, an
/// error or a panic). Empty when `sandbox_slots` is unset.
#[derive(Debug)]
pub struct Slot(Option<Arc<Owned>>);

impl Slot {
    /// No slot: for a command that takes none (a cloud task, no limit set).
    pub fn none() -> Self {
        Slot(None)
    }

    /// The slot file this handle keeps, if any.
    pub fn path(&self) -> Option<&Path> {
        self.0.as_deref().map(|owned| owned.path.as_path())
    }
}

thread_local! {
    /// The slot of each pool this thread's command holds, so a nested take is the same slot.
    static HELD: RefCell<[Weak<Owned>; 5]> = const {
        RefCell::new([Weak::new(), Weak::new(), Weak::new(), Weak::new(), Weak::new()])
    };
    /// The slots this thread took while a [`Hold`] lives, and how many holds are open.
    static KEPT: RefCell<(usize, Vec<Arc<Owned>>)> = const { RefCell::new((0, Vec::new())) };
}

/// While it lives, every slot this thread takes stays held, also once the step that took it has
/// ended (issue 599). A command made of steps that each check their own inputs before taking the
/// slot (`task run`: a start, then a review) holds one, so its first step's slot carries on
/// through the rest, and no other command takes it in between.
#[derive(Debug)]
pub struct Hold(());

/// Opens a [`Hold`].
pub fn hold() -> Hold {
    KEPT.with(|kept| kept.borrow_mut().0 += 1);
    Hold(())
}

impl Drop for Hold {
    fn drop(&mut self) {
        let given_back = KEPT.with(|kept| {
            let mut kept = kept.borrow_mut();
            kept.0 -= 1;
            match kept.0 {
                0 => std::mem::take(&mut kept.1),
                _ => Vec::new(),
            }
        });
        drop(given_back);
    }
}

fn held_index(pool: Pool) -> usize {
    match pool {
        Pool::Local => 0,
        Pool::Cloud => 1,
        Pool::Review(Provider::OpenAi) => 2,
        Pool::Review(Provider::Google) => 3,
        Pool::Review(Provider::Anthropic) => 4,
    }
}

/// Takes a sandbox slot for the command `gate` describes, working on `task` when it has one:
/// nothing when `sandbox_slots` is unset, the slot already held when this thread holds one, a free
/// slot at once, and otherwise waits for one (or, with `--no-wait`, refuses), printing to `warn`.
pub fn take(
    config: &GlobalConfig,
    gate: &Gate,
    task: Option<&str>,
    warn: &mut dyn Write,
) -> Result<Slot> {
    // On a cloud-only PC (decision 353) a wait would never end.
    config.require_local()?;
    take_in(
        Pool::Local,
        true,
        config.resources.sandbox_slots,
        gate,
        task,
        None,
        warn,
    )
}

/// [`take`] for one step of a command, given back when the returned handle drops even while a
/// [`Hold`] is open: a cloud task's host-tier gates (decision 317(5)), which must not keep the
/// sandbox slot through the review that follows them.
pub fn take_for_step(
    config: &GlobalConfig,
    gate: &Gate,
    task: Option<&str>,
    warn: &mut dyn Write,
) -> Result<Slot> {
    // A cloud-only PC has no local sandbox a host build could run next to, so none is held.
    if config.cloud_only() {
        return Ok(Slot::none());
    }
    take_in(
        Pool::Local,
        false,
        config.resources.sandbox_slots,
        gate,
        task,
        None,
        warn,
    )
}

/// [`take`] for a command that creates cloud sandboxes: a slot of `count`, which is
/// `cloud_slots`, nothing when it is `None` (issue 599).
pub fn take_cloud(
    count: Option<u32>,
    gate: &Gate,
    task: Option<&str>,
    warn: &mut dyn Write,
) -> Result<Slot> {
    take_in(Pool::Cloud, true, count, gate, task, None, warn)
}

/// [`take`] for one review, in the pool of its reviewer's provider (issue 757): a slot of
/// `count`, the provider's `[review_slots]`, waiting in arrival order when they are all held. Given back when the
/// returned handle drops, also inside a [`Hold`]. Nothing when `gate` doesn't take review slots.
/// `resume` is the command that goes on with the task if the slot is refused (`--no-wait`). A stop
/// ([`Gate::review_stop`]) ends only a wait, and the task is left as it is, to be resumed.
pub fn take_review(
    count: u32,
    gate: &Gate,
    harness: Harness,
    task: Option<&str>,
    resume: &str,
    warn: &mut dyn Write,
) -> Result<Slot> {
    if !gate.review_slots {
        return Ok(Slot(None));
    }
    take_in(
        Pool::Review(Provider::of(harness)),
        false,
        Some(count),
        gate,
        task,
        Some(resume),
        warn,
    )
}

/// `kept_by_hold`: whether an open [`Hold`] keeps the slot past the returned handle.
fn take_in(
    pool: Pool,
    kept_by_hold: bool,
    count: Option<u32>,
    gate: &Gate,
    task: Option<&str>,
    resume: Option<&str>,
    warn: &mut dyn Write,
) -> Result<Slot> {
    let Some(slots) = count else {
        return Ok(Slot(None));
    };
    if let Some(held) = HELD.with(|held| held.borrow()[held_index(pool)].upgrade()) {
        return Ok(Slot(Some(held)));
    }
    // A review is let through while a slot is free, stop or not: only a wait ends on a stop.
    if !matches!(pool, Pool::Review(_)) && gate.stop_asked(pool) {
        return Err(Stopped::default().into());
    }
    let dir = gate.dir(pool)?;
    let queue = dir.join(QUEUE);
    fs::create_dir_all(&queue).with_context(|| {
        format!(
            "cannot create the {}s folder {}",
            pool.noun(),
            queue.display()
        )
    })?;
    let me = serde_json::to_string(&Holder {
        process: Process::current(&*gate.probe),
        token: lock::token(),
        command: gate.command.clone(),
        task: task.map(str::to_owned),
        since: format_timestamp(now()),
    })?;
    let slots = Slots {
        pool,
        dir: &dir,
        count: slots,
        gate,
        me: &me,
        resume,
    };
    let owned = if gate.no_wait {
        slots.take_now(warn)?
    } else {
        slots.wait(warn)?
    };
    // A stop that came in as the slot was taken: given back before anything is created.
    if !matches!(pool, Pool::Review(_)) && gate.stop_asked(pool) {
        drop(owned);
        return Err(Stopped::default().into());
    }
    let owned = Arc::new(owned);
    HELD.with(|held| held.borrow_mut()[held_index(pool)] = Arc::downgrade(&owned));
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept_by_hold && kept.0 > 0 {
            kept.1.push(Arc::clone(&owned));
        }
    });
    Ok(Slot(Some(owned)))
}

/// The state of each slot that has a file, by its number.
type States = std::collections::BTreeMap<u32, State>;

/// What one slot file says now.
enum State {
    Free,
    /// Its holder is gone; the text is what to take over.
    Stale(Holder, String),
    Held(Holder),
    /// Not readable as a holder (being written, or left half-written): its text.
    Unreadable(String),
}

impl State {
    fn is_free(&self) -> bool {
        matches!(self, State::Free | State::Stale(..))
    }
}

/// The slots of one folder, as one command sees them.
struct Slots<'a> {
    pool: Pool,
    dir: &'a Path,
    count: u32,
    gate: &'a Gate,
    /// The holder this command writes.
    me: &'a str,
    /// What to run to go on with the task a refused review belongs to (issue 757): it exists
    /// already, so the command that made it can't be run again.
    resume: Option<&'a str>,
}

impl Slots<'_> {
    fn path(&self, k: u32) -> PathBuf {
        self.dir.join(format!("slot-{k}.json"))
    }

    /// What a wait ended by a stop request fails with: a review's names how to go on.
    fn stopped(&self) -> Stopped {
        Stopped {
            resume: self.resume.map(str::to_owned),
        }
    }

    fn state(&self, k: u32) -> Result<State> {
        let path = self.path(k);
        let text = match lock::read_file(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State::Free),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        Ok(match serde_json::from_str::<Holder>(&text) {
            Ok(holder) if holder.process.alive(&*self.gate.probe) => State::Held(holder),
            Ok(holder) => State::Stale(holder, text),
            Err(_) => State::Unreadable(text),
        })
    }

    /// The numbers of the slot files in the folder that belong to this pool (1 to its count),
    /// found by listing the folder, so a pool of any size costs what is in it, never its count.
    fn existing(&self) -> Result<Vec<u32>> {
        let entries = match fs::read_dir(self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read {}", self.dir.display()));
            }
        };
        let mut found = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if let Some(k) = name
                .strip_prefix("slot-")
                .and_then(|rest| rest.strip_suffix(".json"))
                .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u32>().ok())
                && (1..=self.count).contains(&k)
            {
                found.push(k);
            }
        }
        found.sort_unstable();
        // Two names can parse to one slot (`slot-1.json`, `slot-01.json`): read it once.
        found.dedup();
        Ok(found)
    }

    /// The state of every slot that has a file; a slot with none is free. A slot still unreadable
    /// with the very text `unreadable` held for it at the last look is left by a command that
    /// died writing it, and counts as stale.
    fn states(&self, unreadable: &mut HashMap<u32, String>) -> Result<States> {
        let mut states = States::new();
        let found = self.existing()?;
        unreadable.retain(|k, _| found.contains(k));
        for k in found {
            let state = match self.state(k)? {
                State::Free => continue,
                State::Unreadable(text) if unreadable.get(&k) == Some(&text) => {
                    State::Stale(dead_unreadable(&self.path(k)), text)
                }
                State::Unreadable(text) => {
                    unreadable.insert(k, text.clone());
                    State::Unreadable(text)
                }
                state => {
                    unreadable.remove(&k);
                    state
                }
            };
            states.insert(k, state);
        }
        Ok(states)
    }

    /// The live holders of the slots that have a file, for `sbxm status`: each file is read on its
    /// own, so one that can't be read (not UTF-8, say) hides no other. Reads only.
    fn holders(&self) -> Vec<Holder> {
        let mut found = Vec::new();
        for k in self.existing().unwrap_or_default() {
            if let Ok(State::Held(holder)) = self.state(k) {
                found.push(holder);
            }
        }
        found
    }

    /// How many slots are free in `states`.
    fn free(&self, states: &States) -> u64 {
        let used = states.values().filter(|s| !s.is_free()).count() as u64;
        u64::from(self.count).saturating_sub(used)
    }

    /// Tries to take slot `k`, taking over a stale holder (one line on `warn`); `None` when
    /// another command has it.
    fn try_take(&self, k: u32, state: &State, warn: &mut dyn Write) -> Result<Option<Owned>> {
        let path = self.path(k);
        if let State::Stale(_, text) = state {
            lock::take_over_stale_file(&path, text)?;
        }
        match Owned::create(&path, self.me, &self.gate.registry) {
            Ok(owned) => {
                if let State::Stale(dead, _) = state {
                    writeln!(
                        warn,
                        "took over {} {k} of {}, which is no longer running",
                        self.pool.noun(),
                        dead.describe()
                    )?;
                }
                Ok(Some(owned))
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot create {}", path.display())),
        }
    }

    /// Takes the first free slot of `states`, if any: one with no file is free, so the walk
    /// from slot 1 ends within the number of files in the folder.
    fn take_free(&self, states: &States, warn: &mut dyn Write) -> Result<Option<Owned>> {
        for k in 1..=self.count {
            let state = states.get(&k).unwrap_or(&State::Free);
            if state.is_free()
                && let Some(owned) = self.try_take(k, state, warn)?
            {
                return Ok(Some(owned));
            }
        }
        Ok(None)
    }

    /// The one admission rule, waiting or not: a free slot, but only while the commands in line
    /// before this one (`ahead`) leave one free for it, so they keep their turn (decision 304).
    fn take_admitted(
        &self,
        states: &States,
        ahead: &[Holder],
        warn: &mut dyn Write,
    ) -> Result<Option<Owned>> {
        if (ahead.len() as u64) < self.free(states) {
            return self.take_free(states, warn);
        }
        Ok(None)
    }

    /// `--no-wait`: a free slot that the waiting commands in line leave over, or a refusal naming the
    /// holder, writing nothing.
    fn take_now(&self, warn: &mut dyn Write) -> Result<Owned> {
        let ahead = live_tickets(&self.dir.join(QUEUE), None, &*self.gate.probe, true)?;
        let states = self.states(&mut HashMap::new())?;
        if let Some(owned) = self.take_admitted(&states, &ahead, warn)? {
            return Ok(owned);
        }
        let why = blocker(&states, &ahead)
            .unwrap_or_else(|| "another command taking the last one".to_owned());
        if let Some(resume) = self.resume {
            bail!(
                "no free {} ({} in {}): {why}; once it ends, continue this task with \
                 `{resume}` (without --no-wait, it waits for a slot)",
                self.pool.noun(),
                self.pool.setting_is(self.count),
                self.pool.file()
            )
        }
        bail!(
            "no free {} ({} in {}): {why}; run this command again once it ends, or \
             without --no-wait to wait for a slot",
            self.pool.noun(),
            self.pool.setting_is(self.count),
            self.pool.file()
        )
    }

    /// Waits in line for a free slot, saying who holds it once per holder.
    fn wait(&self, warn: &mut dyn Write) -> Result<Owned> {
        let queue = self.dir.join(QUEUE);
        let name = ticket_name();
        let ticket = Owned::create(&queue.join(&name), self.me, &self.gate.registry)
            .with_context(|| format!("cannot write a ticket in {}", queue.display()))?;
        let _waiting = Waiting::start(self.resume);
        let mut unreadable = HashMap::new();
        let mut shown: Option<String> = None;
        let mut waited = false;
        loop {
            let ahead = live_tickets(&queue, Some(&name), &*self.gate.probe, true)?;
            let states = self.states(&mut unreadable)?;
            if let Some(owned) = self.take_admitted(&states, &ahead, warn)? {
                drop(ticket);
                // A review that waited gives the slot up to a stop that came as it freed; one
                // admitted at the first look never does.
                if waited && self.gate.stop_asked(self.pool) {
                    drop(owned);
                    return Err(self.stopped().into());
                }
                return Ok(owned);
            }
            if let Some(why) = blocker(&states, &ahead)
                && shown.as_ref() != Some(&why)
            {
                writeln!(warn, "waiting for a {}: {why}", self.pool.noun())?;
                shown = Some(why);
            }
            // Dropping the ticket gives up this command's place in line.
            if self.gate.stop_asked(self.pool) {
                return Err(self.stopped().into());
            }
            if self.gate.catch_ctrl_c {
                catch_ctrl_c();
            }
            waited = true;
            (self.gate.sleep)(POLL);
        }
    }
}

/// Counts this thread as waiting while it lives, and a review's wait keeps its resume command
/// for Ctrl-C's message.
struct Waiting(Option<String>);

impl Waiting {
    fn start(resume: Option<&str>) -> Self {
        let mut waits = waits();
        #[cfg(test)]
        register_hook(resume);
        match resume {
            Some(resume) => waits.reviews.push(resume.to_owned()),
            None => waits.ordinary += 1,
        }
        Waiting(resume.map(str::to_owned))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waits = waits();
        match &self.0 {
            Some(resume) => {
                if let Some(at) = waits.reviews.iter().position(|r| r == resume) {
                    waits.reviews.remove(at);
                }
            }
            None => waits.ordinary -= 1,
        }
    }
}

/// Ctrl-C (installed once, by the first real wait): removes this process's slot and ticket files,
/// then exits. In `task loop`, whose own handler is installed first, that handler does it.
fn catch_ctrl_c() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = ctrlc::set_handler(|| {
            release_all();
            for line in interrupt_messages() {
                crate::screen::eprintln(&line);
            }
            std::process::exit(130);
        });
    });
}

/// The holder a slot file left unreadable is named by: none is known.
fn dead_unreadable(path: &Path) -> Holder {
    Holder {
        process: Process {
            pid: 0,
            started_at: String::new(),
        },
        token: String::new(),
        command: format!("an unreadable {}", path.display()),
        task: None,
        since: "unknown".to_owned(),
    }
}

/// What keeps a command from a slot: the first live holder, else the first command in line.
fn blocker(states: &States, ahead: &[Holder]) -> Option<String> {
    states
        .values()
        .find_map(|state| match state {
            State::Held(holder) => Some(format!("held by {}", holder.describe())),
            _ => None,
        })
        .or_else(|| {
            ahead
                .first()
                .map(|holder| format!("{} is waiting ahead of it", holder.describe()))
        })
}

/// A ticket's name: the time it was made in nanoseconds, zero-padded so names sort by arrival,
/// then the pid and a counter, so two tickets made at once still differ.
fn ticket_name() -> String {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{nanos:032}-{:010}-{:06}.json",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The live tickets in `queue` older than `mine` (all of them for `None`), oldest first. A ticket
/// whose process is gone is skipped, and removed with `prune`; one not readable yet is still being
/// written, by a command that came after this look.
fn live_tickets(
    queue: &Path,
    mine: Option<&str>,
    probe: &dyn ProcessProbe,
    prune: bool,
) -> Result<Vec<Holder>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(queue).with_context(|| format!("cannot read {}", queue.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") && mine.is_none_or(|mine| name.as_str() < mine) {
            names.push(name);
        }
    }
    names.sort();
    let mut live = Vec::new();
    for name in names {
        let path = queue.join(&name);
        let Ok(text) = lock::read_file(&path) else {
            continue;
        };
        let Ok(holder) = serde_json::from_str::<Holder>(&text) else {
            continue;
        };
        if holder.process.alive(probe) {
            live.push(holder);
        } else if prune {
            remove_if_mine(&path, &text);
        }
    }
    Ok(live)
}

/// Who holds the `count` sandbox slots of `gate`'s folder now, in one line for `sbxm status`.
/// Reads only.
pub fn status_line(count: u32, gate: &Gate) -> String {
    status_line_in(Pool::Local, count, gate)
}

/// [`status_line`] for the `count` cloud slots (issue 599).
pub fn cloud_status_line(count: u32, gate: &Gate) -> String {
    status_line_in(Pool::Cloud, count, gate)
}

fn status_line_in(pool: Pool, count: u32, gate: &Gate) -> String {
    let mut line = format!("{}s: ", pool.noun());
    if pool == Pool::Local && count == 0 {
        line.push_str("none, sandbox_slots = 0 (this PC runs no local sandboxes)");
        return line;
    }
    let Ok(dir) = gate.dir(pool) else {
        line.push_str(&format!("{count}, in a folder that can't be found"));
        return line;
    };
    let slots = Slots {
        pool,
        dir: &dir,
        count,
        gate,
        me: "",
        resume: None,
    };
    let holders: Vec<String> = slots.holders().iter().map(Holder::describe).collect();
    line.push_str(&format!("{} of {count} held", holders.len()));
    if !holders.is_empty() {
        line.push_str(&format!(" by {}", holders.join("; ")));
    }
    let waiting = live_tickets(&dir.join(QUEUE), None, &*gate.probe, false).map_or(0, |t| t.len());
    if waiting > 0 {
        line.push_str(&format!(", {waiting} waiting"));
    }
    line
}

/// Every provider's review slots in use, in one line for `sbxm status` (issue 757), and the
/// tasks whose review waits for one: `review slots: openai 1 of 1, google 0 of 1, anthropic 0 of
/// 3; waiting: issue-7 (openai)`. Reads only.
pub fn review_status_line(counts: impl Fn(Provider) -> u32, gate: &Gate) -> String {
    let mut used = Vec::new();
    let mut waiting = Vec::new();
    for provider in Provider::ALL {
        let pool = Pool::Review(provider);
        let count = counts(provider);
        let Ok(dir) = gate.dir(pool) else {
            used.push(format!(
                "{} {count}, in a folder that can't be found",
                provider.name()
            ));
            continue;
        };
        let slots = Slots {
            pool,
            dir: &dir,
            count,
            gate,
            me: "",
            resume: None,
        };
        let held = slots.holders().len();
        used.push(format!("{} {held} of {count}", provider.name()));
        let tickets = live_tickets(&dir.join(QUEUE), None, &*gate.probe, false).unwrap_or_default();
        for ticket in tickets {
            let task = ticket.task.as_deref().unwrap_or("a review");
            waiting.push(format!("{task} ({})", provider.name()));
        }
    }
    let mut line = format!("review slots: {}", used.join(", "));
    if !waiting.is_empty() {
        line.push_str(&format!("; waiting: {}", waiting.join(", ")));
    }
    line
}

#[cfg(test)]
mod program_name_tests {
    use super::*;

    #[test]
    fn a_program_is_named_by_its_file_without_folder_or_exe() {
        for (file, name) in [
            ("lathe", "lathe"),
            ("lathe.exe", "lathe"),
            ("LATHE.EXE", "LATHE"),
            ("sbxm-95e2c1f.exe", "sbxm-95e2c1f"),
            ("sbxm-1.2", "sbxm-1.2"),
            ("sbxm-1.2.exe", "sbxm-1.2"),
        ] {
            assert_eq!(program_name(Some(Path::new(file))), name, "{file}");
        }
        let nested = Path::new("Program Files")
            .join("my tools.d")
            .join("lathe.exe");
        assert_eq!(program_name(Some(&nested)), "lathe");
        assert_eq!(program_name(None), "sbxm");
    }
}

#[cfg(test)]
mod ctrl_c_tests {
    use super::*;

    /// Issue 785, review M-1 and S-2: Ctrl-C's read, made by another thread while a review wait
    /// registers (after a sandbox wait ended), sees the saved task and never a wait with nothing
    /// created; once the wait ends it sees no wait.
    #[test]
    fn a_review_wait_registering_is_never_seen_as_an_ordinary_one() {
        let resume = "sbxm task resume --issue 785001";
        drop(Waiting::start(None));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let blocked = Arc::new(Mutex::new(None));
        let blocked_in = Arc::clone(&blocked);
        let reader: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::default();
        let reader_in = Arc::clone(&reader);
        *REGISTER_HOOK.lock().unwrap() = Some((
            resume.to_owned(),
            Box::new(move || {
                let log = Arc::clone(&log);
                let (tx, rx) = std::sync::mpsc::channel();
                let handle = std::thread::spawn(move || {
                    // The reader's first look at the lock, made while registration holds it.
                    let wait_blocked =
                        matches!(WAITS.try_lock(), Err(std::sync::TryLockError::WouldBlock));
                    tx.send(wait_blocked).unwrap();
                    log.lock().unwrap().extend(interrupt_messages());
                });
                *reader_in.lock().unwrap() = Some(handle);
                *blocked_in.lock().unwrap() = rx.recv().ok();
            }),
        ));
        let waiting = Waiting::start(Some(resume));
        *REGISTER_HOOK.lock().unwrap() = None;
        let handle = reader.lock().unwrap().take().expect("the hook ran");
        handle.join().unwrap();
        assert_eq!(
            *blocked.lock().unwrap(),
            Some(true),
            "the reader's try_lock must meet the lock registration holds"
        );
        let lines = seen.lock().unwrap().clone();
        assert!(lines.iter().any(|l| l.contains(resume)), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l.contains("nothing was created")),
            "{lines:?}"
        );
        drop(waiting);
        assert!(!interrupt_messages().iter().any(|l| l.contains(resume)));
    }
}

#[cfg(test)]
mod missing_data_folder_tests {
    use super::*;

    /// Issue 815: a review can't run without its slot folder, and deleting `[review_slots]` only
    /// restores the default counts, so its pools never advise it.
    #[test]
    fn each_pool_says_what_to_do_without_a_local_data_folder() {
        let lead = "cannot find the per-user local data folder the";
        let review = format!("{lead} review slots live in; a review can't run without it");
        let local = format!(
            "{lead} sandbox slots live in; delete sandbox_slots from config.toml to run without a limit"
        );
        let cloud = format!(
            "{lead} cloud slots live in; delete cloud_slots from lathe's config.toml to run without a limit"
        );
        for (pool, message) in [
            (Pool::Local, &local),
            (Pool::Cloud, &cloud),
            (Pool::Review(Provider::OpenAi), &review),
            (Pool::Review(Provider::Google), &review),
            (Pool::Review(Provider::Anthropic), &review),
        ] {
            let error = pool.dir_in(None).unwrap_err();
            assert_eq!(&error.to_string(), message, "{pool:?}");
        }
    }
}
