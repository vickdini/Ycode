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
/// its context in x20 and an indirect result in x8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    pub pc: u64,
    pub x0: u64,
    pub x8: Option<u64>,
    pub x20: Option<u64>,
    /// A copied block to release after it runs, or 0.
    pub block: u64,
}

impl Work {
    /// A block the dispatcher holds a reference to.
    pub fn copied_block(block: u64, invoke: u64) -> Self {
        Self {
            pc: invoke,
            x0: block,
            x8: None,
            x20: None,
            block,
        }
    }

    /// A block or function the caller keeps alive while it waits.
    pub fn borrowed(pc: u64, x0: u64) -> Self {
        Self {
            pc,
            x0,
            x8: None,
            x20: None,
            block: 0,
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
}

impl Queue {
    /// Whether the item at the head may start now.
    fn head_ready(&self) -> bool {
        let Some(head) = self.items.front() else {
            return false;
        };
        if !self.concurrent || head.barrier {
            self.running == 0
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

#[derive(Debug, Default)]
pub struct Dispatcher {
    queues: BTreeMap<u64, Queue>,
    /// QoS class → global queue handle.
    globals: BTreeMap<u32, u64>,
    groups: BTreeMap<u64, Group>,
    /// `dispatch_after` items waiting for their deadline: (deadline, queue, work).
    delayed: Vec<(u64, u64, Work)>,
    next_order: u64,
    /// Worker thread → the item it runs.
    jobs: BTreeMap<usize, Job>,
    /// Thread → the queues it holds for sync items, innermost last.
    sync_frames: BTreeMap<usize, Vec<SyncFrame>>,
    /// Worker thread ids.
    pub workers: BTreeSet<usize>,
}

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
            },
        );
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

    fn queue_mut(&mut self, handle: u64) -> Result<&mut Queue, String> {
        self.queues
            .get_mut(&handle)
            .ok_or_else(|| format!("Unknown dispatch queue {handle:#x}."))
    }

    /// The QoS work on `queue` runs at: the queue's class, or the default class for
    /// a queue created without one.
    fn qos(queue: &Queue) -> u32 {
        if queue.qos == QOS_UNSPECIFIED {
            QOS_DEFAULT
        } else {
            queue.qos
        }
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

    /// Moves `dispatch_after` items whose deadline has passed onto their queues.
    pub fn promote(&mut self, now: u64) {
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
    }

    /// The earliest `dispatch_after` deadline still waiting.
    pub fn next_deadline(&self) -> Option<u64> {
        self.delayed.iter().map(|&(deadline, ..)| deadline).min()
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
        let free = state.items.is_empty()
            && if !state.concurrent || barrier {
                state.running == 0
            } else {
                !state.barrier_running
            };
        if free {
            state.start(barrier, tid);
            let run_qos = Self::qos(state).max(qos);
            self.sync_frames.entry(tid).or_default().push(SyncFrame {
                queue,
                return_pc,
                qos,
            });
            return Ok(SyncStart::Run { qos: run_qos });
        }
        state.items.push_back(Item {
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
        self.queue_mut(frame.queue)?.finish(tid);
        Ok(frame)
    }

    /// Grants queues to blocked sync callers whose items reached the head of a free
    /// queue. `qos_of` gives a thread's current QoS.
    pub fn grants(&mut self, qos_of: impl Fn(usize) -> u32) -> Vec<Grant> {
        let mut grants = Vec::new();
        for (&handle, queue) in &mut self.queues {
            while queue.head_ready()
                && let Some(Item {
                    kind: ItemKind::Sync { tid, return_pc },
                    ..
                }) = queue.items.front()
            {
                let (tid, return_pc) = (*tid, *return_pc);
                let item = queue.items.pop_front().unwrap();
                queue.start(item.barrier, tid);
                let qos = qos_of(tid);
                self.sync_frames.entry(tid).or_default().push(SyncFrame {
                    queue: handle,
                    return_pc,
                    qos,
                });
                grants.push(Grant {
                    tid,
                    work: item.work,
                    qos: Self::qos(queue).max(qos),
                });
            }
        }
        grants
    }

    /// Async items ready to start now.
    pub fn ready(&self) -> usize {
        self.queues
            .values()
            .filter(|queue| {
                queue.head_ready()
                    && matches!(
                        queue.items.front(),
                        Some(Item {
                            kind: ItemKind::Async { .. },
                            ..
                        })
                    )
            })
            .count()
    }

    /// Gives worker `tid` the next ready async item: from the highest-QoS queue,
    /// then the oldest.
    pub fn take(&mut self, tid: usize) -> Option<Job> {
        let handle = self
            .queues
            .iter()
            .filter(|(_, queue)| {
                queue.head_ready()
                    && matches!(
                        queue.items.front(),
                        Some(Item {
                            kind: ItemKind::Async { .. },
                            ..
                        })
                    )
            })
            .max_by_key(|(_, queue)| (Self::qos(queue), std::cmp::Reverse(queue.order)))
            .map(|(&handle, _)| handle)?;
        let queue = self.queues.get_mut(&handle)?;
        let item = queue.items.pop_front()?;
        queue.start(item.barrier, tid);
        let ItemKind::Async { group } = item.kind else {
            unreachable!()
        };
        let job = Job {
            queue: handle,
            work: item.work,
            qos: Self::qos(queue),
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
        self.queue_mut(job.queue)?.finish(tid);
        let effects = match job.group {
            Some(group) => self.group_leave(group)?,
            None => Effects::default(),
        };
        Ok((job, effects))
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
}
