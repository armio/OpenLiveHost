//! Cores, and which of them audio runs on.
//!
//! Apple silicon has performance cores and slower efficiency cores. macOS
//! decides which core a thread runs on; an application cannot pin a thread
//! to one. What it can do is tell the scheduler which threads carry audio,
//! and how many of them it needs:
//!
//! * CoreAudio's own I/O thread is a real-time thread and a member of the
//!   device's *audio workgroup*. The helpers that process chains alongside
//!   it ([`olh_core::RtProcessor::start_helpers`]) are made the same: real
//!   time, with the device's cycle, and joined to its workgroup
//!   ([`helper_setup`]). That is what lets the scheduler keep the work on
//!   performance cores and bring up their clock before a deadline is missed.
//!   Audio Units rendered on any of these threads hear about the workgroup
//!   from the system, so their own worker threads can join it too.
//! * Automatically, there are as many audio threads as performance cores
//!   ([`automatic_threads`]), capped by what the workgroup says can usefully
//!   run at once: each can have a performance core to itself, and efficiency
//!   cores are only needed when something else holds a performance core.
//!
//! And it can check: [`core_probe`] says which kind of core the calling
//! thread is on, which the engine records with every block.
//!
//! While a show runs, [`ShowActivity`] also tells macOS not to nap the
//! application: a napped app has its threads held to efficiency cores and
//! its timers coalesced, which would delay what is not real-time audio
//! (the interface, MIDI that recalls a snapshot). It keeps the Mac from
//! sleeping while idle, too.

use olh_core::{CoreProbe, MAX_HELPERS};

/// The most audio threads there can be: the device's and its helpers.
pub const MAX_THREADS: usize = MAX_HELPERS + 1;

/// How many performance cores the machine has, on a processor with more
/// than one kind of core.
pub fn performance_cores() -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        mac::performance_cores()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// How many cores audio may use at the most: every core the machine has.
pub fn max_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_THREADS)
}

/// How many threads process audio when nobody says: one per performance
/// core on Apple silicon, one per physical core on other Macs, one per core
/// elsewhere.
pub fn automatic_threads() -> usize {
    #[cfg(target_os = "macos")]
    let cores = mac::performance_cores()
        .or_else(mac::physical_cores)
        .unwrap_or_else(max_threads);
    #[cfg(not(target_os = "macos"))]
    let cores = max_threads();
    cores.clamp(1, MAX_THREADS)
}

/// The threads to process audio on, for a request of `requested` (`None`
/// for automatic) where at most `limit` can usefully run at once.
pub fn threads_for(requested: Option<usize>, limit: Option<usize>) -> usize {
    match requested {
        Some(threads) => threads.clamp(1, MAX_THREADS),
        None => {
            let automatic = automatic_threads();
            limit.map_or(automatic, |limit| automatic.min(limit.max(1)))
        }
    }
}

/// A probe that says which kind of core the calling thread is on, where
/// the machine has two kinds and says which core is which.
pub fn core_probe() -> Option<CoreProbe> {
    #[cfg(target_os = "macos")]
    {
        mac::core_probe()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// From the cores a machine lists (each with its number and, where known,
/// its kind), the kind of each core by number. `None` unless both kinds are
/// there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn kinds_by_number(
    cores: &[(usize, Option<olh_core::CoreKind>)],
) -> Option<Vec<Option<olh_core::CoreKind>>> {
    use olh_core::CoreKind;
    let both = [CoreKind::Performance, CoreKind::Efficiency]
        .iter()
        .all(|kind| cores.iter().any(|(_, k)| *k == Some(*kind)));
    if !both {
        return None;
    }
    // Core numbers are small; anything else is not a core list.
    let highest = cores.iter().map(|(n, _)| *n).max()?;
    if highest >= 4096 {
        return None;
    }
    let mut kinds = vec![None; highest + 1];
    for (number, kind) in cores {
        kinds[*number] = *kind;
    }
    Some(kinds)
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) use mac::joined;
#[cfg(target_os = "macos")]
pub use mac::{helper_setup, Workgroup};

/// While alive, the system knows a show is running: on macOS, the app is
/// never napped, its timers stay precise and the Mac does not sleep while
/// idle. Elsewhere it does nothing.
pub struct ShowActivity {
    #[cfg(target_os = "macos")]
    token:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
}

impl ShowActivity {
    pub fn begin() -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{ns_string, NSActivityOptions, NSProcessInfo};
            let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                NSActivityOptions::UserInteractive,
                ns_string!("Running a live show"),
            );
            Self { token }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self {}
        }
    }
}

impl Drop for ShowActivity {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        // SAFETY: the token `beginActivityWithOptions:reason:` returned.
        unsafe {
            objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.token)
        };
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::any::Any;
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::ptr::{self, NonNull};
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
    use olh_core::{CoreKind, CoreProbe, HelperSetup};

    const RTLD_DEFAULT: *mut c_void = -2_isize as *mut c_void;
    const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
    const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;

    #[repr(C)]
    struct TimebaseInfo {
        numer: u32,
        denom: u32,
    }

    extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
        fn pthread_self() -> *mut c_void;
        fn pthread_mach_thread_np(thread: *mut c_void) -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, info: *mut u32, count: u32) -> c_int;
        fn mach_timebase_info(info: *mut TimebaseInfo) -> c_int;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IORegistryEntryFromPath(main_port: u32, path: *const c_char) -> u32;
        fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, it: *mut u32)
            -> c_int;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const CFString,
            allocator: *const c_void,
            options: u32,
        ) -> *mut CFType;
        fn IOObjectRelease(object: u32) -> c_int;
    }

    /// A function of the running system, looked up rather than linked:
    /// these arrived in macOS 11, and a build for older Intel Macs must
    /// still start there.
    ///
    /// # Safety
    /// `T` must be the function pointer type of `name`.
    unsafe fn symbol<T: Copy>(name: &CStr) -> Option<T> {
        let found = dlsym(RTLD_DEFAULT, name.as_ptr());
        (!found.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, T>(&found))
    }

    type JoinFn = unsafe extern "C" fn(*mut c_void, *mut JoinToken) -> c_int;
    type LeaveFn = unsafe extern "C" fn(*mut c_void, *mut JoinToken);
    type MaxParallelFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type ReleaseFn = unsafe extern "C" fn(*mut c_void);
    type CpuNumberFn = unsafe extern "C" fn(*mut usize) -> c_int;

    struct WorkgroupApi {
        join: JoinFn,
        leave: LeaveFn,
        max_parallel: MaxParallelFn,
        release: ReleaseFn,
    }

    fn workgroup_api() -> Option<&'static WorkgroupApi> {
        static API: OnceLock<Option<WorkgroupApi>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            Some(WorkgroupApi {
                join: symbol(c"os_workgroup_join")?,
                leave: symbol(c"os_workgroup_leave")?,
                max_parallel: symbol(c"os_workgroup_max_parallel_threads")?,
                release: symbol(c"os_release")?,
            })
        })
        .as_ref()
    }

    fn sysctl_count(name: &CStr) -> Option<usize> {
        let mut value: i32 = 0;
        let mut size = size_of::<i32>();
        // SAFETY: a read-only query into a buffer of the size given.
        let status = unsafe {
            sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut i32).cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        (status == 0 && size == size_of::<i32>() && value > 0).then_some(value as usize)
    }

    pub fn performance_cores() -> Option<usize> {
        // Level 0 is the fastest; there is a level 1 only with two kinds.
        if sysctl_count(c"hw.nperflevels")? < 2 {
            return None;
        }
        sysctl_count(c"hw.perflevel0.physicalcpu")
    }

    pub fn physical_cores() -> Option<usize> {
        sysctl_count(c"hw.physicalcpu")
    }

    /// The opaque token `os_workgroup_join` fills in (40 bytes on 64-bit
    /// macOS), with room to spare.
    #[repr(C, align(8))]
    pub struct JoinToken([u8; 64]);

    /// An audio device's workgroup: the threads working towards its
    /// deadlines.
    pub struct Workgroup(NonNull<c_void>);

    // SAFETY: an os_workgroup_t is a reference-counted system object that
    // may be used from any thread.
    unsafe impl Send for Workgroup {}
    unsafe impl Sync for Workgroup {}

    impl Workgroup {
        /// Take ownership of a retained `os_workgroup_t`, as a device hands
        /// it out.
        ///
        /// # Safety
        /// `raw` must be a retained `os_workgroup_t` or null.
        pub unsafe fn from_retained(raw: *mut c_void) -> Option<Self> {
            workgroup_api()?;
            NonNull::new(raw).map(Self)
        }

        /// How many threads the system says can usefully work in it at once.
        pub fn max_parallel_threads(&self) -> Option<usize> {
            let api = workgroup_api()?;
            // SAFETY: a valid workgroup and no attributes.
            let n = unsafe { (api.max_parallel)(self.0.as_ptr(), ptr::null_mut()) };
            (n > 0).then_some(n as usize)
        }

        /// Join it with the calling thread until the guard is dropped, on
        /// the same thread.
        fn join(self: &Arc<Self>) -> Option<Joined> {
            let api = workgroup_api()?;
            let mut token = Box::new(JoinToken([0; 64]));
            // SAFETY: a valid workgroup and a token the size it fills.
            let status = unsafe { (api.join)(self.0.as_ptr(), &mut *token) };
            if status != 0 {
                log::warn!("an audio helper could not join the device's workgroup ({status})");
                return None;
            }
            Some(Joined {
                workgroup: self.clone(),
                token,
            })
        }
    }

    impl Drop for Workgroup {
        fn drop(&mut self) {
            if let Some(api) = workgroup_api() {
                // SAFETY: releasing the reference this value owns.
                unsafe { (api.release)(self.0.as_ptr()) };
            }
        }
    }

    /// A thread's membership of a workgroup.
    struct Joined {
        workgroup: Arc<Workgroup>,
        token: Box<JoinToken>,
    }

    impl Drop for Joined {
        fn drop(&mut self) {
            if let Some(api) = workgroup_api() {
                // SAFETY: leaving with the token joining filled in, on the
                // thread that joined (helpers drop it on their own thread).
                unsafe { (api.leave)(self.workgroup.0.as_ptr(), &mut *self.token) };
            }
        }
    }

    /// Make the calling thread a real-time thread with a cycle of `period`,
    /// as CoreAudio's own I/O thread is.
    fn make_realtime(period: Duration) {
        let mut timebase = TimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: plain system queries and a policy for the calling thread.
        unsafe {
            if mach_timebase_info(&mut timebase) != 0 || timebase.numer == 0 {
                return;
            }
            let ticks = |d: Duration| {
                (d.as_nanos() as f64 * timebase.denom as f64 / timebase.numer as f64)
                    .clamp(1.0, u32::MAX as f64) as u32
            };
            let mut policy = [
                ticks(period),     // period
                ticks(period / 2), // computation
                ticks(period),     // constraint
                1,                 // preemptible
            ];
            let status = thread_policy_set(
                pthread_mach_thread_np(pthread_self()),
                THREAD_TIME_CONSTRAINT_POLICY,
                policy.as_mut_ptr(),
                THREAD_TIME_CONSTRAINT_POLICY_COUNT,
            );
            if status != 0 {
                log::warn!("an audio helper could not become a real-time thread ({status})");
            }
        }
    }

    /// Whether what [`helper_setup`] returned is a membership of the
    /// workgroup.
    #[cfg(test)]
    pub(crate) fn joined(prepared: &Box<dyn Any>) -> bool {
        prepared
            .downcast_ref::<Option<Joined>>()
            .is_some_and(Option::is_some)
    }

    /// Prepares helper threads to work alongside a device's I/O thread:
    /// real time with its cycle of `period`, and in its `workgroup`.
    pub fn helper_setup(workgroup: Option<Arc<Workgroup>>, period: Duration) -> HelperSetup {
        Arc::new(move || {
            make_realtime(period);
            let joined = workgroup.as_ref().and_then(|w| w.join());
            Box::new(joined) as Box<dyn Any>
        })
    }

    /// Which kind each core is, by core number, and how to ask the core
    /// number of the calling thread.
    struct Topology {
        cpu_number: CpuNumberFn,
        kinds: Vec<Option<CoreKind>>,
    }

    static TOPOLOGY: OnceLock<Option<Topology>> = OnceLock::new();

    pub fn core_probe() -> Option<CoreProbe> {
        TOPOLOGY
            .get_or_init(topology)
            .as_ref()
            .map(|_| probe as CoreProbe)
    }

    /// Called on audio threads: an atomic load, a register read and a
    /// table lookup.
    fn probe() -> Option<CoreKind> {
        let topology = TOPOLOGY.get()?.as_ref()?;
        let mut number = 0_usize;
        // SAFETY: the function the system exports for this, given room for
        // its answer.
        if unsafe { (topology.cpu_number)(&mut number) } != 0 {
            return None;
        }
        topology.kinds.get(number).copied().flatten()
    }

    /// The cores as the device tree lists them: each core's number
    /// (`logical-cpu-id`, the number the kernel gives it) and its cluster's
    /// kind (`cluster-type`, "P" or "E").
    fn topology() -> Option<Topology> {
        // SAFETY: looked up by its documented signature.
        let cpu_number: CpuNumberFn = unsafe { symbol(c"pthread_cpu_number_np")? };
        let mut cores = Vec::new();
        // SAFETY: registry queries; every object obtained is released.
        unsafe {
            let cpus = IORegistryEntryFromPath(0, c"IODeviceTree:/cpus".as_ptr());
            if cpus == 0 {
                return None;
            }
            let mut iterator = 0;
            let status =
                IORegistryEntryGetChildIterator(cpus, c"IODeviceTree".as_ptr(), &mut iterator);
            IOObjectRelease(cpus);
            if status != 0 {
                return None;
            }
            let number_key = CFString::from_str("logical-cpu-id");
            let kind_key = CFString::from_str("cluster-type");
            loop {
                let cpu = IOIteratorNext(iterator);
                if cpu == 0 {
                    break;
                }
                let number = data(cpu, &number_key)
                    .and_then(|bytes| Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)));
                let kind = data(cpu, &kind_key).and_then(|bytes| match bytes.first() {
                    Some(b'P') => Some(CoreKind::Performance),
                    Some(b'E') => Some(CoreKind::Efficiency),
                    _ => None,
                });
                IOObjectRelease(cpu);
                if let Some(number) = number {
                    cores.push((number as usize, kind));
                }
            }
            IOObjectRelease(iterator);
        }
        let kinds = super::kinds_by_number(&cores)?;
        Some(Topology { cpu_number, kinds })
    }

    /// A data property of a registry entry, as bytes.
    unsafe fn data(entry: u32, key: &CFRetained<CFString>) -> Option<Vec<u8>> {
        let key: &CFString = key;
        let raw = IORegistryEntryCreateCFProperty(entry, key, ptr::null(), 0);
        let value: CFRetained<CFType> = CFRetained::from_raw(NonNull::new(raw)?);
        value.downcast_ref::<CFData>().map(CFData::to_vec)
    }
}

#[cfg(test)]
mod tests {
    use olh_core::CoreKind::{Efficiency, Performance};

    use super::*;

    #[test]
    fn a_core_list_with_both_kinds_becomes_a_table() {
        // An M1: four efficiency cores, then four performance cores.
        let m1: Vec<_> = (0..8)
            .map(|n| (n, Some(if n < 4 { Efficiency } else { Performance })))
            .collect();
        let kinds = kinds_by_number(&m1).unwrap();
        assert_eq!(kinds.len(), 8);
        assert_eq!(kinds[0], Some(Efficiency));
        assert_eq!(kinds[7], Some(Performance));
        // Listed out of order, with a gap.
        let kinds = kinds_by_number(&[(5, Some(Performance)), (0, Some(Efficiency))]).unwrap();
        assert_eq!(
            kinds,
            vec![Some(Efficiency), None, None, None, None, Some(Performance)]
        );
    }

    #[test]
    fn a_machine_with_one_kind_of_core_says_nothing() {
        assert_eq!(kinds_by_number(&[]), None);
        assert_eq!(
            kinds_by_number(&[(0, Some(Performance)), (1, Some(Performance))]),
            None
        );
        assert_eq!(kinds_by_number(&[(0, None), (1, None)]), None);
        assert_eq!(
            kinds_by_number(&[(0, Some(Efficiency)), (99_999, Some(Performance))]),
            None
        );
    }

    #[test]
    fn thread_counts_stay_in_range() {
        assert!(automatic_threads() >= 1);
        assert!(automatic_threads() <= MAX_THREADS);
        assert!(max_threads() >= 1);
        assert_eq!(threads_for(Some(0), None), 1);
        assert_eq!(threads_for(Some(3), Some(1)), 3, "asked for is asked for");
        assert_eq!(threads_for(Some(10_000), None), MAX_THREADS);
        assert_eq!(threads_for(None, Some(1)), 1);
        assert_eq!(threads_for(None, None), automatic_threads());
    }

    #[test]
    fn the_probe_answers_where_there_is_one() {
        if let Some(probe) = core_probe() {
            assert!(probe().is_some());
        }
    }
}
