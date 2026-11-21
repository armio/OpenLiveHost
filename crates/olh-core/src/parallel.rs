//! Processing chains on more than one core at once.
//!
//! Chains that do not feed each other do not have to wait for each other.
//! The thread the audio device calls processes chains itself and, for each
//! block, can be joined by *helper* threads that sleep in between.
//!
//! Every graph carries a [`Schedule`]: for each chain, how many chains it
//! reads from (its inputs, and its plugins' sidechains) and which chains
//! read from it. In a block a chain can be claimed by any thread once every
//! chain it reads from is done; whoever finishes a chain counts down the
//! chains waiting on it. The device's thread claims chains like the helpers
//! do; once every chain has been claimed it waits for the last to finish,
//! then mixes the hardware outputs on its own. Nothing locks and nothing
//! allocates: counters, and a park token to wake a helper.
//!
//! # Who may touch what
//!
//! A chain, its plugins and the history of its output are touched by the
//! one thread that claimed the chain in this block. A chain that reads from
//! another only claims it once that one is done: the counter it waited on
//! was counted down (with release ordering) after the other chain's last
//! write, and it was claimed with acquire ordering.
//!
//! A helper only touches a graph while it is *inside* an open block, and
//! the device's thread neither ends a block, nor swaps or retires the graph,
//! until every helper has left it (see [`Helpers::close`]).

use std::any::Any;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{JoinHandle, Thread};

use crate::buffer::AudioBuffer;
use crate::graph::{GraphChain, MixSourceKind};
use crate::load::{CoreKind, CoreProbe};
use crate::plugin::Transport;
use crate::util::NoDenormals;

/// The most helper threads a processor starts, whatever it is asked for.
pub const MAX_HELPERS: usize = 63;

/// Prepares a helper thread before it processes anything: on macOS, makes
/// it a real-time thread in the audio device's workgroup, which is what
/// keeps it on performance cores. What it returns is kept for as long as
/// the helper runs and dropped on the helper's own thread.
pub type HelperSetup = Arc<dyn Fn() -> Box<dyn Any> + Send + Sync>;

/// A chain that has been claimed in this block.
const CLAIMED: u32 = u32::MAX;

/// The order chains of one graph may be processed in, and how far a block
/// has got.
pub(crate) struct Schedule {
    /// Chains each chain reads from.
    inputs: Vec<u32>,
    /// For each chain, the chains that read from it.
    readers: Vec<Vec<u32>>,
    /// In a block: chains each chain is still waiting for, or [`CLAIMED`].
    waiting: Vec<AtomicU32>,
    claimed: AtomicUsize,
    done: AtomicUsize,
    /// The most chains that can be processed at once, as far as the order
    /// goes: the widest step when every chain is processed as early as it
    /// can be.
    width: usize,
}

impl Schedule {
    pub fn new(chains: &[GraphChain]) -> Self {
        let count = chains.len();
        let mut inputs = vec![0_u32; count];
        let mut readers: Vec<Vec<u32>> = vec![Vec::new(); count];
        // How many chains come before a chain at the least.
        let mut step = vec![0_usize; count];
        for (index, chain) in chains.iter().enumerate() {
            let mut sources: Vec<usize> = chain
                .inputs
                .iter()
                .flatten()
                .chain(
                    chain
                        .slots
                        .iter()
                        .flat_map(|slot| slot.sidechain.iter().flatten()),
                )
                .filter_map(|source| match source.kind {
                    MixSourceKind::Chain { index, .. } => Some(index),
                    MixSourceKind::Hardware(_) => None,
                })
                .collect();
            sources.sort_unstable();
            sources.dedup();
            inputs[index] = sources.len() as u32;
            for source in sources {
                // `Graph::validate` rejects a chain reading a later one.
                if source < index {
                    readers[source].push(index as u32);
                    step[index] = step[index].max(step[source] + 1);
                }
            }
        }
        let mut per_step = vec![0_usize; count];
        for s in &step {
            per_step[*s] += 1;
        }
        Self {
            waiting: (0..count).map(|_| AtomicU32::new(0)).collect(),
            inputs,
            readers,
            claimed: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            width: per_step.into_iter().max().unwrap_or(0),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn len(&self) -> usize {
        self.inputs.len()
    }

    /// The chains `index` reads from, as counted.
    #[cfg(test)]
    pub fn inputs_of(&self, index: usize) -> u32 {
        self.inputs[index]
    }

    /// Start a block. Only while no helper is inside one: the stores are
    /// published by opening the block.
    pub fn reset(&self) {
        for (waiting, inputs) in self.waiting.iter().zip(&self.inputs) {
            waiting.store(*inputs, Ordering::Relaxed);
        }
        self.claimed.store(0, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
    }

    /// Claim a chain whose sources are all done, if there is one.
    fn claim(&self) -> Option<usize> {
        if self.all_claimed() {
            return None;
        }
        for (index, waiting) in self.waiting.iter().enumerate() {
            if waiting.load(Ordering::Relaxed) == 0
                && waiting
                    .compare_exchange(0, CLAIMED, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                self.claimed.fetch_add(1, Ordering::Relaxed);
                return Some(index);
            }
        }
        None
    }

    /// A claimed chain is done: count down the chains that read from it.
    fn finish(&self, index: usize) {
        for reader in &self.readers[index] {
            self.waiting[*reader as usize].fetch_sub(1, Ordering::Release);
        }
        self.done.fetch_add(1, Ordering::Release);
    }

    fn all_claimed(&self) -> bool {
        self.claimed.load(Ordering::Relaxed) >= self.inputs.len()
    }

    pub fn all_done(&self) -> bool {
        self.done.load(Ordering::Acquire) >= self.inputs.len()
    }

    /// Claim and process chains until every chain of the block has been
    /// claimed. Returns the kinds of core the calling thread processed them
    /// on.
    ///
    /// # Safety
    /// The block must be open (reset, and not yet over), and `process` must
    /// be safe to call for any chain whose sources are done, from any
    /// thread.
    pub unsafe fn work(
        &self,
        probe: Option<CoreProbe>,
        mut process: impl FnMut(usize),
    ) -> CoresSeen {
        let mut seen = CoresSeen::default();
        loop {
            if let Some(index) = self.claim() {
                process(index);
                self.finish(index);
                seen.note(probe);
            } else if self.all_claimed() {
                return seen;
            } else {
                // The next chain is waiting for one that is being processed.
                std::hint::spin_loop();
            }
        }
    }
}

/// Which kinds of core some audio work ran on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CoresSeen {
    pub performance: bool,
    pub efficiency: bool,
}

impl CoresSeen {
    pub fn note(&mut self, probe: Option<CoreProbe>) {
        match probe.and_then(|probe| probe()) {
            Some(CoreKind::Performance) => self.performance = true,
            Some(CoreKind::Efficiency) => self.efficiency = true,
            None => {}
        }
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            performance: self.performance || other.performance,
            efficiency: self.efficiency || other.efficiency,
        }
    }

    /// A block that touched an efficiency core at all counts as one.
    pub fn kind(self) -> Option<CoreKind> {
        if self.efficiency {
            Some(CoreKind::Efficiency)
        } else if self.performance {
            Some(CoreKind::Performance)
        } else {
            None
        }
    }
}

/// What helpers are given for one block: everything the device's thread
/// processes the block with.
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub graph: *const crate::graph::Graph,
    pub hw_in: *const AudioBuffer,
    pub transport: *const Transport,
    pub probe: Option<CoreProbe>,
}

/// What the device's thread and its helpers share.
struct Crew {
    /// A block is open: helpers may join it.
    open: AtomicBool,
    /// Helpers inside the open block.
    inside: AtomicUsize,
    stop: AtomicBool,
    /// Written by the device's thread only while no block is open and no
    /// helper is inside; read by helpers only while inside an open block.
    job: UnsafeCell<Option<Job>>,
    /// Kinds of core the helpers ran on in this block.
    performance: AtomicBool,
    efficiency: AtomicBool,
}

// SAFETY: see `job` above; everything else is atomic.
unsafe impl Sync for Crew {}
unsafe impl Send for Crew {}

impl Crew {
    fn help(&self) {
        self.inside.fetch_add(1, Ordering::SeqCst);
        // Either the device's thread sees this helper inside when it closes
        // the block, and waits for it, or this load sees the block closed.
        if self.open.load(Ordering::SeqCst) {
            // SAFETY: the block is open and this helper is inside it, so the
            // job is not being written and its pointers are alive.
            if let Some(job) = unsafe { *self.job.get() } {
                let _no_denormals = NoDenormals::enter();
                let graph = unsafe { &*job.graph };
                let seen = unsafe { graph.help(&*job.hw_in, &*job.transport, job.probe) };
                if seen.performance {
                    self.performance.store(true, Ordering::Relaxed);
                }
                if seen.efficiency {
                    self.efficiency.store(true, Ordering::Relaxed);
                }
            }
        }
        self.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Helper threads that process chains alongside the device's thread.
pub(crate) struct Helpers {
    crew: Arc<Crew>,
    threads: Vec<(Thread, JoinHandle<()>)>,
}

impl Helpers {
    /// Start `count` helpers (at most [`MAX_HELPERS`]), each prepared by
    /// `setup` first.
    pub fn start(count: usize, setup: Option<HelperSetup>) -> Self {
        let crew = Arc::new(Crew {
            open: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            job: UnsafeCell::new(None),
            performance: AtomicBool::new(false),
            efficiency: AtomicBool::new(false),
        });
        let mut threads = Vec::new();
        for number in 1..=count.min(MAX_HELPERS) {
            let crew = crew.clone();
            let setup = setup.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("olh-audio-helper-{number}"))
                .spawn(move || {
                    let _prepared = setup.map(|setup| setup());
                    loop {
                        std::thread::park();
                        if crew.stop.load(Ordering::Acquire) {
                            break;
                        }
                        // A panic would leave the block waiting for this
                        // helper forever: stop, as the device's own thread
                        // would.
                        let helped =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crew.help()));
                        if helped.is_err() {
                            log::error!("an audio helper thread panicked");
                            std::process::abort();
                        }
                    }
                });
            match spawned {
                Ok(handle) => threads.push((handle.thread().clone(), handle)),
                Err(err) => {
                    log::warn!("could not start an audio helper thread: {err}");
                    break;
                }
            }
        }
        Self { crew, threads }
    }

    pub fn count(&self) -> usize {
        self.threads.len()
    }

    /// Open a block for the helpers and wake `wake` of them.
    ///
    /// # Safety
    /// Only from the device's thread, between [`close`](Self::close)s, with
    /// a job whose pointers stay valid until the block is closed.
    pub unsafe fn open(&self, job: Job, wake: usize) {
        *self.crew.job.get() = Some(job);
        self.crew.performance.store(false, Ordering::Relaxed);
        self.crew.efficiency.store(false, Ordering::Relaxed);
        self.crew.open.store(true, Ordering::SeqCst);
        for (thread, _) in self.threads.iter().take(wake) {
            thread.unpark();
        }
    }

    /// Close the block and wait until every helper has left it. Returns the
    /// kinds of core they ran on.
    pub fn close(&self) -> CoresSeen {
        self.crew.open.store(false, Ordering::SeqCst);
        while self.crew.inside.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
        CoresSeen {
            performance: self.crew.performance.load(Ordering::Relaxed),
            efficiency: self.crew.efficiency.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Helpers {
    fn drop(&mut self) {
        self.crew.stop.store(true, Ordering::Release);
        for (thread, _) in &self.threads {
            thread.unpark();
        }
        for (_, handle) in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{ChainShared, MixSource};

    fn chain(sources: &[MixSourceKind]) -> GraphChain {
        GraphChain {
            shared: ChainShared::new(1, 1, 64, 1.0, 1.0, false, false),
            slots: Vec::new(),
            mono_slots: 0,
            inputs: vec![sources.iter().map(|k| MixSource::direct(*k, 1.0)).collect()],
            history: None,
        }
    }

    fn from(index: usize) -> MixSourceKind {
        MixSourceKind::Chain { index, channel: 0 }
    }

    #[test]
    fn the_schedule_counts_sources_once_and_measures_its_width() {
        let hardware = MixSourceKind::Hardware(0);
        let chains = [
            chain(&[hardware]),
            chain(&[hardware]),
            // Reads chain 0 twice and chain 1 once: two sources.
            chain(&[from(0), from(0), from(1)]),
            chain(&[hardware]),
            chain(&[from(2)]),
        ];
        let schedule = Schedule::new(&chains);
        let inputs: Vec<u32> = (0..chains.len()).map(|i| schedule.inputs_of(i)).collect();
        assert_eq!(inputs, vec![0, 0, 2, 0, 1]);
        // Chains 0, 1 and 3 can go at once; then 2; then 4.
        assert_eq!(schedule.width(), 3);
        assert_eq!(Schedule::new(&[]).width(), 0);
    }

    #[test]
    fn a_block_hands_out_each_chain_once_and_in_order() {
        let chains = [chain(&[]), chain(&[from(0)]), chain(&[from(1)])];
        let schedule = Schedule::new(&chains);
        assert_eq!(schedule.width(), 1);
        schedule.reset();
        let mut order = Vec::new();
        // SAFETY: the "block" is open and the closure touches nothing shared.
        let seen = unsafe { schedule.work(None, |index| order.push(index)) };
        assert_eq!(order, vec![0, 1, 2]);
        assert!(schedule.all_done());
        assert_eq!(seen, CoresSeen::default());
        // The next block starts over.
        schedule.reset();
        assert!(!schedule.all_done());
    }
}
