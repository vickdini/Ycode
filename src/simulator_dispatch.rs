//! libdispatch queues that run work off the main thread.
//!
//! The main queue stays in the simulator's run loop. Every other queue lives here:
//! the global queues (one concurrent queue per QoS class) and the queues the app
//! creates. Work items run on dispatch worker threads, which are ordinary guest
//! threads that the cooperative scheduler interleaves with the app's own threads.
//! A serial queue runs one item at a time in order. A concurrent queue runs items
//! side by side, except that a barrier item waits for the items before it to finish
//! and runs alone until it returns.
//!
//! `dispatch_sync` runs the item on the calling thread, as libdispatch does. When
//! the queue is busy or has items ahead, the caller blocks until the dispatcher
//! grants it the queue. A sync call onto a serial queue that the calling thread is
//! already running is the deadlock libdispatch reports, so it stops the app.
//!
//! The dispatcher only keeps the queue state. The simulator runs the work, wakes
//! threads, and starts workers (see [`Dispatcher::take`] and [`Dispatcher::grants`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// `qos_class_t` values.
pub const QOS_USER_INTERACTIVE: u32 = 0x21;
pub const QOS_USER_INITIATED: u32 = 0x19;
pub const QOS_DEFAULT: u32 = 0x15;
pub const QOS_UTILITY: u32 = 0x11;
pub const QOS_BACKGROUND: u32 = 0x09;
pub const QOS_UNSPECIFIED: u32 = 0x00;

/// `DISPATCH_TIME_FOREVER`.
pub const TIME_FOREVER: u64 = u64::MAX;
/// `DISPATCH_WALLTIME_NOW`.
pub const WALLTIME_NOW: u64 = u64::MAX - 1;
/// What `dispatch_semaphore_wait` and `dispatch_group_wait` return on timeout
/// (`KERN_OPERATION_TIMED_OUT`).
pub const TIMED_OUT: u64 = 49;
/// The guest wall clock (`gettimeofday`, `time`) reads this many seconds since 1970
/// at guest time 0.
pub const WALL_CLOCK_EPOCH_SECONDS: u64 = 1_760_000_000;
const NSEC_PER_SEC: u64 = 1_000_000_000;

/// The guest wall clock in nanoseconds since 1970.
fn wall_now(now: u64) -> u64 {
    (WALL_CLOCK_EPOCH_SECONDS * NSEC_PER_SEC).saturating_add(now)
}

/// Adds a signed nanosecond delta, or `None` past `Int64.max`, which libdispatch
/// reads as forever.
fn offset(base: u64, delta: i64) -> Option<u64> {
    let sum = if delta >= 0 {
        base.checked_add(delta as u64)?
    } else {
        base.saturating_sub(delta.unsigned_abs())
    };
    (sum <= i64::MAX as u64).then_some(sum)
}

/// A wall-clock `dispatch_time_t`: the negated nanoseconds since 1970, as
/// libdispatch encodes it.
fn wall_time(nanoseconds: Option<u64>) -> u64 {
    match nanoseconds {
        Some(nanoseconds) => (nanoseconds as i64).wrapping_neg() as u64,
        None => TIME_FOREVER,
    }
}

/// `dispatch_time(when, delta)`. Uptime values are guest nanoseconds; wall-clock
/// values (from `dispatch_walltime` or `DISPATCH_WALLTIME_NOW`) stay wall-clock.
pub fn time(when: u64, delta: i64, now: u64) -> u64 {
    match when {
        TIME_FOREVER => TIME_FOREVER,
        WALLTIME_NOW => wall_time(offset(wall_now(now), delta)),
        when if when >> 63 != 0 => wall_time(offset((when as i64).wrapping_neg() as u64, delta)),
        when => {
            let base = if when == 0 { now } else { when };
            offset(base, delta).unwrap_or(TIME_FOREVER)
        }
    }
}

/// `dispatch_walltime(when, delta)`: `when` is a `timespec` (seconds, nanoseconds)
/// or, when absent, the current wall-clock time.
pub fn walltime(when: Option<(i64, i64)>, delta: i64, now: u64) -> u64 {
    let base = match when {
        Some((seconds, nanoseconds)) => (seconds.max(0) as u64)
            .saturating_mul(NSEC_PER_SEC)
            .saturating_add(nanoseconds.max(0) as u64),
        None => wall_now(now),
    };
    wall_time(offset(base, delta))
}

/// The guest uptime at which a `dispatch_time_t` deadline passes, or `None` for
/// `DISPATCH_TIME_FOREVER`. Wall-clock deadlines convert through the guest wall
/// clock.
pub fn deadline(when: u64, now: u64) -> Option<u64> {
    match when {
        TIME_FOREVER => None,
        0 => Some(now),
        WALLTIME_NOW => Some(now),
        when if when >> 63 != 0 => {
            let wall = (when as i64).wrapping_neg() as u64;
            Some(wall.saturating_sub(WALL_CLOCK_EPOCH_SECONDS * NSEC_PER_SEC))
        }
        when => Some(when),
    }
}

/// Worker threads the dispatcher may start. Workers blocked in a sync call or a
/// semaphore keep their thread, so more start while work is ready, up to this cap.
pub const MAX_WORKERS: usize = 8;

/// The `qos_class_t` of a `dispatch_get_global_queue` identifier: a QoS class, or a
/// legacy `DISPATCH_QUEUE_PRIORITY_*` value.
pub fn global_qos(identifier: i64) -> u32 {
    match identifier {
        2 => QOS_USER_INITIATED,
        0 => QOS_DEFAULT,
        -2 => QOS_UTILITY,
        -32768 => QOS_BACKGROUND,
        0x21 | 0x19 | 0x15 | 0x11 | 0x09 => identifier as u32,
        _ => QOS_DEFAULT,
    }
}

/// Code a thread runs for a work item: a block's invoke function with the block in
/// x0, a `dispatch_*_f` function with its context in x0, or a Swift closure with
/// its context in x20 and an indirect result in x8. `dispatch_apply` iterations
/// also take their index in x1 (or in x0, for Swift closures).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    pub pc: u64,
    pub x0: u64,
    pub x1: Option<u64>,
    pub x8: Option<u64>,
    pub x20: Option<u64>,
    /// A copied block to release after it runs, or 0.
    pub block: u64,
    /// The QoS the item asked for (`async(qos:)`, `dispatch_block_create_with_qos_class`).
    pub qos: Option<QosOverride>,
}

/// A work item's own QoS class. It applies when the queue has none, or with
/// `.enforceQoS` when it is higher than the queue's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosOverride {
    pub qos: u32,
    pub enforce: bool,
}

impl Work {
    /// A block the dispatcher holds a reference to.
    pub fn copied_block(block: u64, invoke: u64) -> Self {
        Self {
            pc: invoke,
            x0: block,
            x1: None,
            x8: None,
            x20: None,
            block,
            qos: None,
        }
    }

    /// A block or function the caller keeps alive while it waits.
    pub fn borrowed(pc: u64, x0: u64) -> Self {
        Self {
            pc,
            x0,
            x1: None,
            x8: None,
            x20: None,
            block: 0,
            qos: None,
        }
    }
}

/// Where a work item goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The simulator's main queue.
    Main,
    Queue(u64),
}

#[derive(Clone, Debug)]
enum ItemKind {
    Async {
        group: Option<u64>,
    },
    /// A blocked `dispatch_sync` caller and the address its call returns to.
    Sync {
        tid: usize,
        return_pc: u64,
    },
}

#[derive(Clone, Debug)]
struct Item {
    work: Work,
    barrier: bool,
    kind: ItemKind,
}

#[derive(Debug)]
struct Queue {
    label: String,
    concurrent: bool,
    qos: u32,
    /// Items running now, on workers or sync callers.
    running: usize,
    barrier_running: bool,
    items: VecDeque<Item>,
    /// Threads running this queue's items, for deadlock checks.
    owners: Vec<usize>,
    order: u64,
    /// The queue this one's items also run through (`dispatch_set_target_queue`).
    target: Option<u64>,
    /// Items of queues that target this one, directly or not, running now.
    through: usize,
    /// `dispatch_suspend` calls not yet balanced by `dispatch_resume`.
    suspended: u32,
    /// Created inactive and not yet activated.
    inactive: bool,
}

impl Queue {
    /// Whether this queue alone would let an item start: it is active and not
    /// suspended, and a serial queue or a barrier has nothing else running in it or
    /// through it, while a plain item on a concurrent queue only waits for a
    /// barrier.
    fn admits(&self, barrier: bool) -> bool {
        if self.suspended > 0 || self.inactive {
            return false;
        }
        if !self.concurrent || barrier {
            self.running + self.through == 0
        } else {
            !self.barrier_running
        }
    }

    fn start(&mut self, barrier: bool, tid: usize) {
        self.running += 1;
        self.barrier_running = barrier || !self.concurrent;
        self.owners.push(tid);
    }

    fn finish(&mut self, tid: usize) {
        self.running = self.running.saturating_sub(1);
        if self.running == 0 {
            self.barrier_running = false;
        }
        if let Some(index) = self.owners.iter().position(|&owner| owner == tid) {
            self.owners.swap_remove(index);
        }
    }
}

/// An item a worker runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub queue: u64,
    pub work: Work,
    pub qos: u32,
    group: Option<u64>,
}

/// A queue a thread holds while it runs a sync item, and where the call returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncFrame {
    pub queue: u64,
    pub return_pc: u64,
    /// The thread's QoS before the item, restored when it returns.
    pub qos: u32,
}

/// A blocked sync caller that may now run its item on its own thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub tid: usize,
    pub work: Work,
    pub qos: u32,
}

/// How a `dispatch_sync` call proceeds.
#[derive(Debug, PartialEq, Eq)]
pub enum SyncStart {
    /// The queue is free: run the item now on the calling thread.
    Run { qos: u32 },
    /// The caller blocks until a [`Grant`] lets it run the item.
    Wait,
}

/// What a group or main-queue change asks of the simulator.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// Work for the main queue, such as a group's main-queue notification.
    pub main: Vec<Work>,
    /// Threads blocked in `dispatch_group_wait` that may continue.
    pub wake: Vec<usize>,
}

#[derive(Debug, Default)]
struct Group {
    pending: usize,
    notify: Vec<(Target, Work)>,
    waiters: Vec<usize>,
}

/// A `DISPATCH_SOURCE_TYPE_TIMER` source. Sources start inactive; the first
/// `dispatch_resume` (or `dispatch_activate`) starts delivering events.
#[derive(Debug)]
struct Source {
    target: Target,
    suspended: u32,
    inactive: bool,
    cancelled: bool,
    /// The cancel handler still has to run once the source is active.
    cancel_pending: bool,
    /// The next fire time in guest nanoseconds, and the interval after it.
    next: Option<u64>,
    interval: Option<u64>,
    handler: Option<Work>,
    cancel_handler: Option<Work>,
    /// Fires since the handler last ran, as `dispatch_source_get_data` reports.
    data: u64,
}

impl Source {
    fn live(&self) -> bool {
        !self.inactive && self.suspended == 0 && !self.cancelled
    }
}

#[derive(Debug, Default)]
pub struct Dispatcher {
    queues: BTreeMap<u64, Queue>,
    /// QoS class → global queue handle.
    globals: BTreeMap<u32, u64>,
    groups: BTreeMap<u64, Group>,
    sources: BTreeMap<u64, Source>,
    /// `dispatch_after` items waiting for their deadline: (deadline, queue, work).
    delayed: Vec<(u64, u64, Work)>,
    next_order: u64,
    /// Worker thread → the item it runs.
    jobs: BTreeMap<usize, Job>,
    /// Thread → the queues it holds for sync items, innermost last.
    sync_frames: BTreeMap<usize, Vec<SyncFrame>>,
    /// Worker thread ids.
    pub workers: BTreeSet<usize>,
    /// `dispatch_queue_set_specific` values: (queue, key) → context.
    specifics: BTreeMap<(u64, u64), u64>,
}

/// Target chains longer than this are treated as cycles.
const MAX_TARGET_DEPTH: usize = 64;

impl Dispatcher {
    /// Registers a queue the app created.
    pub fn create_queue(&mut self, handle: u64, label: &str, concurrent: bool, qos: u32) {
        self.next_order += 1;
        self.queues.insert(
            handle,
            Queue {
                label: label.to_owned(),
                concurrent,
                qos,
                running: 0,
                barrier_running: false,
                items: VecDeque::new(),
                owners: Vec::new(),
                order: self.next_order,
                target: None,
                through: 0,
                suspended: 0,
                inactive: false,
            },
        );
    }

    /// Makes a new queue inactive until `dispatch_activate`, as
    /// `DispatchQueue.Attributes.initiallyInactive` does.
    pub fn set_inactive(&mut self, handle: u64) -> Result<(), String> {
        self.queue_mut(handle)?.inactive = true;
        Ok(())
    }

    /// The global concurrent queue for a QoS class, made with `allocate` the first
    /// time.
    pub fn global(&mut self, qos: u32, allocate: impl FnOnce() -> u64) -> u64 {
        if let Some(&handle) = self.globals.get(&qos) {
            return handle;
        }
        let handle = allocate();
        let label = format!("com.apple.root.qos-{qos:#x}");
        self.create_queue(handle, &label, true, qos);
        self.globals.insert(qos, handle);
        handle
    }

    pub fn is_queue(&self, handle: u64) -> bool {
        self.queues.contains_key(&handle)
    }

    /// A queue or a source: something `dispatch_suspend` and friends apply to.
    pub fn is_object(&self, handle: u64) -> bool {
        self.queues.contains_key(&handle) || self.sources.contains_key(&handle)
    }

    fn queue_mut(&mut self, handle: u64) -> Result<&mut Queue, String> {
        self.queues
            .get_mut(&handle)
            .ok_or_else(|| format!("Unknown dispatch queue {handle:#x}."))
    }

    /// The queues `handle`'s items run through: its target, that queue's target,
    /// and so on.
    fn ancestors(&self, handle: u64) -> Vec<u64> {
        let mut chain = Vec::new();
        let mut current = self.queues.get(&handle).and_then(|queue| queue.target);
        while let Some(queue) = current {
            if chain.len() >= MAX_TARGET_DEPTH || chain.contains(&queue) {
                break;
            }
            chain.push(queue);
            current = self.queues.get(&queue).and_then(|queue| queue.target);
        }
        chain
    }

    /// `dispatch_queue_set_specific`; a null context removes the key.
    pub fn set_specific(&mut self, queue: u64, key: u64, context: u64) {
        if context == 0 {
            self.specifics.remove(&(queue, key));
        } else {
            self.specifics.insert((queue, key), context);
        }
    }

    /// `dispatch_queue_get_specific`.
    pub fn queue_specific(&self, queue: u64, key: u64) -> u64 {
        self.specifics.get(&(queue, key)).copied().unwrap_or(0)
    }

    /// The queue thread `tid` runs an item of: its innermost sync item, else its
    /// async job, else the main queue on the main thread.
    pub fn current_queue(&self, tid: usize, main_queue: u64) -> Option<u64> {
        self.sync_frames
            .get(&tid)
            .and_then(|frames| frames.last())
            .map(|frame| frame.queue)
            .or_else(|| self.jobs.get(&tid).map(|job| job.queue))
            .or((tid == 0).then_some(main_queue))
    }

    /// `dispatch_get_specific`: the key on the current queue, or on the queues it
    /// targets.
    pub fn get_specific(&self, tid: usize, main_queue: u64, key: u64) -> u64 {
        let Some(queue) = self.current_queue(tid, main_queue) else {
            return 0;
        };
        std::iter::once(queue)
            .chain(self.ancestors(queue))
            .find_map(|queue| self.specifics.get(&(queue, key)).copied())
            .unwrap_or(0)
    }

    /// `dispatch_set_target_queue`: `target` of `None` is the default (global)
    /// target. Main-queue targets run on dispatch workers like the default.
    pub fn set_target(&mut self, handle: u64, target: Option<u64>) -> Result<(), String> {
        if self.globals.values().any(|&global| global == handle) {
            return Ok(());
        }
        let target = target.filter(|target| self.queues.contains_key(target));
        if let Some(target) = target
            && (target == handle || self.ancestors(target).contains(&handle))
        {
            return Err(format!(
                "dispatch_set_target_queue would make queue {handle:#x} target itself."
            ));
        }
        if self.queues.contains_key(&handle) {
            self.queue_mut(handle)?.target = target;
        } else if let Some(source) = self.sources.get_mut(&handle) {
            source.target = target.map_or(Target::Main, Target::Queue);
        }
        Ok(())
    }

    /// The QoS class a queue or its nearest target names, if any.
    fn specified_qos(&self, handle: u64) -> Option<u32> {
        std::iter::once(handle)
            .chain(self.ancestors(handle))
            .filter_map(|queue| self.queues.get(&queue))
            .map(|queue| queue.qos)
            .find(|&qos| qos != QOS_UNSPECIFIED)
    }

    /// The QoS work on `queue` runs at: the queue's class or its target's, or the
    /// default class.
    fn qos(&self, handle: u64) -> u32 {
        self.specified_qos(handle).unwrap_or(QOS_DEFAULT)
    }

    /// The QoS an item runs at, given its own QoS if it has one.
    fn item_qos(&self, handle: u64, work: &Work) -> u32 {
        let queue = self.specified_qos(handle);
        match (work.qos, queue) {
            (Some(item), Some(queue)) if item.enforce => item.qos.max(queue),
            (Some(item), None) => item.qos,
            (_, queue) => queue.unwrap_or(QOS_DEFAULT),
        }
    }

    /// Whether an item (a barrier or not) at the head of `handle` may start: the
    /// queue admits it, and so does every queue it targets.
    fn admits(&self, handle: u64, barrier: bool) -> bool {
        let Some(queue) = self.queues.get(&handle) else {
            return false;
        };
        queue.admits(barrier)
            && self
                .ancestors(handle)
                .into_iter()
                .filter_map(|ancestor| self.queues.get(&ancestor))
                .all(|ancestor| ancestor.admits(false))
    }

    /// Whether the head item of `handle` may start, and whether it is async.
    fn head_ready(&self, handle: u64) -> Option<bool> {
        let head = self.queues.get(&handle)?.items.front()?;
        self.admits(handle, head.barrier)
            .then_some(matches!(head.kind, ItemKind::Async { .. }))
    }

    fn start_item(&mut self, handle: u64, barrier: bool, tid: usize) {
        for ancestor in self.ancestors(handle) {
            if let Some(queue) = self.queues.get_mut(&ancestor) {
                queue.through += 1;
            }
        }
        if let Some(queue) = self.queues.get_mut(&handle) {
            queue.start(barrier, tid);
        }
    }

    fn finish_item(&mut self, handle: u64, tid: usize) -> Result<(), String> {
        for ancestor in self.ancestors(handle) {
            if let Some(queue) = self.queues.get_mut(&ancestor) {
                queue.through = queue.through.saturating_sub(1);
            }
        }
        self.queue_mut(handle)?.finish(tid);
        Ok(())
    }

    /// `dispatch_async` and its group and barrier forms.
    pub fn submit(
        &mut self,
        queue: u64,
        work: Work,
        barrier: bool,
        group: Option<u64>,
    ) -> Result<(), String> {
        if let Some(group) = group {
            self.group_enter(group);
        }
        self.queue_mut(queue)?.items.push_back(Item {
            work,
            barrier,
            kind: ItemKind::Async { group },
        });
        Ok(())
    }

    /// `dispatch_after`: the item joins the queue at `deadline`.
    pub fn submit_after(&mut self, deadline: u64, queue: u64, work: Work) -> Result<(), String> {
        self.queue_mut(queue)?;
        self.delayed.push((deadline, queue, work));
        Ok(())
    }

    /// Moves `dispatch_after` items whose deadline has passed onto their queues and
    /// fires the timers that are due. Main-queue timers come back as effects.
    pub fn promote(&mut self, now: u64) -> Effects {
        let mut index = 0;
        while index < self.delayed.len() {
            if self.delayed[index].0 <= now {
                let (_, queue, work) = self.delayed.remove(index);
                if let Some(queue) = self.queues.get_mut(&queue) {
                    queue.items.push_back(Item {
                        work,
                        barrier: false,
                        kind: ItemKind::Async { group: None },
                    });
                }
            } else {
                index += 1;
            }
        }
        let mut effects = Effects::default();
        let due: Vec<u64> = self
            .sources
            .iter()
            .filter(|(_, source)| source.live() && source.next.is_some_and(|next| next <= now))
            .map(|(&handle, _)| handle)
            .collect();
        for handle in due {
            let source = self.sources.get_mut(&handle).unwrap();
            let mut next = source.next.unwrap();
            // Fires missed while the app was busy coalesce into one event.
            source.next = match source.interval {
                Some(interval) if interval > 0 => {
                    while next <= now {
                        next = next.saturating_add(interval);
                    }
                    Some(next)
                }
                _ => None,
            };
            source.data += 1;
            if let (Some(work), target) = (source.handler, source.target) {
                // A handler that cannot be delivered is dropped, as for a
                // released target.
                let _ = self.deliver(target, work, &mut effects);
            }
        }
        effects
    }

    /// The earliest `dispatch_after` deadline or timer fire still waiting.
    pub fn next_deadline(&self) -> Option<u64> {
        self.delayed
            .iter()
            .map(|&(deadline, ..)| deadline)
            .chain(
                self.sources
                    .values()
                    .filter(|source| source.live())
                    .filter_map(|source| source.next),
            )
            .min()
    }

    /// `dispatch_sync` from thread `tid`, whose call returns to `return_pc`. The
    /// thread's current QoS is `qos`.
    pub fn sync(
        &mut self,
        tid: usize,
        queue: u64,
        work: Work,
        barrier: bool,
        return_pc: u64,
        qos: u32,
    ) -> Result<SyncStart, String> {
        let state = self.queue_mut(queue)?;
        if state.owners.contains(&tid) && (!state.concurrent || barrier || state.barrier_running) {
            return Err(format!(
                "dispatch_sync called on queue \"{}\" already owned by the current thread (deadlock).",
                state.label
            ));
        }
        let free = state.items.is_empty() && self.admits(queue, barrier);
        if free {
            self.start_item(queue, barrier, tid);
            let run_qos = self.qos(queue).max(qos);
            self.sync_frames.entry(tid).or_default().push(SyncFrame {
                queue,
                return_pc,
                qos,
            });
            return Ok(SyncStart::Run { qos: run_qos });
        }
        self.queue_mut(queue)?.items.push_back(Item {
            work,
            barrier,
            kind: ItemKind::Sync { tid, return_pc },
        });
        Ok(SyncStart::Wait)
    }

    /// Ends the innermost sync item of `tid` and returns its frame.
    pub fn finish_sync(&mut self, tid: usize) -> Result<SyncFrame, String> {
        let frame = self
            .sync_frames
            .get_mut(&tid)
            .and_then(Vec::pop)
            .ok_or("Unexpected dispatch_sync return.")?;
        self.finish_item(frame.queue, tid)?;
        Ok(frame)
    }

    /// Grants queues to blocked sync callers whose items reached the head of a free
    /// queue. `qos_of` gives a thread's current QoS.
    pub fn grants(&mut self, qos_of: impl Fn(usize) -> u32) -> Vec<Grant> {
        let mut grants = Vec::new();
        let handles: Vec<u64> = self.queues.keys().copied().collect();
        for handle in handles {
            while self.head_ready(handle) == Some(false) {
                let queue = self.queues.get_mut(&handle).unwrap();
                let item = queue.items.pop_front().unwrap();
                let ItemKind::Sync { tid, return_pc } = item.kind else {
                    unreachable!()
                };
                self.start_item(handle, item.barrier, tid);
                let qos = qos_of(tid);
                self.sync_frames.entry(tid).or_default().push(SyncFrame {
                    queue: handle,
                    return_pc,
                    qos,
                });
                grants.push(Grant {
                    tid,
                    work: item.work,
                    qos: self.qos(handle).max(qos),
                });
            }
        }
        grants
    }

    /// Async items ready to start now.
    pub fn ready(&self) -> usize {
        self.queues
            .keys()
            .filter(|&&handle| self.head_ready(handle) == Some(true))
            .count()
    }

    /// Gives worker `tid` the next ready async item: from the highest-QoS queue,
    /// then the oldest.
    pub fn take(&mut self, tid: usize) -> Option<Job> {
        let handle = self
            .queues
            .iter()
            .filter(|&(&handle, _)| self.head_ready(handle) == Some(true))
            .max_by_key(|&(&handle, queue)| (self.qos(handle), std::cmp::Reverse(queue.order)))
            .map(|(&handle, _)| handle)?;
        let item = self.queues.get_mut(&handle)?.items.pop_front()?;
        self.start_item(handle, item.barrier, tid);
        let ItemKind::Async { group } = item.kind else {
            unreachable!()
        };
        let job = Job {
            queue: handle,
            work: item.work,
            qos: self.item_qos(handle, &item.work),
            group,
        };
        self.jobs.insert(tid, job);
        Some(job)
    }

    /// Ends the item worker `tid` ran.
    pub fn finish_job(&mut self, tid: usize) -> Result<(Job, Effects), String> {
        let job = self
            .jobs
            .remove(&tid)
            .ok_or("Unexpected dispatch work item return.")?;
        self.finish_item(job.queue, tid)?;
        let effects = match job.group {
            Some(group) => self.group_leave(group)?,
            None => Effects::default(),
        };
        Ok((job, effects))
    }

    /// `dispatch_suspend` on a queue or a source.
    pub fn suspend(&mut self, handle: u64) -> Result<(), String> {
        if let Some(queue) = self.queues.get_mut(&handle) {
            queue.suspended += 1;
        } else if let Some(source) = self.sources.get_mut(&handle) {
            source.suspended += 1;
        } else {
            return Err(format!("dispatch_suspend of unknown object {handle:#x}."));
        }
        Ok(())
    }

    /// `dispatch_resume`. Resuming an inactive object activates it, as
    /// libdispatch allows; resuming more often than suspending stops the app.
    pub fn resume(&mut self, handle: u64) -> Result<Effects, String> {
        let (inactive, suspended) = match (self.queues.get(&handle), self.sources.get(&handle)) {
            (Some(queue), _) => (queue.inactive, queue.suspended),
            (_, Some(source)) => (source.inactive, source.suspended),
            _ => return Err(format!("dispatch_resume of unknown object {handle:#x}.")),
        };
        if inactive {
            return self.activate(handle);
        }
        if suspended == 0 {
            return Err(format!(
                "BUG IN CLIENT OF LIBDISPATCH: Over-resume of dispatch object {handle:#x}."
            ));
        }
        if let Some(queue) = self.queues.get_mut(&handle) {
            queue.suspended -= 1;
            return Ok(Effects::default());
        }
        self.sources.get_mut(&handle).unwrap().suspended -= 1;
        self.flush_cancel(handle)
    }

    /// `dispatch_activate`: starts an inactive queue or source. Active objects are
    /// left alone.
    pub fn activate(&mut self, handle: u64) -> Result<Effects, String> {
        if let Some(queue) = self.queues.get_mut(&handle) {
            queue.inactive = false;
            return Ok(Effects::default());
        }
        let source = self
            .sources
            .get_mut(&handle)
            .ok_or_else(|| format!("dispatch_activate of unknown object {handle:#x}."))?;
        source.inactive = false;
        self.flush_cancel(handle)
    }

    /// Creates an inactive timer source whose handlers run on `target`.
    pub fn create_timer(&mut self, handle: u64, target: Target) {
        let target = match target {
            Target::Queue(queue) if !self.queues.contains_key(&queue) => Target::Main,
            target => target,
        };
        self.sources.insert(
            handle,
            Source {
                target,
                suspended: 0,
                inactive: true,
                cancelled: false,
                cancel_pending: false,
                next: None,
                interval: None,
                handler: None,
                cancel_handler: None,
                data: 0,
            },
        );
    }

    fn source_mut(&mut self, handle: u64) -> Result<&mut Source, String> {
        self.sources
            .get_mut(&handle)
            .ok_or_else(|| format!("Unknown dispatch source {handle:#x}."))
    }

    /// `dispatch_source_set_timer`: the first fire time (`None` for never) and the
    /// interval (`None` for a one-shot timer).
    pub fn set_timer(
        &mut self,
        handle: u64,
        start: Option<u64>,
        interval: Option<u64>,
    ) -> Result<(), String> {
        let source = self.source_mut(handle)?;
        source.next = start;
        source.interval = interval;
        Ok(())
    }

    /// Replaces the event handler and returns the old one, to release.
    pub fn set_event_handler(
        &mut self,
        handle: u64,
        work: Option<Work>,
    ) -> Result<Option<Work>, String> {
        let source = self.source_mut(handle)?;
        Ok(std::mem::replace(&mut source.handler, work))
    }

    /// Replaces the cancel handler and returns the old one, to release.
    pub fn set_cancel_handler(
        &mut self,
        handle: u64,
        work: Option<Work>,
    ) -> Result<Option<Work>, String> {
        let source = self.source_mut(handle)?;
        Ok(std::mem::replace(&mut source.cancel_handler, work))
    }

    /// `dispatch_source_cancel`: no more events; the cancel handler runs on the
    /// target once the source is active and not suspended.
    pub fn cancel_source(&mut self, handle: u64) -> Result<Effects, String> {
        let source = self.source_mut(handle)?;
        if source.cancelled {
            return Ok(Effects::default());
        }
        source.cancelled = true;
        source.cancel_pending = true;
        self.flush_cancel(handle)
    }

    /// Delivers a cancelled source's cancel handler once it may run.
    fn flush_cancel(&mut self, handle: u64) -> Result<Effects, String> {
        let mut effects = Effects::default();
        let source = self.source_mut(handle)?;
        if !source.cancel_pending || source.inactive || source.suspended > 0 {
            return Ok(effects);
        }
        source.cancel_pending = false;
        let target = source.target;
        if let Some(work) = source.cancel_handler {
            self.deliver(target, work, &mut effects)?;
        }
        Ok(effects)
    }

    /// `dispatch_source_testcancel`.
    pub fn source_cancelled(&self, handle: u64) -> bool {
        self.sources.get(&handle).is_some_and(|source| source.cancelled)
    }

    /// `dispatch_source_get_data` for a timer: the fires since the last read.
    pub fn take_source_data(&mut self, handle: u64) -> u64 {
        self.sources
            .get_mut(&handle)
            .map_or(0, |source| std::mem::take(&mut source.data))
    }

    pub fn create_group(&mut self, handle: u64) {
        self.groups.insert(handle, Group::default());
    }

    pub fn group_enter(&mut self, group: u64) {
        self.groups.entry(group).or_default().pending += 1;
    }

    pub fn group_leave(&mut self, group: u64) -> Result<Effects, String> {
        let state = self.groups.entry(group).or_default();
        if state.pending == 0 {
            return Err(format!(
                "Unbalanced call to dispatch_group_leave() on group {group:#x}."
            ));
        }
        state.pending -= 1;
        if state.pending > 0 {
            return Ok(Effects::default());
        }
        let notify = std::mem::take(&mut state.notify);
        let wake = std::mem::take(&mut state.waiters);
        let mut effects = Effects {
            main: Vec::new(),
            wake,
        };
        for (target, work) in notify {
            self.deliver(target, work, &mut effects)?;
        }
        Ok(effects)
    }

    fn deliver(&mut self, target: Target, work: Work, effects: &mut Effects) -> Result<(), String> {
        match target {
            Target::Main => effects.main.push(work),
            Target::Queue(queue) => self.submit(queue, work, false, None)?,
        }
        Ok(())
    }

    /// `dispatch_group_notify`: runs `work` on `target` once the group is empty.
    pub fn group_notify(
        &mut self,
        group: u64,
        target: Target,
        work: Work,
    ) -> Result<Effects, String> {
        let state = self.groups.entry(group).or_default();
        let mut effects = Effects::default();
        if state.pending > 0 {
            state.notify.push((target, work));
        } else {
            self.deliver(target, work, &mut effects)?;
        }
        Ok(effects)
    }

    /// `dispatch_group_wait` from `tid`: true when the group is already empty,
    /// otherwise the thread waits for [`Effects::wake`].
    pub fn group_wait(&mut self, group: u64, tid: usize) -> bool {
        let state = self.groups.entry(group).or_default();
        if state.pending == 0 {
            return true;
        }
        state.waiters.push(tid);
        false
    }

    /// Drops what refers to `tid` once its thread exited, so a thread that
    /// takes the slot starts with none of it. An item the thread was running
    /// stays running, as a queue whose worker died would.
    pub fn forget_thread(&mut self, tid: usize) {
        self.workers.remove(&tid);
        self.jobs.remove(&tid);
        self.sync_frames.remove(&tid);
        for group in self.groups.values_mut() {
            group.waiters.retain(|&waiter| waiter != tid);
        }
        for queue in self.queues.values_mut() {
            queue.owners.retain(|&owner| owner != tid);
        }
    }

    /// Stops `tid` waiting on `group`, after its wait timed out.
    pub fn group_cancel_wait(&mut self, group: u64, tid: usize) {
        if let Some(state) = self.groups.get_mut(&group) {
            state.waiters.retain(|&waiter| waiter != tid);
        }
    }

    /// `dispatch_group_wait` with `DISPATCH_TIME_NOW`: whether the group is empty.
    pub fn group_wait_now(&self, group: u64) -> bool {
        self.groups
            .get(&group)
            .is_none_or(|state| state.pending == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_specifics_follow_the_current_queue_and_its_targets() {
        let mut dispatcher = Dispatcher::default();
        let main = 0x10;
        dispatcher.create_queue(0x20, "outer", false, QOS_UNSPECIFIED);
        dispatcher.create_queue(0x30, "inner", false, QOS_UNSPECIFIED);
        dispatcher.set_target(0x30, Some(0x20)).unwrap();
        dispatcher.set_specific(0x20, 7, 0x700);
        dispatcher.set_specific(main, 8, 0x800);
        assert_eq!(dispatcher.queue_specific(0x20, 7), 0x700);
        assert_eq!(dispatcher.queue_specific(0x30, 7), 0);
        // The main thread outside any item is on the main queue.
        assert_eq!(dispatcher.get_specific(0, main, 8), 0x800);
        assert_eq!(dispatcher.get_specific(0, main, 7), 0);
        let work = Work::borrowed(0x1000, 0);
        assert_eq!(
            dispatcher.sync(0, 0x30, work, false, 0x2000, QOS_DEFAULT).unwrap(),
            SyncStart::Run { qos: QOS_DEFAULT }
        );
        assert_eq!(dispatcher.get_specific(0, main, 7), 0x700);
        assert_eq!(dispatcher.get_specific(0, main, 8), 0);
        dispatcher.finish_sync(0).unwrap();
        assert_eq!(dispatcher.get_specific(0, main, 8), 0x800);
        dispatcher.set_specific(0x20, 7, 0);
        assert_eq!(dispatcher.queue_specific(0x20, 7), 0);
    }

    #[test]
    fn dispatch_times_cover_uptime_wall_clock_and_forever() {
        let now = 5_000_000_000;
        assert_eq!(time(0, 50_000_000, now), now + 50_000_000);
        assert_eq!(time(now, -1_000, now), now - 1_000);
        assert_eq!(time(TIME_FOREVER, 1, now), TIME_FOREVER);
        assert_eq!(time(0, i64::MAX, now), TIME_FOREVER);
        assert_eq!(deadline(time(0, 7, now), now), Some(now + 7));
        assert_eq!(deadline(0, now), Some(now));
        assert_eq!(deadline(TIME_FOREVER, now), None);
        // Wall-clock times are negated nanoseconds since 1970 and convert back to
        // guest uptime through the guest wall clock.
        let wall = walltime(None, 50_000_000, now);
        assert!(wall >> 63 != 0);
        assert_eq!(deadline(wall, now), Some(now + 50_000_000));
        assert_eq!(deadline(time(wall, 1_000, now), now), Some(now + 50_001_000));
        assert_eq!(deadline(time(WALLTIME_NOW, 0, now), now), Some(now));
        let epoch = WALL_CLOCK_EPOCH_SECONDS as i64;
        assert_eq!(deadline(walltime(Some((epoch + 2, 5)), 0, now), now), Some(2_000_000_005));
    }

    #[test]
    fn timed_out_group_waiters_are_not_woken_later() {
        let mut dispatcher = Dispatcher::default();
        dispatcher.create_group(0x300);
        dispatcher.group_enter(0x300);
        assert!(!dispatcher.group_wait(0x300, 4));
        assert!(!dispatcher.group_wait(0x300, 5));
        dispatcher.group_cancel_wait(0x300, 4);
        let effects = dispatcher.group_leave(0x300).unwrap();
        assert_eq!(effects.wake, [5]);
    }

    const SERIAL: u64 = 0x100;
    const CONCURRENT: u64 = 0x200;

    fn work(pc: u64) -> Work {
        Work::borrowed(pc, 0)
    }

    fn dispatcher() -> Dispatcher {
        let mut dispatcher = Dispatcher::default();
        dispatcher.create_queue(SERIAL, "serial", false, QOS_UNSPECIFIED);
        dispatcher.create_queue(CONCURRENT, "concurrent", true, QOS_USER_INITIATED);
        dispatcher
    }

    #[test]
    fn serial_queues_run_one_item_at_a_time_in_order() {
        let mut dispatcher = dispatcher();
        for pc in 1..=3 {
            dispatcher.submit(SERIAL, work(pc), false, None).unwrap();
        }
        let first = dispatcher.take(10).unwrap();
        assert_eq!((first.work.pc, first.qos), (1, QOS_DEFAULT));
        assert_eq!(dispatcher.take(11), None, "the queue is busy");
        dispatcher.finish_job(10).unwrap();
        assert_eq!(dispatcher.take(11).unwrap().work.pc, 2);
        dispatcher.finish_job(11).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 3);
    }

    #[test]
    fn concurrent_queues_overlap_until_a_barrier() {
        let mut dispatcher = dispatcher();
        dispatcher.submit(CONCURRENT, work(1), false, None).unwrap();
        dispatcher.submit(CONCURRENT, work(2), false, None).unwrap();
        dispatcher.submit(CONCURRENT, work(3), true, None).unwrap();
        dispatcher.submit(CONCURRENT, work(4), false, None).unwrap();
        assert_eq!(dispatcher.ready(), 1);
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 1);
        assert_eq!(dispatcher.take(11).unwrap().work.pc, 2);
        // The barrier waits for both readers.
        assert_eq!(dispatcher.take(12), None);
        dispatcher.finish_job(11).unwrap();
        assert_eq!(dispatcher.take(12), None);
        dispatcher.finish_job(10).unwrap();
        let barrier = dispatcher.take(12).unwrap();
        assert_eq!((barrier.work.pc, barrier.qos), (3, QOS_USER_INITIATED));
        // Nothing runs beside the barrier.
        assert_eq!(dispatcher.take(13), None);
        dispatcher.finish_job(12).unwrap();
        assert_eq!(dispatcher.take(13).unwrap().work.pc, 4);
    }

    #[test]
    fn higher_qos_queues_go_first() {
        let mut dispatcher = dispatcher();
        let utility = dispatcher.global(QOS_UTILITY, || 0x300);
        assert_eq!(dispatcher.global(QOS_UTILITY, || unreachable!()), utility);
        dispatcher.submit(utility, work(1), false, None).unwrap();
        dispatcher.submit(CONCURRENT, work(2), false, None).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 2);
        let job = dispatcher.take(11).unwrap();
        assert_eq!((job.work.pc, job.qos), (1, QOS_UTILITY));
        assert_eq!(global_qos(-2), QOS_UTILITY);
        assert_eq!(global_qos(0x19), QOS_USER_INITIATED);
    }

    #[test]
    fn sync_runs_on_the_caller_once_queued_work_finishes() {
        let mut dispatcher = dispatcher();
        dispatcher.submit(SERIAL, work(1), false, None).unwrap();
        // Main (tid 0) waits behind the queued item.
        assert_eq!(
            dispatcher
                .sync(0, SERIAL, work(9), false, 0x4444, QOS_USER_INTERACTIVE)
                .unwrap(),
            SyncStart::Wait
        );
        assert!(dispatcher.grants(|_| QOS_USER_INTERACTIVE).is_empty());
        dispatcher.take(10).unwrap();
        dispatcher.finish_job(10).unwrap();
        let grants = dispatcher.grants(|_| QOS_USER_INTERACTIVE);
        assert_eq!(
            grants,
            [Grant {
                tid: 0,
                work: work(9),
                qos: QOS_USER_INTERACTIVE
            }]
        );
        // The queue is held until the sync item returns.
        dispatcher.submit(SERIAL, work(2), false, None).unwrap();
        assert_eq!(dispatcher.take(10), None);
        let frame = dispatcher.finish_sync(0).unwrap();
        assert_eq!((frame.queue, frame.return_pc), (SERIAL, 0x4444));
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 2);
    }

    #[test]
    fn sync_onto_a_free_queue_runs_at_once_and_nested_sync_deadlocks() {
        let mut dispatcher = dispatcher();
        let start = dispatcher
            .sync(3, SERIAL, work(1), false, 0x10, QOS_UTILITY)
            .unwrap();
        assert_eq!(start, SyncStart::Run { qos: QOS_DEFAULT });
        // A different queue is fine from inside the sync item.
        assert!(matches!(
            dispatcher.sync(3, CONCURRENT, work(2), false, 0x20, QOS_DEFAULT),
            Ok(SyncStart::Run { .. })
        ));
        dispatcher.finish_sync(3).unwrap();
        let error = dispatcher
            .sync(3, SERIAL, work(3), false, 0x30, QOS_DEFAULT)
            .unwrap_err();
        assert!(error.contains("deadlock"), "{error}");
        dispatcher.finish_sync(3).unwrap();
        assert!(dispatcher.finish_sync(3).is_err());
    }

    #[test]
    fn concurrent_sync_readers_share_but_barrier_sync_waits() {
        let mut dispatcher = dispatcher();
        dispatcher.submit(CONCURRENT, work(1), false, None).unwrap();
        dispatcher.take(10).unwrap();
        // A plain sync runs beside a running reader; a barrier sync waits for it.
        assert!(matches!(
            dispatcher.sync(0, CONCURRENT, work(2), false, 0x10, QOS_DEFAULT),
            Ok(SyncStart::Run { .. })
        ));
        dispatcher.finish_sync(0).unwrap();
        assert_eq!(
            dispatcher
                .sync(0, CONCURRENT, work(3), true, 0x20, QOS_DEFAULT)
                .unwrap(),
            SyncStart::Wait
        );
        dispatcher.finish_job(10).unwrap();
        assert_eq!(dispatcher.grants(|_| QOS_DEFAULT).len(), 1);
    }

    #[test]
    fn groups_notify_and_wake_waiters_when_empty() {
        let mut dispatcher = dispatcher();
        dispatcher.create_group(0x900);
        dispatcher
            .submit(CONCURRENT, work(1), false, Some(0x900))
            .unwrap();
        dispatcher.group_enter(0x900);
        let notify = Work::copied_block(0x5000, 0x6000);
        assert_eq!(
            dispatcher
                .group_notify(0x900, Target::Main, notify)
                .unwrap(),
            Effects::default()
        );
        dispatcher
            .group_notify(0x900, Target::Queue(SERIAL), work(7))
            .unwrap();
        assert!(!dispatcher.group_wait(0x900, 4));
        dispatcher.take(10).unwrap();
        assert_eq!(dispatcher.finish_job(10).unwrap().1, Effects::default());
        let effects = dispatcher.group_leave(0x900).unwrap();
        assert_eq!(
            effects,
            Effects {
                main: vec![notify],
                wake: vec![4]
            }
        );
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 7);
        assert!(dispatcher.group_wait(0x900, 4));
        assert!(dispatcher.group_leave(0x900).is_err());
        // Notifying an empty group delivers at once.
        let effects = dispatcher
            .group_notify(0x900, Target::Main, notify)
            .unwrap();
        assert_eq!(effects.main, [notify]);
    }

    #[test]
    fn delayed_items_join_their_queue_at_the_deadline() {
        let mut dispatcher = dispatcher();
        dispatcher.submit_after(500, SERIAL, work(1)).unwrap();
        assert_eq!(dispatcher.next_deadline(), Some(500));
        dispatcher.promote(499);
        assert_eq!(dispatcher.ready(), 0);
        dispatcher.promote(500);
        assert_eq!(dispatcher.next_deadline(), None);
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 1);
        assert!(dispatcher.submit_after(1, 0x999, work(2)).is_err());
    }

    #[test]
    fn inactive_and_suspended_queues_hold_their_items() {
        let mut dispatcher = dispatcher();
        dispatcher.set_inactive(SERIAL).unwrap();
        dispatcher.submit(SERIAL, work(1), false, None).unwrap();
        assert_eq!(dispatcher.take(10), None, "an inactive queue runs nothing");
        // Resuming an inactive queue activates it.
        dispatcher.resume(SERIAL).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 1);
        dispatcher.finish_job(10).unwrap();
        dispatcher.suspend(SERIAL).unwrap();
        dispatcher.suspend(SERIAL).unwrap();
        dispatcher.submit(SERIAL, work(2), false, None).unwrap();
        dispatcher.resume(SERIAL).unwrap();
        assert_eq!(dispatcher.take(10), None, "still suspended once");
        assert_eq!(
            dispatcher.sync(3, SERIAL, work(9), false, 0x10, QOS_DEFAULT).unwrap(),
            SyncStart::Wait
        );
        dispatcher.resume(SERIAL).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 2);
        let error = dispatcher.resume(SERIAL).unwrap_err();
        assert!(error.contains("Over-resume"), "{error}");
    }

    #[test]
    fn target_queues_serialize_and_lend_their_qos() {
        let mut dispatcher = dispatcher();
        let utility = dispatcher.global(QOS_UTILITY, || 0x300);
        dispatcher.create_queue(0x400, "child", true, QOS_UNSPECIFIED);
        dispatcher.create_queue(0x500, "other", false, QOS_UNSPECIFIED);
        dispatcher.set_target(0x400, Some(SERIAL)).unwrap();
        dispatcher.set_target(0x500, Some(SERIAL)).unwrap();
        dispatcher.set_target(SERIAL, Some(utility)).unwrap();
        assert!(dispatcher.set_target(SERIAL, Some(0x400)).is_err(), "no cycles");
        dispatcher.submit(0x400, work(1), false, None).unwrap();
        dispatcher.submit(0x400, work(2), false, None).unwrap();
        dispatcher.submit(0x500, work(3), false, None).unwrap();
        // A concurrent queue that targets a serial one runs one item at a time,
        // at the QoS it inherits.
        let first = dispatcher.take(10).unwrap();
        assert_eq!(first.qos, QOS_UTILITY);
        assert_eq!(dispatcher.take(11), None);
        dispatcher.finish_job(10).unwrap();
        dispatcher.take(11).unwrap();
        dispatcher.finish_job(11).unwrap();
        // Suspending the target holds every queue that targets it.
        dispatcher.suspend(SERIAL).unwrap();
        assert_eq!(dispatcher.take(12), None);
        dispatcher.resume(SERIAL).unwrap();
        assert!(dispatcher.take(12).is_some());
    }

    #[test]
    fn item_qos_applies_without_a_queue_qos_or_when_enforced() {
        let mut dispatcher = dispatcher();
        let raised = Work {
            qos: Some(QosOverride {
                qos: QOS_USER_INTERACTIVE,
                enforce: false,
            }),
            ..work(1)
        };
        dispatcher.submit(SERIAL, raised, false, None).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().qos, QOS_USER_INTERACTIVE);
        let lowered = Work {
            qos: Some(QosOverride {
                qos: QOS_BACKGROUND,
                enforce: false,
            }),
            ..work(2)
        };
        dispatcher.submit(CONCURRENT, lowered, false, None).unwrap();
        assert_eq!(dispatcher.take(11).unwrap().qos, QOS_USER_INITIATED);
        let enforced = Work {
            qos: Some(QosOverride {
                qos: QOS_USER_INTERACTIVE,
                enforce: true,
            }),
            ..work(3)
        };
        dispatcher.submit(CONCURRENT, enforced, false, None).unwrap();
        assert_eq!(dispatcher.take(12).unwrap().qos, QOS_USER_INTERACTIVE);
    }

    #[test]
    fn timer_sources_fire_repeatedly_until_cancelled() {
        let mut dispatcher = dispatcher();
        dispatcher.create_timer(0x600, Target::Queue(SERIAL));
        dispatcher.create_timer(0x700, Target::Main);
        dispatcher.set_event_handler(0x600, Some(work(5))).unwrap();
        dispatcher.set_cancel_handler(0x600, Some(work(6))).unwrap();
        dispatcher.set_timer(0x600, Some(100), Some(50)).unwrap();
        dispatcher.set_event_handler(0x700, Some(work(7))).unwrap();
        dispatcher.set_timer(0x700, Some(120), None).unwrap();
        // Sources start inactive.
        assert_eq!(dispatcher.next_deadline(), None);
        assert_eq!(dispatcher.promote(200), Effects::default());
        dispatcher.resume(0x600).unwrap();
        dispatcher.activate(0x700).unwrap();
        assert_eq!(dispatcher.next_deadline(), Some(100));
        dispatcher.promote(100);
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 5);
        dispatcher.finish_job(10).unwrap();
        // The main-queue one-shot timer comes back as an effect, once.
        let effects = dispatcher.promote(150);
        assert_eq!(effects.main, [work(7)]);
        assert!(dispatcher.promote(1_000).main.is_empty());
        // Fires at 100 and 150, then the coalesced late fire at 1000.
        assert_eq!(dispatcher.take_source_data(0x600), 3);
        for _ in 0..2 {
            assert_eq!(dispatcher.take(10).unwrap().work.pc, 5);
            dispatcher.finish_job(10).unwrap();
        }
        // Missed fires coalesce; the next fire stays on the interval grid.
        assert_eq!(dispatcher.next_deadline(), Some(1_050));
        dispatcher.suspend(0x600).unwrap();
        dispatcher.cancel_source(0x600).unwrap();
        assert!(dispatcher.source_cancelled(0x600));
        assert_eq!(dispatcher.ready(), 0, "the cancel handler waits for resume");
        dispatcher.resume(0x600).unwrap();
        assert_eq!(dispatcher.take(10).unwrap().work.pc, 6);
        assert_eq!(dispatcher.next_deadline(), None);
    }
}
