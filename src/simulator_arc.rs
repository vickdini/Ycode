//! The Objective-C runtime's memory management state for guest objects:
//! autorelease pools, the return-value hand-off ARC uses between
//! `objc_autoreleaseReturnValue` and `objc_retainAutoreleasedReturnValue`,
//! weak references, and objects being deallocated.
//!
//! Reference counts themselves stay with the simulator's object table; this
//! keeps what decides when a count changes and what happens when an object
//! goes.
//!
//! Real deallocation (`-dealloc`, `.cxx_destruct`, cleared weak references)
//! is on by default; `YCODE_DEALLOC=0` returns to the earlier model, where
//! guest objects are forgotten at a zero count and autorelease pools do
//! nothing.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
struct ThreadPools {
    /// Autoreleased objects, oldest first; an object appears once per
    /// autorelease.
    objects: Vec<u64>,
    /// Where each pushed pool starts in `objects`.
    marks: Vec<usize>,
    /// An object returned with `objc_autoreleaseReturnValue` that the caller
    /// hasn't claimed yet.
    handoff: Option<u64>,
}

#[derive(Debug)]
pub struct Arc {
    pub enabled: bool,
    threads: BTreeMap<usize, ThreadPools>,
    /// Object → the weak slots that point at it.
    weak_slots: BTreeMap<u64, BTreeSet<u64>>,
    /// Weak slot → the object it points at.
    weak_targets: BTreeMap<u64, u64>,
    /// Objects whose `-dealloc` has started. Retains and releases of them do
    /// nothing, as in the runtime, and weak loads see nil.
    deallocating: BTreeSet<u64>,
}

impl Default for Arc {
    fn default() -> Self {
        Self::new(std::env::var_os("YCODE_DEALLOC").is_none_or(|value| value != "0"))
    }
}

impl Arc {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            threads: BTreeMap::new(),
            weak_slots: BTreeMap::new(),
            weak_targets: BTreeMap::new(),
            deallocating: BTreeSet::new(),
        }
    }

    fn pools(&mut self, tid: usize) -> &mut ThreadPools {
        self.threads.entry(tid).or_default()
    }

    /// `objc_autorelease`: the object is released when the innermost pool
    /// pops or the thread's implicit pool drains.
    pub fn autorelease(&mut self, tid: usize, object: u64) {
        if self.enabled && object != 0 {
            self.pools(tid).objects.push(object);
        }
    }

    /// `objc_autoreleaseReturnValue`: hand the object to the caller if it
    /// claims it next, else autorelease it.
    pub fn autorelease_return_value(&mut self, tid: usize, object: u64) {
        if !self.enabled || object == 0 {
            return;
        }
        let pools = self.pools(tid);
        if let Some(previous) = pools.handoff.replace(object) {
            pools.objects.push(previous);
        }
    }

    /// `objc_retainAutoreleasedReturnValue` and
    /// `objc_unsafeClaimAutoreleasedReturnValue`: whether the object was handed
    /// off, so the caller already owns the callee's reference.
    pub fn claim(&mut self, tid: usize, object: u64) -> bool {
        if !self.enabled {
            return false;
        }
        let pools = self.pools(tid);
        if pools.handoff == Some(object) && object != 0 {
            pools.handoff = None;
            return true;
        }
        if let Some(previous) = pools.handoff.take() {
            pools.objects.push(previous);
        }
        false
    }

    /// Anything else the thread does means the caller didn't claim the
    /// returned object: it goes into the pool.
    pub fn settle(&mut self, tid: usize) {
        if let Some(pools) = self.threads.get_mut(&tid)
            && let Some(object) = pools.handoff.take()
        {
            pools.objects.push(object);
        }
    }

    /// `objc_autoreleasePoolPush`: a token for the matching pop.
    pub fn push(&mut self, tid: usize) -> u64 {
        self.settle(tid);
        let pools = self.pools(tid);
        pools.marks.push(pools.objects.len());
        pools.marks.len() as u64
    }

    /// `objc_autoreleasePoolPop`: the objects to release, newest first. Popping
    /// a pool also pops the pools pushed after it.
    pub fn pop(&mut self, tid: usize, token: u64) -> Vec<u64> {
        if !self.enabled {
            return Vec::new();
        }
        self.settle(tid);
        let pools = self.pools(tid);
        let depth = usize::try_from(token).unwrap_or(0).max(1);
        if depth > pools.marks.len() {
            return Vec::new();
        }
        let start = pools.marks[depth - 1];
        pools.marks.truncate(depth - 1);
        let mut released = pools.objects.split_off(start.min(pools.objects.len()));
        released.reverse();
        released
    }

    /// The objects autoreleased outside any pushed pool, newest first: the
    /// run loop drains them after each pass, and GCD after each work item.
    pub fn drain(&mut self, tid: usize) -> Vec<u64> {
        if !self.enabled {
            return Vec::new();
        }
        self.settle(tid);
        let pools = self.pools(tid);
        let start = pools.marks.first().copied().unwrap_or(pools.objects.len());
        let mut released: Vec<u64> = pools.objects.drain(..start).collect();
        for mark in &mut pools.marks {
            *mark -= start;
        }
        released.reverse();
        released
    }

    /// Whether the thread has autoreleased objects outside its pushed pools.
    pub fn has_drainable(&self, tid: usize) -> bool {
        self.threads.get(&tid).is_some_and(|pools| {
            pools.handoff.is_some() || pools.marks.first().copied().unwrap_or(pools.objects.len()) > 0
        })
    }

    /// `objc_initWeak` and `objc_storeWeak`: `slot` now refers to `object`.
    /// Returns what the slot holds: nil for an object being deallocated.
    pub fn store_weak(&mut self, slot: u64, object: u64) -> u64 {
        if let Some(old) = self.weak_targets.remove(&slot)
            && let Some(slots) = self.weak_slots.get_mut(&old)
        {
            slots.remove(&slot);
            if slots.is_empty() {
                self.weak_slots.remove(&old);
            }
        }
        if object == 0 || (self.enabled && self.deallocating.contains(&object)) {
            return 0;
        }
        self.weak_targets.insert(slot, object);
        self.weak_slots.entry(object).or_default().insert(slot);
        object
    }

    /// The value a weak load returns for what `slot` holds.
    pub fn load_weak(&self, value: u64) -> u64 {
        if self.enabled && self.deallocating.contains(&value) { 0 } else { value }
    }

    pub fn is_deallocating(&self, object: u64) -> bool {
        self.enabled && self.deallocating.contains(&object)
    }

    /// Marks `object` as deallocating.
    pub fn begin_dealloc(&mut self, object: u64) {
        self.deallocating.insert(object);
    }

    /// The weak slots to clear now that `object` is going.
    pub fn take_weak_slots(&mut self, object: u64) -> Vec<u64> {
        let slots: Vec<u64> = self.weak_slots.remove(&object).unwrap_or_default().into_iter().collect();
        for slot in &slots {
            self.weak_targets.remove(slot);
        }
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_skips_the_pool_when_claimed() {
        let mut arc = Arc::new(true);
        arc.autorelease_return_value(1, 0x10);
        assert!(arc.claim(1, 0x10));
        assert!(arc.drain(1).is_empty());
        // Unclaimed, it waits in the thread's implicit pool.
        arc.autorelease_return_value(1, 0x20);
        assert!(!arc.claim(1, 0x30));
        arc.autorelease_return_value(1, 0x40);
        arc.settle(1);
        assert_eq!(arc.drain(1), [0x40, 0x20]);
    }

    #[test]
    fn pools_nest_and_pop_with_their_inner_pools() {
        let mut arc = Arc::new(true);
        arc.autorelease(0, 1);
        let outer = arc.push(0);
        arc.autorelease(0, 2);
        let inner = arc.push(0);
        arc.autorelease(0, 3);
        assert_eq!(inner, 2);
        assert_eq!(arc.pop(0, outer), [3, 2]);
        // The inner pool went with the outer one.
        assert!(arc.pop(0, inner).is_empty());
        assert_eq!(arc.drain(0), [1]);
        // Draining leaves pushed pools alone.
        let token = arc.push(0);
        arc.autorelease(0, 4);
        assert!(arc.drain(0).is_empty());
        assert_eq!(arc.pop(0, token), [4]);
    }

    #[test]
    fn weak_references_follow_stores_and_clear_at_dealloc() {
        let mut arc = Arc::new(true);
        assert_eq!(arc.store_weak(0x100, 0x1), 0x1);
        assert_eq!(arc.store_weak(0x108, 0x1), 0x1);
        assert_eq!(arc.store_weak(0x108, 0x2), 0x2);
        arc.begin_dealloc(0x1);
        assert_eq!(arc.load_weak(0x1), 0);
        assert_eq!(arc.store_weak(0x110, 0x1), 0);
        assert_eq!(arc.take_weak_slots(0x1), [0x100]);
        assert_eq!(arc.take_weak_slots(0x2), [0x108]);
    }

    #[test]
    fn disabled_keeps_the_old_model() {
        let mut arc = Arc::new(false);
        arc.autorelease(0, 1);
        arc.autorelease_return_value(0, 2);
        assert!(!arc.claim(0, 2));
        assert!(arc.drain(0).is_empty());
        arc.begin_dealloc(3);
        assert_eq!(arc.load_weak(3), 3);
    }
}
