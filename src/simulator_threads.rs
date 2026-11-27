//! Deterministic cooperative multi-threaded guest scheduler for POSIX pthreads and CFRunLoop.

use std::collections::BTreeMap;

pub const MAX_GUEST_THREADS: usize = 32;
pub const THREAD_STACK_SIZE: usize = 2 * 1024 * 1024;
pub const THREAD_STACK_STRIDE: u64 = 4 * 1024 * 1024;
pub const TIME_SLICE_STEPS: u64 = 4_000;

#[derive(Clone, Default)]
#[repr(C)]
pub struct Flags {
    pub negative: bool,
    pub zero: bool,
    pub carry: bool,
    pub overflow: bool,
}

impl Flags {
    #[inline(always)]
    pub fn arithmetic(&mut self, left: u64, right: u64, subtract: bool, wide: bool) -> u64 {
        let mask = if wide { u64::MAX } else { u64::from(u32::MAX) };
        let sign = (mask >> 1) + 1;
        let left = left & mask;
        let right = right & mask;
        let result = if subtract {
            left.wrapping_sub(right)
        } else {
            left.wrapping_add(right)
        } & mask;
        self.negative = result & sign != 0;
        self.zero = result == 0;
        self.carry = if subtract {
            left >= right
        } else {
            left > mask - right
        };
        self.overflow = if subtract {
            (left ^ right) & (left ^ result) & sign != 0
        } else {
            !(left ^ right) & (left ^ result) & sign != 0
        };
        result
    }

    #[inline(always)]
    pub fn matches(&self, condition: u32) -> bool {
        let satisfied = match condition >> 1 {
            0 => self.zero,
            1 => self.carry,
            2 => self.negative,
            3 => self.overflow,
            4 => self.carry && !self.zero,
            5 => self.negative == self.overflow,
            6 => !self.zero && self.negative == self.overflow,
            _ => return true,
        };
        satisfied != (condition & 1 != 0)
    }
}

/// Darwin's `ETIMEDOUT`.
const ETIMEDOUT: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Runnable,
    BlockedOnMutex {
        mutex: u64,
        return_pc: u64,
    },
    BlockedOnCond {
        cond: u64,
        mutex: u64,
        return_pc: u64,
        /// The guest time a timed wait gives up at.
        deadline: Option<u64>,
    },
    BlockedOnRunLoop {
        run_loop: u64,
        return_pc: u64,
    },
    BlockedOnKqueue {
        queue: i32,
    },
    /// Waiting in `dispatch_semaphore_wait` until a signal or the guest-time
    /// deadline, if any.
    BlockedOnSemaphore {
        semaphore: u64,
        return_pc: u64,
        deadline: Option<u64>,
    },
    BlockedOnJoin {
        target: u64,
        retval_out: u64,
        return_pc: u64,
    },
    /// Waiting in `dispatch_sync` for its queue.
    BlockedOnDispatch {
        return_pc: u64,
    },
    /// Waiting in `dispatch_group_wait` until the group empties or the guest-time
    /// deadline, if any.
    BlockedOnGroup {
        group: u64,
        return_pc: u64,
        deadline: Option<u64>,
    },
    /// A dispatch worker with no work item to run.
    IdleDispatchWorker,
    Exited(u64),
}

#[derive(Clone, Debug)]
pub enum QsortStep {
    CompareChildren { left: usize, right: usize },
    CompareRoot { child: usize },
}

#[derive(Clone, Debug)]
pub struct QsortFrame {
    pub base: u64,
    pub width: usize,
    pub compar: u64,
    pub return_pc: u64,
    pub building: bool,
    pub build_idx: usize,
    pub end: usize,
    pub root: usize,
    pub step: QsortStep,
}

impl QsortFrame {
    pub fn start(
        base: u64,
        nel: usize,
        width: usize,
        compar: u64,
        return_pc: u64,
    ) -> Option<(Self, (u64, u64))> {
        if nel <= 1 || width == 0 {
            return None;
        }
        let build_idx = (nel - 2) / 2;
        let mut frame = Self {
            base,
            width,
            compar,
            return_pc,
            building: true,
            build_idx,
            end: nel - 1,
            root: build_idx,
            step: QsortStep::CompareRoot { child: 0 },
        };
        let pair = frame.prepare_sift()?;
        Some((frame, pair))
    }

    pub fn prepare_sift(&mut self) -> Option<(u64, u64)> {
        let left = self.root * 2 + 1;
        if left > self.end {
            return None;
        }
        let right = left + 1;
        if right <= self.end {
            self.step = QsortStep::CompareChildren { left, right };
            Some((
                self.base + (left * self.width) as u64,
                self.base + (right * self.width) as u64,
            ))
        } else {
            self.step = QsortStep::CompareRoot { child: left };
            Some((
                self.base + (self.root * self.width) as u64,
                self.base + (left * self.width) as u64,
            ))
        }
    }

    /// Advance after guest `compar` returned `cmp`. Returns `Some((a, b))` for next compare,
    /// `None` when sorting is complete, and optionally a `(addr1, addr2)` pair to swap first.
    pub fn advance(
        &mut self,
        cmp: i32,
        mut swap: impl FnMut(u64, u64, usize) -> Result<(), String>,
    ) -> Result<Option<(u64, u64)>, String> {
        match self.step {
            QsortStep::CompareChildren { left, right } => {
                let child = if cmp < 0 { right } else { left };
                self.step = QsortStep::CompareRoot { child };
                return Ok(Some((
                    self.base + (self.root * self.width) as u64,
                    self.base + (child * self.width) as u64,
                )));
            }
            QsortStep::CompareRoot { child } => {
                if cmp < 0 {
                    swap(
                        self.base + (self.root * self.width) as u64,
                        self.base + (child * self.width) as u64,
                        self.width,
                    )?;
                    self.root = child;
                    if let Some(pair) = self.prepare_sift() {
                        return Ok(Some(pair));
                    }
                }
            }
        }
        loop {
            if self.building {
                if self.build_idx > 0 {
                    self.build_idx -= 1;
                    self.root = self.build_idx;
                    if let Some(pair) = self.prepare_sift() {
                        return Ok(Some(pair));
                    }
                    continue;
                }
                self.building = false;
            }
            if self.end == 0 {
                return Ok(None);
            }
            swap(
                self.base,
                self.base + (self.end * self.width) as u64,
                self.width,
            )?;
            self.end -= 1;
            if self.end == 0 {
                return Ok(None);
            }
            self.root = 0;
            if let Some(pair) = self.prepare_sift() {
                return Ok(Some(pair));
            }
        }
    }
}

pub struct GuestThread {
    pub handle: u64,
    pub mach_port: u64,
    pub executed_steps: u64,
    pub kevent_deadline: Option<u64>,
    pub run_loop_deadline: Option<u64>,
    pub pc: u64,
    pub sp: u64,
    pub stack_base: u64,
    pub stack: Vec<u8>,
    pub registers: [u64; 32],
    pub vectors: [[u8; 16]; 32],
    pub flags: Flags,
    pub cxx_frames: Vec<(u64, Vec<u64>, u64)>,
    pub qsort_frames: Vec<QsortFrame>,
    pub tlv_storage: BTreeMap<u64, u64>,
    pub pthread_specific: BTreeMap<u64, u64>,
    pub name: String,
    pub run_loop: Option<u64>,
    pub state: ThreadState,
    /// The `qos_class_t` that `qos_class_self` reports.
    pub qos: u32,
}

impl GuestThread {
    pub fn new(
        id: usize,
        handle: u64,
        stack_top: u64,
        stack_size: usize,
        entry_pc: u64,
        return_pc: u64,
        args: &[u64],
    ) -> Self {
        let mut registers = [0_u64; 32];
        for (i, &val) in args.iter().enumerate() {
            registers[i] = val;
        }
        registers[30] = return_pc;
        Self {
            handle,
            mach_port: (id + 1) as u64,
            executed_steps: 0,
            kevent_deadline: None,
            run_loop_deadline: None,
            pc: entry_pc,
            sp: stack_top,
            stack_base: stack_top - stack_size as u64,
            stack: vec![0; stack_size],
            registers,
            vectors: [[0; 16]; 32],
            flags: Flags::default(),
            cxx_frames: Vec::new(),
            qsort_frames: Vec::new(),
            tlv_storage: BTreeMap::new(),
            pthread_specific: BTreeMap::new(),
            name: if id == 0 {
                "main".to_owned()
            } else {
                format!("thread-{id}")
            },
            run_loop: None,
            state: ThreadState::Runnable,
            // The main thread runs at user-interactive QoS; other threads start
            // unspecified until dispatch runs work on them.
            qos: if id == 0 {
                crate::simulator_dispatch::QOS_USER_INTERACTIVE
            } else {
                crate::simulator_dispatch::QOS_UNSPECIFIED
            },
        }
    }
}

#[derive(Default)]
pub struct MutexState {
    pub owner: Option<usize>,
    pub count: usize,
    pub recursive: bool,
}

#[derive(Default)]
pub struct RwLockState {
    pub readers: usize,
    pub writer: Option<usize>,
}

pub struct RunLoopRecord {
    pub pending_wake: bool,
    pub stopped: bool,
    pub timers: Vec<u64>,
}

impl RunLoopRecord {
    pub fn new() -> Self {
        Self {
            pending_wake: false,
            stopped: false,
            timers: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct SyncState {
    pub mutexes: BTreeMap<u64, MutexState>,
    pub rwlocks: BTreeMap<u64, RwLockState>,
    pub semaphores: BTreeMap<u64, i64>,
    pub run_loops: BTreeMap<u64, RunLoopRecord>,
    pub timer_run_loop: BTreeMap<u64, u64>,
    pub next_pthread_key: u64,
    pub next_semaphore: u64,
}

impl SyncState {
    pub fn next_runnable(threads: &[GuestThread], current: usize) -> Option<usize> {
        let n = threads.len();
        for offset in 1..=n {
            let idx = (current + offset) % n;
            if threads[idx].state == ThreadState::Runnable {
                return Some(idx);
            }
        }
        None
    }

    pub fn try_acquire_mutex(
        &mut self,
        mutex: u64,
        tid: usize,
        recursive_hint: bool,
    ) -> Result<bool, String> {
        let entry = self.mutexes.entry(mutex).or_insert_with(|| MutexState {
            owner: None,
            count: 0,
            recursive: recursive_hint,
        });
        if recursive_hint {
            entry.recursive = true;
        }
        match entry.owner {
            None => {
                entry.owner = Some(tid);
                entry.count = 1;
                Ok(true)
            }
            Some(owner) if owner == tid => {
                if entry.recursive {
                    entry.count += 1;
                    Ok(true)
                } else {
                    Err(format!(
                        "Guest pthread mutex {mutex:#x} would deadlock on thread {tid}."
                    ))
                }
            }
            Some(_) => Ok(false),
        }
    }

    pub fn unlock_mutex(
        &mut self,
        mutex: u64,
        tid: usize,
        threads: &mut [GuestThread],
    ) -> Result<(), String> {
        let entry = self
            .mutexes
            .get_mut(&mutex)
            .ok_or_else(|| format!("Guest pthread mutex {mutex:#x} is not locked."))?;
        if entry.owner != Some(tid) || entry.count == 0 {
            return Err(format!("Guest pthread mutex {mutex:#x} is not locked."));
        }
        entry.count -= 1;
        if entry.count > 0 {
            return Ok(());
        }
        entry.owner = None;
        if let Some((waiter_idx, waiter)) = threads.iter_mut().enumerate().find(
            |(_, t)| matches!(t.state, ThreadState::BlockedOnMutex { mutex: m, .. } if m == mutex),
        ) {
            let ThreadState::BlockedOnMutex { return_pc, .. } = waiter.state else {
                unreachable!();
            };
            entry.owner = Some(waiter_idx);
            entry.count = 1;
            waiter.registers[0] = 0;
            waiter.pc = return_pc;
            waiter.state = ThreadState::Runnable;
        }
        Ok(())
    }

    pub fn wake_cond(&mut self, cond: u64, all: bool, threads: &mut [GuestThread]) {
        for (idx, thread) in threads.iter_mut().enumerate() {
            let ThreadState::BlockedOnCond {
                cond: c,
                mutex,
                return_pc,
                ..
            } = thread.state
            else {
                continue;
            };
            if c != cond {
                continue;
            }
            let entry = self.mutexes.entry(mutex).or_default();
            if entry.owner.is_none() {
                entry.owner = Some(idx);
                entry.count = 1;
                thread.registers[0] = 0;
                thread.pc = return_pc;
                thread.state = ThreadState::Runnable;
            } else {
                thread.state = ThreadState::BlockedOnMutex { mutex, return_pc };
            }
            if !all {
                break;
            }
        }
    }

    /// Ends the timed condition waits whose deadline has passed: each thread
    /// takes its mutex back, or waits for it, and gets `ETIMEDOUT`.
    pub fn time_out_cond_waits(&mut self, now: u64, threads: &mut [GuestThread]) {
        for (idx, thread) in threads.iter_mut().enumerate() {
            let ThreadState::BlockedOnCond {
                mutex,
                return_pc,
                deadline: Some(deadline),
                ..
            } = thread.state
            else {
                continue;
            };
            if deadline > now {
                continue;
            }
            let entry = self.mutexes.entry(mutex).or_default();
            if entry.owner.is_none() {
                entry.owner = Some(idx);
                entry.count = 1;
                thread.registers[0] = ETIMEDOUT;
                thread.pc = return_pc;
                thread.state = ThreadState::Runnable;
            } else {
                // Taking the mutex later returns 0, which callers treat as a
                // spurious wakeup and check their condition again.
                thread.state = ThreadState::BlockedOnMutex { mutex, return_pc };
            }
        }
    }

    pub fn wake_run_loop(&mut self, run_loop: u64, stopped: bool, threads: &mut [GuestThread]) {
        let record = self
            .run_loops
            .entry(run_loop)
            .or_insert_with(RunLoopRecord::new);
        if stopped {
            record.stopped = true;
        } else {
            record.pending_wake = true;
        }
        for thread in threads.iter_mut() {
            let ThreadState::BlockedOnRunLoop {
                run_loop: rl,
                return_pc,
            } = thread.state
            else {
                continue;
            };
            if rl != run_loop {
                continue;
            }
            if stopped {
                record.stopped = false;
                thread.registers[0] = 2; // kCFRunLoopRunStopped
            } else {
                record.pending_wake = false;
                thread.registers[0] = 4; // kCFRunLoopRunHandledSource
            }
            thread.pc = return_pc;
            thread.run_loop_deadline = None;
            thread.state = ThreadState::Runnable;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(cond: u64, mutex: u64, deadline: Option<u64>) -> GuestThread {
        let mut thread = GuestThread::new(1, 0, 0x1000, 0x1000, 0, 0, &[]);
        thread.state = ThreadState::BlockedOnCond { cond, mutex, return_pc: 0x40, deadline };
        thread
    }

    #[test]
    fn timed_condition_waits_time_out_with_their_mutex() {
        let mut sync = SyncState::default();
        let mut threads = vec![waiting(1, 2, Some(100)), waiting(1, 2, None)];
        sync.time_out_cond_waits(99, &mut threads);
        assert!(matches!(threads[0].state, ThreadState::BlockedOnCond { .. }));
        sync.time_out_cond_waits(100, &mut threads);
        assert_eq!(threads[0].state, ThreadState::Runnable);
        assert_eq!((threads[0].registers[0], threads[0].pc), (ETIMEDOUT, 0x40));
        assert_eq!(sync.mutexes[&2].owner, Some(0));
        // The untimed wait stays blocked.
        assert!(matches!(threads[1].state, ThreadState::BlockedOnCond { .. }));
        // A timed wait whose mutex is held waits for it instead.
        let mut threads = vec![threads.remove(0), waiting(3, 2, Some(5))];
        sync.time_out_cond_waits(5, &mut threads);
        assert_eq!(threads[1].state, ThreadState::BlockedOnMutex { mutex: 2, return_pc: 0x40 });
    }
}
