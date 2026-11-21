//! Rescanning plugins without loading them into the host.
//!
//! Finding out what a VST3 bundle contains, and which chain widths a plugin
//! can run at, means loading the plugin's code. Plugins run code as they
//! load: they start threads, open files and network sockets, check licences.
//! Some of that code is broken, and a plugin that has been loaded can't be
//! unloaded. A host that loaded every installed plugin to look at it would
//! carry hundreds of them for the rest of the show, and one plugin crashing
//! as it loads would take the host and the audio down with it.
//!
//! So the host never loads a plugin just to look at it. A [`Rescan`] runs
//! *scanner processes*: the host's own program started again with
//! [`WORKER_FLAG`], each given a few bundles or plugins to look at. A scanner
//! reports on each one as it goes and exits when it is done. If it crashes
//! or stops answering, the bundle or plugin it was loading is reported as
//! failed and the rest are given to a fresh scanner. The host keeps running
//! the audio and the interface throughout, and saves each result as it comes
//! in, so an interrupted rescan picks up where it stopped.
//!
//! The programs that can be started as scanners call [`serve_if_worker`]
//! first thing in `main`.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use olh_core::builtin;
use olh_core::plugin::{PluginDescriptor, PluginFormat, PluginLoader, Widths};
use serde::{Deserialize, Serialize};

use crate::{vst3, widths, HostLoader};

/// The first argument that makes a program serve as a scanner.
pub const WORKER_FLAG: &str = "--olh-scan-worker";

/// Starts every line a scanner reports on.
const REPORT_PREFIX: &str = "OLH-SCAN ";

/// How much of what a scanner writes to its error output is kept, from the
/// end, to explain a crash in the log.
const KEPT_ERROR_OUTPUT: usize = 4096;

/// Something for a scanner to look at.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Task {
    /// Load a VST3 bundle, list the plugins in it and ask each its widths.
    Bundle { path: PathBuf },
    /// Load one plugin and ask it its widths.
    Probe { plugin: PluginDescriptor },
}

impl Task {
    fn name(&self) -> String {
        match self {
            Task::Bundle { path } => bundle_name(path),
            Task::Probe { plugin } => plugin.name.clone(),
        }
    }
}

fn bundle_name(path: &Path) -> String {
    path.file_stem().map_or_else(
        || path.display().to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    )
}

/// What a scanner reports, one line each, as it goes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Report {
    /// It starts loading task `task` (counted in the batch from 0).
    Start { task: usize },
    /// The plugins in the bundle of task `task`.
    Found {
        task: usize,
        plugins: Vec<PluginDescriptor>,
    },
    /// It starts loading the plugin `id` to ask its widths.
    Asking { task: usize, id: String },
    /// What plugin `id` answered (`None`: it did not say): the widths it
    /// runs at, and whether it takes one channel in and gives two out.
    Widths {
        task: usize,
        id: String,
        widths: Option<Widths>,
        #[serde(default)]
        widens: Option<bool>,
    },
    /// Plugin `id`, or the whole task if `None`, failed.
    Failed {
        task: usize,
        id: Option<String>,
        reason: String,
    },
    /// Task `task` is done.
    End { task: usize },
}

fn parse_report(line: &str) -> Option<Report> {
    serde_json::from_str(line.trim().strip_prefix(REPORT_PREFIX)?).ok()
}

// --- the scanner ------------------------------------------------------------

/// If this program was started as a scanner, do the scanning and exit;
/// otherwise return at once.
///
/// Call it first thing in `main` of every program a [`Worker`] can start,
/// before logging, windows or audio are set up.
pub fn serve_if_worker() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == WORKER_FLAG)
    {
        let code = serve();
        exit_now(code);
    }
}

/// Read the tasks from the standard input, then look at each in turn.
fn serve() -> i32 {
    let mut request = String::new();
    if let Err(err) = std::io::stdin().read_to_string(&mut request) {
        eprintln!("scanner: could not read the request: {err}");
        return 2;
    }
    let tasks: Vec<Task> = match serde_json::from_str(&request) {
        Ok(tasks) => tasks,
        Err(err) => {
            eprintln!("scanner: not a request: {err}");
            return 2;
        }
    };
    let mut reports = Reports::take_stdout();
    crate::raise_open_file_limit();
    keep_out_of_the_dock();

    let mut loader = HostLoader::new();
    for (task, job) in tasks.iter().enumerate() {
        reports.send(&Report::Start { task });
        match job {
            Task::Bundle { path } => match loader.vst3.describe(path) {
                Ok(plugins) => {
                    reports.send(&Report::Found {
                        task,
                        plugins: plugins.clone(),
                    });
                    for plugin in &plugins {
                        ask(&mut loader, &mut reports, task, plugin);
                    }
                }
                Err(err) => reports.send(&Report::Failed {
                    task,
                    id: None,
                    reason: err.to_string(),
                }),
            },
            Task::Probe { plugin } => ask(&mut loader, &mut reports, task, plugin),
        }
        reports.send(&Report::End { task });
    }
    0
}

fn ask(loader: &mut HostLoader, reports: &mut Reports, task: usize, plugin: &PluginDescriptor) {
    reports.send(&Report::Asking {
        task,
        id: plugin.id.clone(),
    });
    match loader.instantiate(plugin) {
        Ok(mut instance) => {
            let widths = instance.channel_widths();
            let widens = instance.widens();
            reports.send(&Report::Widths {
                task,
                id: plugin.id.clone(),
                widths,
                widens,
            });
        }
        Err(err) => reports.send(&Report::Failed {
            task,
            id: Some(plugin.id.clone()),
            reason: err.to_string(),
        }),
    }
}

/// Where a scanner's reports go: its standard output, kept for them alone.
/// Plugins write all sorts to the standard output, so what they write is
/// sent to the error output instead.
struct Reports {
    out: Box<dyn Write>,
}

impl Reports {
    fn take_stdout() -> Self {
        let _ = std::io::stdout().flush();
        #[cfg(unix)]
        // SAFETY: plain file-descriptor calls on the process's own standard
        // streams; the duplicate is owned by the `File` from then on.
        unsafe {
            use std::os::fd::FromRawFd;
            // A copy of the standard output that programs the plugins start
            // do not inherit, then the standard output itself pointed at the
            // error output.
            let own = libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3);
            if own >= 0 && libc::dup2(2, 1) >= 0 {
                return Self {
                    out: Box::new(std::fs::File::from_raw_fd(own)),
                };
            }
        }
        Self {
            out: Box::new(std::io::stdout()),
        }
    }

    fn send(&mut self, report: &Report) {
        if let Ok(json) = serde_json::to_string(report) {
            // On a line of its own, whatever came before it.
            let line = format!("\n{REPORT_PREFIX}{json}\n");
            let _ = self.out.write_all(line.as_bytes());
            let _ = self.out.flush();
        }
    }
}

/// Exit without running the clean-up code of the plugins that were loaded:
/// it is not needed, and some of it crashes or hangs.
fn exit_now(code: i32) -> ! {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    // SAFETY: `_exit` ends the process at once; nothing runs after it.
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
}

/// A scanner is not an application of its own: plugins that touch the
/// windowing system as they load must not put it in the Dock.
#[cfg(target_os = "macos")]
fn keep_out_of_the_dock() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    }
}

#[cfg(not(target_os = "macos"))]
fn keep_out_of_the_dock() {}

// --- the host side ----------------------------------------------------------

/// The program started as a scanner.
#[derive(Clone, Debug)]
pub struct Worker {
    program: PathBuf,
    args: Vec<OsString>,
}

impl Worker {
    /// This program, started again with [`WORKER_FLAG`]. Its `main` must
    /// call [`serve_if_worker`].
    pub fn this_program() -> std::io::Result<Self> {
        Ok(Self::program(std::env::current_exe()?, [WORKER_FLAG]))
    }

    /// Any program, started with these arguments, that serves as a scanner.
    pub fn program(
        program: impl Into<PathBuf>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }

    fn start(&self) -> std::io::Result<Child> {
        Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}

/// What a rescan looks at, and how.
pub struct RescanOptions {
    pub worker: Worker,
    /// Folders the VST3 bundles are looked for in.
    pub vst3_folders: Vec<PathBuf>,
    /// Where what each VST3 bundle contains is kept (`None`: nowhere).
    pub vst3_cache: Option<PathBuf>,
    /// Where each plugin's widths are kept (`None`: nowhere).
    pub widths_cache: Option<PathBuf>,
    /// Look at the installed Audio Units too (macOS only).
    pub audio_units: bool,
    /// Which Audio Units to look at (all if `None`).
    pub audio_unit_filter: Option<fn(&PluginDescriptor) -> bool>,
    /// How many scanners run at once.
    pub scanners: usize,
    /// How many bundles or plugins one scanner looks at before it exits.
    pub batch: usize,
    /// How long a scanner may go without reporting before it is stopped.
    pub patience: Duration,
}

impl RescanOptions {
    /// The standard folders and caches, every installed plugin.
    pub fn new(worker: Worker) -> Self {
        Self {
            worker,
            vst3_folders: vst3::search_paths(),
            vst3_cache: vst3::default_cache_file(),
            widths_cache: widths::default_file(),
            audio_units: cfg!(target_os = "macos"),
            audio_unit_filter: None,
            scanners: std::thread::available_parallelism()
                .map_or(2, |cores| (cores.get() / 2).clamp(1, 4)),
            batch: 8,
            patience: Duration::from_secs(60),
        }
    }
}

/// How far a rescan has got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// Bundles and plugins looked at so far.
    pub done: usize,
    /// Bundles and plugins to look at in all. It can grow as a rescan goes.
    pub total: usize,
    /// What was last loaded.
    pub current: Option<String>,
}

/// What a rescan found.
#[derive(Debug, Default)]
pub struct RescanReport {
    /// Every installed plugin, with its widths where they are known.
    pub plugins: Vec<PluginDescriptor>,
    /// Bundles and plugins that could not be looked at: name and why.
    pub failed: Vec<(String, String)>,
    /// How many bundles and plugins were loaded in a scanner.
    pub looked_at: usize,
}

/// A rescan running in the background. Dropping it stops it.
pub struct Rescan {
    events: Receiver<Progress>,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<RescanReport>>,
}

impl Rescan {
    /// Start a rescan. It lists what is installed (which loads no plugin)
    /// on this thread and does the rest on its own.
    pub fn start(options: RescanOptions) -> Self {
        // Audio Units are added on macOS only.
        #[allow(unused_mut)]
        let mut installed = builtin::descriptors();
        #[cfg(target_os = "macos")]
        if options.audio_units {
            let keep = options.audio_unit_filter;
            installed.extend(
                crate::au::scan()
                    .into_iter()
                    .filter(|plugin| keep.is_none_or(|keep| keep(plugin))),
            );
        }
        let (events_tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("olh-rescan".into())
            .spawn(move || run(options, installed, &events_tx, &stop))
            .expect("start the rescan thread");
        Self {
            events,
            progress: Progress::default(),
            cancel,
            thread: Some(thread),
        }
    }

    /// How far it has got.
    pub fn progress(&mut self) -> &Progress {
        while let Ok(progress) = self.events.try_recv() {
            self.progress = progress;
        }
        &self.progress
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Wait for it to finish.
    pub fn wait(self) -> RescanReport {
        self.wait_with(|_| {})
    }

    /// Wait for it to finish, hearing of its progress.
    pub fn wait_with(mut self, mut on_progress: impl FnMut(&Progress)) -> RescanReport {
        while let Ok(progress) = self.events.recv() {
            on_progress(&progress);
            self.progress = progress;
        }
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(report)) => report,
            _ => RescanReport {
                plugins: crate::scan(),
                failed: vec![("Rescan".into(), "it stopped unexpectedly".into())],
                looked_at: 0,
            },
        }
    }
}

impl Drop for Rescan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// What the scanners tell the rescan.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// A bundle or plugin is being loaded.
    Loading(String),
    /// What a bundle contains.
    Found {
        path: PathBuf,
        plugins: Vec<PluginDescriptor>,
    },
    /// What a plugin answered when asked its widths.
    Widths {
        plugin: PluginDescriptor,
        widths: Option<Widths>,
        widens: Option<bool>,
    },
    /// A bundle or plugin could not be looked at.
    Failed {
        name: String,
        reason: String,
        bundle: Option<PathBuf>,
    },
    /// One more task is done.
    Done,
    /// This many more tasks were added.
    More(usize),
}

fn run(
    options: RescanOptions,
    installed: Vec<PluginDescriptor>,
    events: &Sender<Progress>,
    cancel: &AtomicBool,
) -> RescanReport {
    let mut collector = Collector::new(&options, installed, events);
    let queue = Mutex::new(collector.tasks());
    collector.progress.total = queue.lock().map_or(0, |q| q.len());
    collector.emit();

    let (outcomes_tx, outcomes) = mpsc::channel();
    std::thread::scope(|scope| {
        for index in 0..options.scanners.max(1) {
            let out = outcomes_tx.clone();
            let (queue, options) = (&queue, &options);
            let spawned = std::thread::Builder::new()
                .name(format!("olh-scanner-{}", index + 1))
                .spawn_scoped(scope, move || run_scanners(options, queue, &out, cancel));
            if let Err(err) = spawned {
                log::warn!("could not start a scanner thread: {err}");
            }
        }
        drop(outcomes_tx);
        for outcome in outcomes {
            collector.apply(outcome);
        }
    });
    collector.finish()
}

/// Take batches off the queue and run a scanner for each, until it is empty.
fn run_scanners(
    options: &RescanOptions,
    queue: &Mutex<VecDeque<Task>>,
    out: &Sender<Outcome>,
    cancel: &AtomicBool,
) {
    let lock = || {
        queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let batch: Vec<Task> = {
            let mut queue = lock();
            // A short queue is shared out between the scanners rather than
            // given to the first.
            let share = queue.len().div_ceil(options.scanners.max(1));
            let take = share.clamp(1, options.batch.max(1)).min(queue.len());
            queue.drain(..take).collect()
        };
        if batch.is_empty() {
            return;
        }
        let rest = run_batch(&options.worker, batch, options.patience, cancel, out);
        let mut queue = lock();
        for task in rest.into_iter().rev() {
            queue.push_front(task);
        }
    }
}

/// Run one scanner on `tasks`. Returns the tasks it did not get to, to be
/// given to another.
fn run_batch(
    worker: &Worker,
    tasks: Vec<Task>,
    patience: Duration,
    cancel: &AtomicBool,
    out: &Sender<Outcome>,
) -> Vec<Task> {
    let send = |outcome| {
        let _ = out.send(outcome);
    };
    let mut child = match worker.start() {
        Ok(child) => child,
        Err(err) => {
            for task in &tasks {
                send(Outcome::Failed {
                    name: task.name(),
                    reason: format!("the scanner could not be started: {err}"),
                    bundle: None,
                });
                send(Outcome::Done);
            }
            return Vec::new();
        }
    };
    // The scanner starts once its input is closed.
    if let Some(mut stdin) = child.stdin.take() {
        let request = serde_json::to_vec(&tasks).unwrap_or_default();
        let _ = stdin.write_all(&request);
    }
    let (reports_tx, reports) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(report) = parse_report(&line) {
                    if reports_tx.send(report).is_err() {
                        break;
                    }
                }
            }
        });
    }
    // Drained so that the scanner never waits on a full pipe. Programs the
    // plugin started may keep it open after the scanner has gone, so it is
    // read from a buffer rather than waited for.
    let error_output = Arc::new(Mutex::new(Vec::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let kept = error_output.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                let mut kept = kept.lock().unwrap_or_else(|p| p.into_inner());
                kept.extend_from_slice(&chunk[..read]);
                let excess = kept.len().saturating_sub(KEPT_ERROR_OUTPUT);
                kept.drain(..excess);
            }
        });
    }

    let mut batch = Batch::new(&tasks);
    let mut heard = Instant::now();
    let mut exited_at: Option<Instant> = None;
    let mut stuck = false;
    loop {
        match reports.recv_timeout(Duration::from_millis(100)) {
            Ok(report) => {
                heard = Instant::now();
                batch.apply(report, &send);
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                // Gone: what it reported has arrived by now.
                if exited_at.is_none() && matches!(child.try_wait(), Ok(Some(_))) {
                    exited_at = Some(Instant::now());
                }
                if exited_at.is_some_and(|at| at.elapsed() > Duration::from_millis(500)) {
                    break;
                }
                if heard.elapsed() > patience {
                    stuck = true;
                    let _ = child.kill();
                    break;
                }
            }
        }
    }
    let status = child.wait().ok();
    let error_output = {
        let kept = error_output.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&kept).trim().to_string()
    };
    batch.finish(status, stuck, &error_output, &send)
}

/// What one scanner has reported so far.
struct Batch<'a> {
    tasks: &'a [Task],
    /// The task it is on.
    current: Option<usize>,
    /// The task after the last one it started.
    next: usize,
    /// What each bundle task found.
    found: Vec<Option<Vec<PluginDescriptor>>>,
    /// Plugins it has answered for: task and plugin id.
    answered: HashSet<(usize, String)>,
    /// The plugin it is asking: task and plugin id.
    asking: Option<(usize, String)>,
}

impl<'a> Batch<'a> {
    fn new(tasks: &'a [Task]) -> Self {
        Self {
            tasks,
            current: None,
            next: 0,
            found: vec![None; tasks.len()],
            answered: HashSet::new(),
            asking: None,
        }
    }

    /// The plugin `id` of task `task`.
    fn plugin(&self, task: usize, id: &str) -> Option<PluginDescriptor> {
        match self.tasks.get(task)? {
            Task::Probe { plugin } => (plugin.id == id).then(|| plugin.clone()),
            Task::Bundle { .. } => self
                .found
                .get(task)?
                .as_ref()?
                .iter()
                .find(|p| p.id == id)
                .cloned(),
        }
    }

    fn apply(&mut self, report: Report, send: &impl Fn(Outcome)) {
        match report {
            Report::Start { task } if task < self.tasks.len() => {
                self.current = Some(task);
                self.next = self.next.max(task + 1);
                send(Outcome::Loading(self.tasks[task].name()));
            }
            Report::Found { task, plugins } => {
                if let Some(Task::Bundle { path }) = self.tasks.get(task) {
                    send(Outcome::Found {
                        path: path.clone(),
                        plugins: plugins.clone(),
                    });
                    self.found[task] = Some(plugins);
                }
            }
            Report::Asking { task, id } => {
                if let Some(plugin) = self.plugin(task, &id) {
                    if matches!(self.tasks[task], Task::Bundle { .. }) {
                        send(Outcome::Loading(plugin.name));
                    }
                    self.asking = Some((task, id));
                }
            }
            Report::Widths {
                task,
                id,
                widths,
                widens,
            } => {
                if let Some(plugin) = self.plugin(task, &id) {
                    send(Outcome::Widths {
                        plugin,
                        widths,
                        widens,
                    });
                    self.answered.insert((task, id));
                    self.asking = None;
                }
            }
            Report::Failed { task, id, reason } => {
                let Some(job) = self.tasks.get(task) else {
                    return;
                };
                match id {
                    Some(id) => {
                        if let Some(plugin) = self.plugin(task, &id) {
                            send(Outcome::Failed {
                                name: plugin.name,
                                reason,
                                bundle: None,
                            });
                            self.answered.insert((task, id));
                            self.asking = None;
                        }
                    }
                    None => send(Outcome::Failed {
                        name: job.name(),
                        reason,
                        bundle: match job {
                            Task::Bundle { path } => Some(path.clone()),
                            Task::Probe { .. } => None,
                        },
                    }),
                }
            }
            Report::End { task } => {
                if self.current == Some(task) {
                    self.current = None;
                    self.asking = None;
                    send(Outcome::Done);
                }
            }
            Report::Start { .. } => {}
        }
    }

    /// The scanner has gone. Fails what it was loading, and returns what it
    /// did not get to.
    fn finish(
        mut self,
        status: Option<ExitStatus>,
        stuck: bool,
        error_output: &str,
        send: &impl Fn(Outcome),
    ) -> Vec<Task> {
        let why = why_it_stopped(status, stuck);
        let mut rest = Vec::new();
        let mut culprit = None;
        if let Some(task) = self.current {
            match &self.tasks[task] {
                Task::Bundle { path } => match self.found[task].clone() {
                    Some(plugins) => {
                        // The bundle loaded: the plugin being asked is to
                        // blame, and the others are asked again.
                        if let Some((_, id)) = self.asking.take() {
                            if let Some(plugin) = self.plugin(task, &id) {
                                culprit = Some(plugin.name.clone());
                                send(Outcome::Failed {
                                    name: plugin.name,
                                    reason: why.clone(),
                                    bundle: None,
                                });
                            }
                            self.answered.insert((task, id));
                        }
                        let again: Vec<Task> = plugins
                            .into_iter()
                            .filter(|p| !self.answered.contains(&(task, p.id.clone())))
                            .map(|plugin| Task::Probe { plugin })
                            .collect();
                        if !again.is_empty() {
                            send(Outcome::More(again.len()));
                        }
                        rest.extend(again);
                    }
                    None => {
                        culprit = Some(bundle_name(path));
                        send(Outcome::Failed {
                            name: bundle_name(path),
                            reason: why.clone(),
                            bundle: Some(path.clone()),
                        });
                    }
                },
                Task::Probe { plugin } => {
                    if !self.answered.contains(&(task, plugin.id.clone())) {
                        culprit = Some(plugin.name.clone());
                        send(Outcome::Failed {
                            name: plugin.name.clone(),
                            reason: why.clone(),
                            bundle: None,
                        });
                    }
                }
            }
            send(Outcome::Done);
        } else if self.next == 0 {
            // It went before it started on anything. Count that against the
            // first task, so that the rescan always moves on.
            if let Some(first) = self.tasks.first() {
                culprit = Some(first.name());
                send(Outcome::Failed {
                    name: first.name(),
                    reason: format!("the scanner exited without answering ({why})"),
                    bundle: None,
                });
                send(Outcome::Done);
                self.next = 1;
            }
        }
        if let (Some(culprit), false) = (culprit, error_output.is_empty()) {
            log::warn!("the scanner loading {culprit} said:\n{error_output}");
        }
        rest.extend(
            self.tasks[self.next.min(self.tasks.len())..]
                .iter()
                .cloned(),
        );
        rest
    }
}

fn why_it_stopped(status: Option<ExitStatus>, stuck: bool) -> String {
    if stuck {
        return "it stopped answering while being loaded".into();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.and_then(|s| s.signal()) {
            let name = match signal {
                libc::SIGABRT => " (abort)",
                libc::SIGSEGV | libc::SIGBUS => " (bad memory access)",
                libc::SIGILL => " (illegal instruction)",
                libc::SIGKILL => " (killed)",
                _ => "",
            };
            return format!("it crashed while being loaded: signal {signal}{name}");
        }
    }
    match status.and_then(|s| s.code()) {
        Some(0) | None => "it ended the scanner while being loaded".into(),
        Some(code) => format!("it ended the scanner while being loaded (exit code {code})"),
    }
}

/// Keeps track of what a rescan has found, keeps it on disk as it comes in,
/// and tells whoever started the rescan how far it has got.
struct Collector<'a> {
    plugins: Vec<PluginDescriptor>,
    vst3: vst3::Cache,
    vst3_file: Option<PathBuf>,
    widths: widths::Cache,
    widths_file: Option<PathBuf>,
    widths_saved: Instant,
    widths_dirty: bool,
    /// Bundles to load.
    bundles: Vec<PathBuf>,
    progress: Progress,
    failed: Vec<(String, String)>,
    looked_at: usize,
    events: &'a Sender<Progress>,
}

impl<'a> Collector<'a> {
    fn new(
        options: &RescanOptions,
        installed: Vec<PluginDescriptor>,
        events: &'a Sender<Progress>,
    ) -> Self {
        // Left behind by versions that looked at plugins inside the host:
        // what crashed then was most likely not to blame.
        for marker in [
            options
                .vst3_cache
                .as_ref()
                .map(|f| f.with_extension("scanning")),
            options
                .widths_cache
                .as_ref()
                .map(|f| f.with_extension("probing")),
        ]
        .into_iter()
        .flatten()
        {
            let _ = std::fs::remove_file(marker);
        }

        let old = options
            .vst3_cache
            .as_deref()
            .map(vst3::Cache::load)
            .unwrap_or_default();
        let mut vst3 = vst3::Cache::default();
        let mut bundles = Vec::new();
        for path in vst3::find_bundles(&options.vst3_folders) {
            let modified = vst3::modified_seconds(&path);
            let known = old.bundles.iter().find(|b| b.path == path);
            // A changed bundle keeps what it had until it has been looked at.
            if let Some(known) = known {
                vst3.bundles.push(known.clone());
            }
            if known.is_none_or(|known| known.modified != modified) {
                bundles.push(path);
            }
        }
        let widths = options
            .widths_cache
            .as_deref()
            .map(widths::Cache::load)
            .unwrap_or_default();
        let mut plugins = installed;
        plugins.extend(vst3.bundles.iter().flat_map(|b| b.plugins.iter().cloned()));
        for plugin in &mut plugins {
            if plugin.widens.is_none() {
                plugin.widens = widths.get_widens(plugin);
            }
            if plugin.widths.is_none() {
                plugin.widths = widths.get(plugin);
            }
        }
        let mut collector = Self {
            plugins,
            vst3,
            vst3_file: options.vst3_cache.clone(),
            widths,
            widths_file: options.widths_cache.clone(),
            widths_saved: Instant::now(),
            widths_dirty: false,
            bundles,
            progress: Progress::default(),
            failed: Vec::new(),
            looked_at: 0,
            events,
        };
        // Bundles no longer installed are forgotten.
        collector.save_vst3();
        collector
    }

    /// Everything to look at: new and changed bundles, then the plugins
    /// that have not said which widths they take, or whether they widen mono
    /// to stereo.
    fn tasks(&self) -> VecDeque<Task> {
        let mut tasks: VecDeque<Task> = self
            .bundles
            .iter()
            .map(|path| Task::Bundle { path: path.clone() })
            .collect();
        tasks.extend(
            self.plugins
                .iter()
                .filter(|p| {
                    (p.widths.is_none() || p.widens.is_none()) && p.format != PluginFormat::Builtin
                })
                // Those in bundles about to be loaded are asked then.
                .filter(|p| !(p.format == PluginFormat::Vst3 && self.bundles.contains(&p.path)))
                .map(|plugin| Task::Probe {
                    plugin: plugin.clone(),
                }),
        );
        tasks
    }

    fn emit(&self) {
        let _ = self.events.send(self.progress.clone());
    }

    fn apply(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Loading(name) => {
                self.progress.current = Some(name);
                self.emit();
            }
            Outcome::Found { path, plugins } => {
                self.looked_at += 1;
                self.forget_bundle(&path);
                self.plugins.extend(plugins.iter().cloned());
                self.vst3.bundles.push(vst3::CachedBundle {
                    modified: vst3::modified_seconds(&path),
                    path,
                    plugins,
                });
                self.save_vst3();
            }
            Outcome::Widths {
                plugin,
                widths,
                widens,
            } => {
                self.looked_at += 1;
                for listed in self.plugins.iter_mut().filter(|p| p.same_plugin(&plugin)) {
                    listed.widths = widths.or(listed.widths);
                    listed.widens = widens.or(listed.widens);
                }
                if plugin.format == PluginFormat::Builtin || (widths.is_none() && widens.is_none())
                {
                    return;
                }
                if let Some(widths) = widths {
                    self.widths.insert(&plugin, widths);
                }
                if let Some(widens) = widens {
                    self.widths.insert_widens(&plugin, widens);
                }
                self.widths_dirty = true;
                if self.widths_saved.elapsed() > Duration::from_millis(500) {
                    self.save_widths();
                }
            }
            Outcome::Failed {
                name,
                reason,
                bundle,
            } => {
                log::warn!("{name}: {reason}");
                self.failed.push((name, reason));
                if let Some(path) = bundle {
                    self.forget_bundle(&path);
                    self.save_vst3();
                }
            }
            Outcome::Done => {
                self.progress.done += 1;
                self.emit();
            }
            Outcome::More(count) => {
                self.progress.total += count;
                self.emit();
            }
        }
    }

    fn forget_bundle(&mut self, path: &Path) {
        self.vst3.bundles.retain(|b| b.path != path);
        self.plugins
            .retain(|p| !(p.format == PluginFormat::Vst3 && p.path == path));
    }

    fn save_vst3(&mut self) {
        if let Some(file) = &self.vst3_file {
            self.vst3.bundles.sort_by(|a, b| a.path.cmp(&b.path));
            self.vst3.save(file);
        }
    }

    fn save_widths(&mut self) {
        if let Some(file) = &self.widths_file {
            if self.widths_dirty {
                self.widths.save(file);
            }
        }
        self.widths_dirty = false;
        self.widths_saved = Instant::now();
    }

    fn finish(mut self) -> RescanReport {
        self.save_vst3();
        self.save_widths();
        RescanReport {
            plugins: self.plugins,
            failed: self.failed,
            looked_at: self.looked_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(id: &str) -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Vst3,
            id: id.into(),
            name: id.to_uppercase(),
            vendor: String::new(),
            version: "1".into(),
            category: String::new(),
            path: PathBuf::from(format!("/plugins/{id}.vst3")),
            is_instrument: false,
            widths: None,
            widens: None,
        }
    }

    fn line(report: &Report) -> String {
        format!("{REPORT_PREFIX}{}", serde_json::to_string(report).unwrap())
    }

    /// A pretend scanner: a shell script that prints `lines`, then runs
    /// `then` (a crash, a hang, nothing).
    #[cfg(unix)]
    fn script(lines: &[Report], then: &str) -> Worker {
        let mut script = String::from("cat > /dev/null\n");
        for report in lines {
            script.push_str(&format!("printf '%s\\n' '{}'\n", line(report)));
        }
        script.push_str(then);
        Worker::program("/bin/sh", ["-c", script.as_str()])
    }

    #[cfg(unix)]
    fn run(worker: &Worker, tasks: Vec<Task>) -> (Vec<Outcome>, Vec<Task>) {
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let rest = run_batch(worker, tasks, Duration::from_secs(2), &cancel, &tx);
        drop(tx);
        (rx.into_iter().collect(), rest)
    }

    fn failures(outcomes: &[Outcome]) -> Vec<(String, String)> {
        outcomes
            .iter()
            .filter_map(|o| match o {
                Outcome::Failed { name, reason, .. } => Some((name.clone(), reason.clone())),
                _ => None,
            })
            .collect()
    }

    fn probes(ids: &[&str]) -> Vec<Task> {
        ids.iter()
            .map(|id| Task::Probe { plugin: plugin(id) })
            .collect()
    }

    #[test]
    fn reports_survive_whatever_else_is_on_the_line() {
        let report = Report::Start { task: 3 };
        assert_eq!(parse_report(&line(&report)), Some(report));
        assert_eq!(
            parse_report("  OLH-SCAN {\"end\":{\"task\":1}}  "),
            Some(Report::End { task: 1 })
        );
        assert_eq!(parse_report("JUCE v8.0.3"), None);
        assert_eq!(parse_report("OLH-SCAN {broken"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_scanner_that_does_its_work_reports_it_all() {
        let widths = Widths::of([1, 2]);
        let worker = script(
            &[
                Report::Start { task: 0 },
                Report::Asking {
                    task: 0,
                    id: "a".into(),
                },
                Report::Widths {
                    task: 0,
                    id: "a".into(),
                    widths: Some(widths),
                    widens: None,
                },
                Report::End { task: 0 },
                Report::Start { task: 1 },
                Report::Asking {
                    task: 1,
                    id: "b".into(),
                },
                Report::Failed {
                    task: 1,
                    id: Some("b".into()),
                    reason: "no licence".into(),
                },
                Report::End { task: 1 },
            ],
            "exit 0",
        );
        let (outcomes, rest) = run(&worker, probes(&["a", "b"]));
        assert!(rest.is_empty());
        assert!(outcomes.contains(&Outcome::Widths {
            plugin: plugin("a"),
            widths: Some(widths),
            widens: None
        }));
        assert_eq!(
            failures(&outcomes),
            vec![("B".to_string(), "no licence".to_string())]
        );
        assert_eq!(outcomes.iter().filter(|o| **o == Outcome::Done).count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_fails_only_what_was_loading_and_the_rest_go_to_another_scanner() {
        let worker = script(
            &[
                Report::Start { task: 0 },
                Report::Asking {
                    task: 0,
                    id: "a".into(),
                },
                Report::Widths {
                    task: 0,
                    id: "a".into(),
                    widths: None,
                    widens: None,
                },
                Report::End { task: 0 },
                Report::Start { task: 1 },
                Report::Asking {
                    task: 1,
                    id: "b".into(),
                },
            ],
            "kill -ABRT $$",
        );
        let (outcomes, rest) = run(&worker, probes(&["a", "b", "c", "d"]));
        let failed = failures(&outcomes);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].0, "B");
        assert!(
            failed[0].1.contains("crashed") && failed[0].1.contains("abort"),
            "{}",
            failed[0].1
        );
        assert_eq!(rest, probes(&["c", "d"]));
        assert_eq!(outcomes.iter().filter(|o| **o == Outcome::Done).count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_while_asking_a_plugin_of_a_bundle_keeps_the_bundle() {
        let bundle = PathBuf::from("/plugins/Suite.vst3");
        let found = vec![plugin("x"), plugin("y"), plugin("z")];
        let worker = script(
            &[
                Report::Start { task: 0 },
                Report::Found {
                    task: 0,
                    plugins: found.clone(),
                },
                Report::Asking {
                    task: 0,
                    id: "x".into(),
                },
                Report::Widths {
                    task: 0,
                    id: "x".into(),
                    widths: Some(Widths::of([2])),
                    widens: None,
                },
                Report::Asking {
                    task: 0,
                    id: "y".into(),
                },
            ],
            "kill -SEGV $$",
        );
        let tasks = vec![
            Task::Bundle {
                path: bundle.clone(),
            },
            Task::Probe {
                plugin: plugin("later"),
            },
        ];
        let (outcomes, rest) = run(&worker, tasks);
        assert!(outcomes.contains(&Outcome::Found {
            path: bundle,
            plugins: found
        }));
        let failed = failures(&outcomes);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "Y");
        // Z is asked again in a fresh scanner, then the task not started.
        assert!(outcomes.contains(&Outcome::More(1)));
        assert_eq!(rest, probes(&["z", "later"]));
    }

    #[cfg(unix)]
    #[test]
    fn a_scanner_that_stops_answering_is_stopped() {
        let worker = script(
            &[
                Report::Start { task: 0 },
                Report::Asking {
                    task: 0,
                    id: "a".into(),
                },
            ],
            "sleep 30",
        );
        let started = Instant::now();
        let (outcomes, rest) = run(&worker, probes(&["a", "b"]));
        assert!(started.elapsed() < Duration::from_secs(10));
        let failed = failures(&outcomes);
        assert_eq!(failed.len(), 1);
        assert!(failed[0].1.contains("stopped answering"), "{}", failed[0].1);
        assert_eq!(rest, probes(&["b"]));
    }

    #[cfg(unix)]
    #[test]
    fn a_scanner_that_says_nothing_still_moves_the_rescan_on() {
        let (outcomes, rest) = run(&script(&[], "exit 3"), probes(&["a", "b"]));
        let failed = failures(&outcomes);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "A");
        assert!(failed[0].1.contains("exit code 3"), "{}", failed[0].1);
        assert_eq!(rest, probes(&["b"]));
    }

    #[test]
    fn a_scanner_that_cannot_start_fails_its_tasks() {
        let worker = Worker::program("/no/such/olh-scanner", [WORKER_FLAG]);
        let (tx, rx) = mpsc::channel();
        let rest = run_batch(
            &worker,
            probes(&["a"]),
            Duration::from_secs(1),
            &AtomicBool::new(false),
            &tx,
        );
        drop(tx);
        let outcomes: Vec<Outcome> = rx.into_iter().collect();
        assert!(rest.is_empty());
        assert_eq!(failures(&outcomes).len(), 1);
    }
}
