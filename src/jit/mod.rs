//! Translates hot guest ARM64 basic blocks to host code with Cranelift.
//!
//! The translator replaces the fast loop in `simulator_fastpath.rs` unless
//! `YCODE_JIT=0`. It runs the same instructions with the same results: a
//! block holds only instructions the fast loop covers, and it leaves an
//! instruction to the interpreter, before changing any state, wherever the
//! fast loop would. The dispatcher below is the fast loop with one addition:
//! at a block head it runs the translated block when the remaining step
//! budget covers the whole block. Threads therefore switch, and cancellation
//! checks run, at the same guest instruction counts as without translation.
//!
//! Blocks never cross a 4 KiB page, never contain a sentinel return address
//! or a host hook address, and end at the first branch. The dispatcher checks
//! the block's first address exactly as the fast loop does, which covers the
//! import filter for the whole page. Image text never changes. A block from
//! an executable mapping, such as code the Dart VM compiles, keeps a copy of
//! its instruction words and runs only while guest memory still holds them,
//! so rewritten or unmapped code falls back to the interpreter.
//!
//! Guest memory accesses look up a small host-pointer table of 4 KiB pages
//! inline. On a miss the block leaves the instruction to the dispatcher,
//! which runs it as the fast loop does and caches the page if it can. See
//! [`MemCache`] for when entries stay valid. Blocks continue directly into
//! the next translated block through tail calls while the step budget allows.

mod code_buffer;
#[cfg(test)]
mod tests;
mod translate;

use super::fastpath::{self, Cpu, LazyFlags, Memory};
use super::{HOST_RETURN, MappedData, PageBloom, SENTINEL_PC_MIN, guest_offset};
use crate::simulator_arm64::{Opcode, OpcodeCache};
use crate::simulator_threads::Flags;
use code_buffer::CodeBuffer;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::time::{Duration, Instant};

/// Enters a translated block, given its address, from Rust. Blocks take the
/// guest state and the memory context and return how many guest instructions
/// ran, including in the blocks they continued into.
type Trampoline = unsafe extern "C" fn(usize, *mut Cpu, *mut Ctx) -> u64;

const TLB_BITS: u32 = 14;
const TLB_ENTRIES: usize = 1 << TLB_BITS;
const CACHE_BITS: u32 = 17;
const COUNTER_BITS: u32 = 18;
const MIB: usize = 1024 * 1024;
const CODE_BUFFER_BYTES: usize = 64 * MIB;
/// An invalid tag; guest page numbers stay below 2^52.
const NO_PAGE: u64 = u64::MAX;

/// One host-pointer table entry: guest page number and the value to add to a
/// guest address in that page to get its host address.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct TlbEntry {
    pub tag: u64,
    pub addend: u64,
}

/// A data segment's place in guest and host memory.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Segment {
    address: u64,
    len: usize,
    host: usize,
    writable: bool,
}

/// A guest stack or the heap, whose host buffer a host-pointer table entry
/// points into. Data segments and image text are tracked as a whole instead.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RegionKind {
    Stack(usize),
    Heap,
}

#[derive(Clone, Copy)]
struct Region {
    kind: RegionKind,
    base: u64,
    host: usize,
    /// For a stack, its length; for the heap, the end of the highest cached
    /// page relative to `base`.
    len: usize,
}

/// Host-pointer tables for guest pages. The dispatcher fills an entry after
/// it runs a load or store, from the same lookups the fast loop uses, only
/// for pages that lie entirely in one region and hold no pointer import (nor
/// do the 7 bytes before, since an import check covers the 7 bytes below an
/// access), and
/// never for the stack guard page. The fast loop would therefore answer any
/// access in a cached page from the same bytes.
///
/// Guest memory only changes shape between dispatcher runs, in imports such
/// as `malloc`, `mmap`, or `mprotect`. Each run first checks that the cached
/// pages are still where they were: no data segment was created, removed, or
/// resized (`segment_layout`), no image text was added, every stack an entry
/// points into kept its buffer, and the heap kept its buffer and did not
/// shrink below a cached page. Otherwise it clears the tables.
pub(super) struct MemCache {
    read: Box<[TlbEntry]>,
    write: Box<[TlbEntry]>,
    /// Pages that could not be cached, so the dispatcher does not look them
    /// up again until the tables clear.
    refused_read: Box<[u64]>,
    refused_write: Box<[u64]>,
    regions: Vec<Region>,
    layout: u64,
    text_len: usize,
    thread_count: usize,
    misses: u64,
    flushes: u64,
    /// Slow paths on pages that cannot be cached: import or guard pages, and
    /// pages not inside one region.
    uncacheable: [u64; 2],
    /// Why the tables cleared: segment layout, text, threads, a stack, the heap.
    reasons: [u64; 5],
    /// The data segments when the tables were last checked.
    segments: Vec<Segment>,
    partial_flushes: u64,
    /// Ranges whose protection changed in place.
    protection_changes: u64,
    /// The heap's guest address range when the tables were last checked.
    heap: (u64, u64),
}

impl MemCache {
    /// The addresses of the read and write tables, which never move, for
    /// translated blocks.
    pub(super) fn tables(&self) -> [u64; 2] {
        [self.read.as_ptr() as u64, self.write.as_ptr() as u64]
    }

    fn new() -> Self {
        let empty = TlbEntry {
            tag: NO_PAGE,
            addend: 0,
        };
        Self {
            read: vec![empty; TLB_ENTRIES].into_boxed_slice(),
            write: vec![empty; TLB_ENTRIES].into_boxed_slice(),
            refused_read: vec![NO_PAGE; TLB_ENTRIES].into_boxed_slice(),
            refused_write: vec![NO_PAGE; TLB_ENTRIES].into_boxed_slice(),
            regions: Vec::new(),
            layout: u64::MAX,
            text_len: usize::MAX,
            thread_count: usize::MAX,
            misses: 0,
            flushes: 0,
            uncacheable: [0; 2],
            reasons: [0; 5],
            segments: Vec::new(),
            partial_flushes: 0,
            protection_changes: 0,
            heap: (0, 0),
        }
    }

    fn clear(&mut self) {
        for entry in self.read.iter_mut().chain(self.write.iter_mut()) {
            entry.tag = NO_PAGE;
        }
        self.refused_read.fill(NO_PAGE);
        self.refused_write.fill(NO_PAGE);
        self.regions.clear();
        self.flushes += 1;
    }

    /// The data segments as page lookups see them, sorted by address.
    fn segments(memory: &Memory<'_, '_>) -> Vec<Segment> {
        let mut segments: Vec<Segment> = memory
            .data
            .iter()
            .map(|segment| Segment {
                address: segment.address,
                len: segment.bytes.len(),
                host: segment.bytes.as_ptr() as usize,
                writable: segment.writable,
            })
            .collect();
        segments.sort_unstable_by_key(|segment| segment.address);
        segments
    }

    /// Drops the entries for pages that a data segment created, removed,
    /// moved, or resized since the last check overlaps. Every other page is
    /// still answered from the same bytes: segments never overlap, so the
    /// lookup that found its bytes finds them again.
    fn segments_changed(&mut self, memory: &Memory<'_, '_>) {
        let segments = Self::segments(memory);
        let mut changed = Vec::new();
        let (mut old, mut new) = (self.segments.iter().peekable(), segments.iter().peekable());
        loop {
            match (old.peek(), new.peek()) {
                (Some(a), Some(b)) if a == b => {
                    old.next();
                    new.next();
                }
                (Some(a), Some(b)) if a.address <= b.address => {
                    changed.push(**a);
                    old.next();
                }
                (Some(_), Some(b)) => {
                    changed.push(**b);
                    new.next();
                }
                (Some(a), None) => {
                    changed.push(**a);
                    old.next();
                }
                (None, Some(b)) => {
                    changed.push(**b);
                    new.next();
                }
                (None, None) => break,
            }
        }
        self.segments = segments;
        if changed.len() > 64 {
            self.clear();
            return;
        }
        self.partial_flushes += 1;
        // A cached page that a changed segment overlaps may now be answered
        // from other bytes, and a refused page it overlaps may now lie in one
        // region. Every other page is looked up as before.
        for segment in &changed {
            if segment.len > 0 {
                let end = segment.address.saturating_add(segment.len as u64);
                self.drop_pages(segment.address, end, true);
            }
        }
    }

    /// Drops the refused entries for the pages of `start..end`, and the
    /// cached ones too if `cached`.
    fn drop_pages(&mut self, start: u64, end: u64, cached: bool) {
        let (first, last) = (start >> 12, (end - 1) >> 12);
        if last - first >= TLB_ENTRIES as u64 {
            for table in [&mut self.read, &mut self.write]
                .into_iter()
                .filter(|_| cached)
            {
                for entry in table.iter_mut() {
                    if (first..=last).contains(&entry.tag) {
                        entry.tag = NO_PAGE;
                    }
                }
            }
            for table in [&mut self.refused_read, &mut self.refused_write] {
                for page in table.iter_mut() {
                    if (first..=last).contains(page) {
                        *page = NO_PAGE;
                    }
                }
            }
            return;
        }
        for page in first..=last {
            let slot = page as usize & (TLB_ENTRIES - 1);
            for table in [&mut *self.read, &mut *self.write]
                .into_iter()
                .filter(|_| cached)
            {
                if table[slot].tag == page {
                    table[slot].tag = NO_PAGE;
                }
            }
            for table in [&mut *self.refused_read, &mut *self.refused_write] {
                if table[slot] == page {
                    table[slot] = NO_PAGE;
                }
            }
        }
    }

    /// Drops the write entries, cached and refused, for the pages of
    /// `start..end`, which changed protection without moving: reads still
    /// find the same bytes.
    fn protection_changed(&mut self, start: u64, end: u64) {
        self.protection_changes += 1;
        let (first, last) = (start >> 12, (end.max(start + 1) - 1) >> 12);
        if last - first >= TLB_ENTRIES as u64 {
            for entry in self.write.iter_mut() {
                if (first..=last).contains(&entry.tag) {
                    entry.tag = NO_PAGE;
                }
            }
            for page in self.refused_write.iter_mut() {
                if (first..=last).contains(page) {
                    *page = NO_PAGE;
                }
            }
            return;
        }
        for page in first..=last {
            let slot = page as usize & (TLB_ENTRIES - 1);
            if self.write[slot].tag == page {
                self.write[slot].tag = NO_PAGE;
            }
            if self.refused_write[slot] == page {
                self.refused_write[slot] = NO_PAGE;
            }
        }
    }

    /// Clears the tables unless every cached page is still where it was.
    fn validate(&mut self, memory: &Memory<'_, '_>) {
        let layout = super::segment_layout();
        if self.text_len != memory.text.len() || self.thread_count != memory.threads.len() {
            self.reasons[if self.text_len != memory.text.len() {
                1
            } else {
                2
            }] += 1;
            self.clear();
            self.layout = layout;
            self.segments = Self::segments(memory);
            self.text_len = memory.text.len();
            self.thread_count = memory.threads.len();
            return;
        }
        // A page refused because it reached past the heap's end may lie in
        // the heap now.
        let heap = (
            memory.heap.base(),
            memory.heap.base() + memory.heap.bytes().len() as u64,
        );
        if heap != self.heap {
            let grown = if heap.0 == self.heap.0 && heap.1 > self.heap.1 {
                (self.heap.1, heap.1)
            } else {
                heap
            };
            if grown.1 > grown.0 {
                self.drop_pages(grown.0, grown.1, false);
            }
            self.heap = heap;
        }
        if self.layout != layout {
            self.reasons[0] += 1;
            self.layout = layout;
            self.segments_changed(memory);
        }
        for (start, end) in super::take_protection_changes() {
            self.protection_changed(start, end);
        }
        if let Some(region) = self.regions.iter().find(|region| match region.kind {
            RegionKind::Stack(tid) => memory.threads.get(tid).is_none_or(|thread| {
                thread.stack_base != region.base
                    || thread.stack.as_ptr() as usize != region.host
                    || thread.stack.len() != region.len
            }),
            RegionKind::Heap => {
                let bytes = memory.heap.bytes();
                memory.heap.base() != region.base
                    || bytes.as_ptr() as usize != region.host
                    || bytes.len() < region.len
            }
        }) {
            self.reasons[if region.kind == RegionKind::Heap {
                4
            } else {
                3
            }] += 1;
            self.clear();
        }
    }

    fn note_region(&mut self, region: Region) {
        if let Some(existing) = self.regions.iter_mut().find(|r| r.kind == region.kind) {
            existing.len = existing.len.max(region.len);
        } else {
            self.regions.push(region);
        }
    }

    /// Caches the page holding `address` if the fast loop would answer every
    /// access in it from one region's bytes.
    fn fill(&mut self, memory: &Memory<'_, '_>, address: u64, write: bool) {
        let page = address & !0xfff;
        let slot = (page >> 12) as usize & (TLB_ENTRIES - 1);
        let (table, refused) = if write {
            (&self.write, &mut self.refused_write)
        } else {
            (&self.read, &mut self.refused_read)
        };
        if table[slot].tag == page >> 12 || refused[slot] == page >> 12 {
            return;
        }
        // Remember a page that cannot be cached until the tables clear.
        refused[slot] = page >> 12;
        self.misses += 1;
        let Some(end) = page.checked_add(0x1000) else {
            return;
        };
        // An import check covers the 7 bytes below an access.
        if memory
            .pointer_imports
            .range(page.saturating_sub(7)..end)
            .next()
            .is_some()
            || (page..end).contains(&super::STACK_GUARD_ADDRESS)
        {
            self.uncacheable[0] += 1;
            return;
        }
        let Some((region, host)) = page_region(memory, page, end, write) else {
            self.uncacheable[1] += 1;
            return;
        };
        let entry = TlbEntry {
            tag: page >> 12,
            addend: (host as u64).wrapping_sub(page),
        };
        if write {
            self.refused_write[slot] = NO_PAGE;
        } else {
            self.refused_read[slot] = NO_PAGE;
        }
        if write {
            self.write[slot] = entry;
        } else {
            self.read[slot] = entry;
        }
        if let Some(region) = region {
            self.note_region(region);
        }
    }
}

/// Finds the bytes the fast loop would read (or write) every byte of
/// `page..end` from, and returns the host address of `page` and, for a stack
/// or the heap, the region to check later.
fn page_region(
    memory: &Memory<'_, '_>,
    page: u64,
    end: u64,
    write: bool,
) -> Option<(Option<Region>, usize)> {
    // Regions in the fast loop's lookup order. The first one that touches the
    // page must hold all of it.
    let overlaps = |base: u64, len: usize| page < base.saturating_add(len as u64) && base < end;
    let host = |base: u64, bytes: &[u8]| {
        (page >= base && end <= base.saturating_add(bytes.len() as u64))
            .then(|| bytes.as_ptr() as usize + (page - base) as usize)
    };
    let stack = |tid: usize, thread: &super::GuestThread| {
        let host = host(thread.stack_base, &thread.stack)?;
        let region = Region {
            kind: RegionKind::Stack(tid),
            base: thread.stack_base,
            host: thread.stack.as_ptr() as usize,
            len: thread.stack.len(),
        };
        Some((Some(region), host))
    };
    let current = &memory.threads[memory.current_tid];
    if overlaps(current.stack_base, current.stack.len()) {
        return stack(memory.current_tid, current);
    }
    let heap = memory.heap.bytes();
    if overlaps(memory.heap.base(), heap.len()) {
        let host = host(memory.heap.base(), heap)?;
        let region = Region {
            kind: RegionKind::Heap,
            base: memory.heap.base(),
            host: heap.as_ptr() as usize,
            len: (end - memory.heap.base()) as usize,
        };
        return Some((Some(region), host));
    }
    // Data segments never overlap, so the one the fast loop last used for
    // this 64 KiB window decides if it touches the page.
    let hint = memory.read_hints.0[(page >> 16) as usize & (super::SEGMENT_HINTS - 1)];
    let hinted = memory.data.get(hint as usize).into_iter();
    for segment in hinted.chain(memory.data.iter()) {
        if overlaps(segment.address, segment.bytes.len()) {
            if write && (page < segment.address || !segment.can_write(page, (end - page) as usize)) {
                // The fast loop skips it and finds nothing else here.
                return None;
            }
            return Some((None, host(segment.address, &segment.bytes)?));
        }
    }
    for (tid, thread) in memory.threads.iter().enumerate() {
        if tid != memory.current_tid && overlaps(thread.stack_base, thread.stack.len()) {
            return stack(tid, thread);
        }
    }
    if write {
        return None;
    }
    for (base, bytes) in memory.text.iter() {
        if overlaps(*base, bytes.len()) {
            return Some((None, host(*base, bytes)?));
        }
    }
    None
}

/// State the dispatcher shares with translated blocks, which address the
/// fields directly.
#[repr(C)]
pub(super) struct Ctx {
    /// How many guest instructions the blocks may run in total. The
    /// trampoline passes it to the first block, which must fit.
    pub budget: u64,
}

/// A dispatcher lookup table entry, which translated blocks also read to
/// continue into the next block.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CacheSlot {
    /// The block's address, plus one for a block that has [`GUARDED`] set.
    pub pc: u64,
    pub func: usize,
    /// The block's length, with [`GUARDED`] set for a block whose
    /// instruction words the dispatcher must check first. Blocks check the
    /// budget, and refuse to be continued into when guarded, themselves.
    pub len: u32,
}

pub(super) const GUARDED: u32 = 1 << 31;

/// An empty entry for slot `index`. Its address belongs to another slot, so
/// no lookup ever matches it.
fn empty_slot(index: usize) -> CacheSlot {
    CacheSlot {
        pc: ((index ^ 1) as u64) << 2,
        func: 0,
        len: 0,
    }
}

fn empty_cache() -> Box<[CacheSlot]> {
    (0..1 << CACHE_BITS).map(empty_slot).collect()
}

pub(super) const CACHE_MASK: i64 = (1 << CACHE_BITS) - 1;

struct Block {
    func: usize,
    len: u32,
    /// The instruction bytes of a block from an executable mapping, which
    /// must still be in guest memory for the block to run.
    words: Option<Box<[u8]>>,
    /// The data segment that last held them.
    segment: usize,
}

#[derive(Default)]
struct Stats {
    blocks: u64,
    translated_instructions: u64,
    compile_time: Duration,
    block_runs: u64,
    block_instructions: u64,
    interpreted: u64,
    guard_failures: u64,
    flushes: u64,
    capacity_flushes: u64,
    guarded_runs: u64,
    verified: u64,
    /// Interpreted instructions: a block too long for the budget, a block
    /// that left its first instruction to the interpreter, inside a block
    /// whose rest is interpreted, and at a head not yet translated.
    why: [u64; 4],
    /// Dispatcher runs, and why they ended: the budget ran out, a sentinel
    /// or hook address, an import page, an unfetchable address, or an
    /// instruction for the full loop.
    calls: u64,
    ends: [u64; 5],
    /// `__tlv_bootstrap` calls the dispatcher answered.
    tlv: u64,
    /// Interpreted instructions by how the stretch they belong to started:
    /// a block too long for the budget, a block that left its first
    /// instruction, a cold head, a rejected head, a head being compiled, a
    /// cold head after a block left an instruction, and a head being compiled.
    stretches: [u64; 7],
}

pub(super) struct Jit {
    translator: translate::Translator,
    code: CodeBuffer,
    trampoline: Trampoline,
    _entry: CodeBuffer,
    blocks: HashMap<u64, Block, PcHash>,
    /// Block heads whose first instruction cannot be translated.
    rejected: HashSet<u64, PcHash>,
    cache: Box<[CacheSlot]>,
    counters: Box<[(u64, u32)]>,
    threshold: u32,
    stops: [u64; 3],
    mem: Box<MemCache>,
    stats: Stats,
    report: bool,
    worker: Option<Worker>,
    /// How many runs of each block `YCODE_JIT_VERIFY` still checks.
    verify: u32,
    verify_counts: HashMap<u64, u32, PcHash>,
    /// Per-instruction-form counts for `YCODE_JIT_STATS=2`.
    forms: Option<Box<Forms>>,
    /// Import addresses and whether each is a thread-local variable's
    /// descriptor.
    descriptors: Box<[(u64, bool)]>,
}

const DESCRIPTOR_ENTRIES: usize = 1024;

/// What the dispatcher leaves to the full loop and what it interprets
/// itself, by instruction form (the word without its Rd and Rn fields).
#[derive(Default)]
struct Forms {
    full_loop: HashMap<u32, u64>,
    interpreted: HashMap<u32, u64>,
    /// Where a block's scan stopped before an instruction, by that form.
    scan_stops: HashMap<u32, u64>,
    /// Instructions the dispatcher ran after a block left them to it.
    left: HashMap<u32, u64>,
    /// The addresses those accessed, by page, with whether that was a
    /// special load.
    left_pages: HashMap<(u64, bool), u64>,
}

impl Forms {
    fn print(title: &str, counts: &HashMap<u32, u64>) {
        let total: u64 = counts.values().sum();
        let mut by_opcode: HashMap<String, u64> = HashMap::new();
        for (&form, &count) in counts {
            *by_opcode
                .entry(format!("{:?}", crate::simulator_arm64::decode(form)))
                .or_default() += count;
        }
        let mut opcodes: Vec<_> = by_opcode.into_iter().collect();
        opcodes.sort_by_key(|a| std::cmp::Reverse(a.1));
        eprintln!("Ycode JIT: {title}: {total} in total");
        for (opcode, count) in opcodes.iter().take(25) {
            eprintln!("  {count:>12} {opcode}");
        }
        let mut forms: Vec<_> = counts.iter().collect();
        forms.sort_by(|a, b| b.1.cmp(a.1));
        for (form, count) in forms.iter().take(40) {
            eprintln!(
                "  {count:>12} {form:08x} {:?}",
                crate::simulator_arm64::decode(**form)
            );
        }
    }
}

/// Hashes guest addresses for the block tables.
#[derive(Default)]
struct PcHasher(u64);

impl Hasher for PcHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte) ^ self.0.rotate_left(8));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (value ^ (value >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type PcHash = BuildHasherDefault<PcHasher>;

/// A block for the compiler thread.
struct Request {
    generation: u64,
    instructions: Vec<translate::Insn>,
    words: Option<Box<[u8]>>,
}

/// A block the compiler thread finished.
struct Compiled {
    generation: u64,
    pc: u64,
    code: Option<Vec<u8>>,
    len: u32,
    words: Option<Box<[u8]>>,
    time: Duration,
}

struct Worker {
    requests: std::sync::mpsc::Sender<Request>,
    results: std::sync::mpsc::Receiver<Compiled>,
    /// Block heads sent to the compiler thread and not back yet.
    pending: HashSet<u64, PcHash>,
    /// Counts flushes, so blocks requested before one are dropped.
    generation: u64,
}

impl Jit {
    /// Creates the translator unless `YCODE_JIT=0`. Unit tests interpret
    /// unless `YCODE_JIT=1`.
    pub(super) fn from_env() -> Option<Self> {
        let enabled = match std::env::var_os("YCODE_JIT") {
            Some(value) => value != "0",
            None => !cfg!(test),
        };
        if !enabled {
            return None;
        }
        let threshold = std::env::var("YCODE_JIT_THRESHOLD")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(50);
        let jit = Self::new(threshold);
        if jit.is_none() {
            eprintln!("Ycode could not start the ARM64 translator; interpreting instead.");
        }
        jit.map(|mut jit| {
            jit.report = std::env::var_os("YCODE_JIT_STATS").is_some();
            if std::env::var_os("YCODE_JIT_STATS").is_some_and(|value| value == "2") {
                jit.forms = Some(Box::default());
            }
            jit.verify = std::env::var("YCODE_JIT_VERIFY")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if std::env::var_os("YCODE_JIT_SYNC").is_none() && jit.start_worker().is_none() {
                eprintln!("Ycode could not start the translator thread; compiling inline.");
            }
            jit
        })
    }

    pub(super) fn new(threshold: u32) -> Option<Self> {
        let code_bytes = std::env::var("YCODE_JIT_CACHE_MIB")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| (1..=512).contains(value))
            .map_or(CODE_BUFFER_BYTES, |value| value * MIB);
        let code = if code_bytes == CODE_BUFFER_BYTES {
            CodeBuffer::new(CODE_BUFFER_BYTES)?
        } else {
            CodeBuffer::new(code_bytes).or_else(|| CodeBuffer::new(CODE_BUFFER_BYTES))?
        };
        let mem = Box::new(MemCache::new());
        let cache = empty_cache();
        let mut translator = translate::Translator::new(cache.as_ptr() as u64, mem.tables())?;
        // The trampoline lives in its own buffer, which flushes never reset.
        let mut entry = CodeBuffer::new(4096)?;
        let trampoline = entry.append(&translator.compile_trampoline()?)?;
        Some(Self {
            translator,
            code,
            trampoline: unsafe { std::mem::transmute::<*const u8, Trampoline>(trampoline) },
            _entry: entry,
            blocks: HashMap::default(),
            rejected: HashSet::default(),
            cache,
            counters: vec![(u64::MAX, 0); 1 << COUNTER_BITS].into_boxed_slice(),
            threshold: threshold.max(1),
            stops: [u64::MAX; 3],
            mem,
            stats: Stats::default(),
            report: false,
            worker: None,
            verify: 0,
            verify_counts: HashMap::default(),
            forms: None,
            descriptors: vec![(u64::MAX, false); DESCRIPTOR_ENTRIES].into_boxed_slice(),
        })
    }

    /// Compiles blocks on a separate thread from now on. Translation does not
    /// change what the guest computes, so the dispatcher interprets a block
    /// until its code arrives.
    fn start_worker(&mut self) -> Option<()> {
        // A Flutter app's startup asks for blocks in bursts, and the guest
        // interprets a block until its code arrives: on hosts with eight or
        // more cores, four compiler threads cut that waiting by about 60%.
        let threads = std::env::var("YCODE_JIT_THREADS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map_or(1, |cores| match cores.get() {
                        8.. => 4,
                        4.. => 2,
                        _ => 1,
                    })
            })
            .clamp(1, 8);
        let (requests, inbox) = std::sync::mpsc::channel::<Request>();
        let inbox = std::sync::Arc::new(std::sync::Mutex::new(inbox));
        let (outbox, results) = std::sync::mpsc::channel();
        for _ in 0..threads {
            let mut translator = translate::Translator::new(self.cache.as_ptr() as u64, self.mem.tables())?;
            let inbox = inbox.clone();
            let outbox = outbox.clone();
            std::thread::Builder::new()
                .name("ycode-jit".to_owned())
                .spawn(move || {
                    // The lock is held only while waiting for the next block.
                    let next = || inbox.lock().ok()?.recv().ok();
                    while let Some(request) = next() {
                        record_corpus(&request.instructions, request.words.is_some());
                        let start = Instant::now();
                        let code =
                            translator.compile(&request.instructions, request.words.is_some());
                        let result = Compiled {
                            generation: request.generation,
                            pc: request.instructions[0].pc,
                            code,
                            len: request.instructions.len() as u32,
                            words: request.words,
                            time: start.elapsed(),
                        };
                        if outbox.send(result).is_err() {
                            break;
                        }
                    }
                })
                .ok()?;
        }
        self.worker = Some(Worker {
            requests,
            results,
            pending: HashSet::default(),
            generation: 0,
        });
        Some(())
    }

    /// Whether a call to `pc` goes to `__tlv_bootstrap` through a
    /// thread-local variable's descriptor: a callable pointer import of that
    /// name that is not also a call import, which the full loop looks up
    /// first. The import tables only change with a flush, so the answer is
    /// kept per address.
    fn is_thread_local_descriptor(
        &mut self,
        pc: u64,
        imports: &std::collections::BTreeMap<u64, String>,
        memory: &Memory<'_, '_>,
    ) -> bool {
        let entry = &mut self.descriptors[(pc >> 3) as usize & (DESCRIPTOR_ENTRIES - 1)];
        if entry.0 != pc {
            let descriptor = !imports.contains_key(&pc)
                && memory.pointer_imports.get(&pc).map(String::as_str) == Some("__tlv_bootstrap");
            *entry = (pc, descriptor);
        }
        entry.1
    }

    /// Discards every translation and cached page, for example when the
    /// import filters change.
    pub(super) fn flush(&mut self) {
        self.descriptors.fill((u64::MAX, false));
        if let Some(worker) = &mut self.worker {
            worker.generation += 1;
            worker.pending.clear();
        }
        self.blocks.clear();
        self.rejected.clear();
        for (index, slot) in self.cache.iter_mut().enumerate() {
            *slot = empty_slot(index);
        }
        self.counters.fill((u64::MAX, 0));
        self.code.reset();
        self.mem.clear();
        self.stats.flushes += 1;
    }

    #[inline(always)]
    fn slot(&self, pc: u64) -> &CacheSlot {
        &self.cache[(pc >> 2) as usize & ((1 << CACHE_BITS) - 1)]
    }

    /// Counts one more arrival at a block head and reports whether it is hot.
    /// Whether `YCODE_JIT_VERIFY` checks this run of the block at `pc`.
    #[inline(always)]
    fn verifying(&mut self, pc: u64) -> bool {
        if self.verify == 0 {
            return false;
        }
        let count = self.verify_counts.entry(pc).or_default();
        *count += 1;
        *count <= self.verify
    }

    #[inline(always)]
    fn hot(&mut self, pc: u64) -> bool {
        let counter = &mut self.counters[(pc >> 2) as usize & ((1 << COUNTER_BITS) - 1)];
        if counter.0 != pc {
            *counter = (pc, 0);
        }
        counter.1 += 1;
        if counter.1 < self.threshold {
            return false;
        }
        // Count again from zero, so a head that has no block yet, because
        // it cannot be translated or is still compiling, is looked up only
        // once per `threshold` arrivals.
        counter.1 = 0;
        true
    }

    /// Installs the translation for `pc`, translating it first if needed.
    /// With a compiler thread, the translation arrives in a later run.
    fn install(
        &mut self,
        pc: u64,
        text: &[(u64, std::borrow::Cow<'_, [u8]>)],
        data: &[MappedData],
        pointer_imports: &std::collections::BTreeMap<u64, String>,
    ) {
        if self.rejected.contains(&pc) {
            return;
        }
        if !self.blocks.contains_key(&pc) {
            if self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.pending.contains(&pc))
            {
                return;
            }
            let Some((mut instructions, words)) = self.scan(pc, text, data) else {
                self.rejected.insert(pc);
                return;
            };
            // The import table only changes with a flush.
            translate::resolve_fixed_loads(&mut instructions, |address| {
                match pointer_imports.get(&address) {
                    Some(name) if super::is_callable_pointer(name) => Some(address),
                    Some(name) if name == "___stack_chk_guard" => Some(super::STACK_GUARD_ADDRESS),
                    Some(_) => None,
                    None => {
                        (address == super::STACK_GUARD_ADDRESS).then_some(super::STACK_GUARD_VALUE)
                    }
                }
            });
            if let Some(worker) = &mut self.worker {
                let request = Request {
                    generation: worker.generation,
                    instructions,
                    words,
                };
                if worker.requests.send(request).is_ok() {
                    worker.pending.insert(pc);
                }
                return;
            }
            let start = Instant::now();
            let code = self.translator.compile(&instructions, words.is_some());
            self.stats.compile_time += start.elapsed();
            if !self.add(pc, code, instructions.len() as u32, words) {
                return;
            }
        }
        self.show(pc);
    }

    /// Makes the dispatcher and chained blocks find the block at `pc`.
    fn show(&mut self, pc: u64) {
        let block = &self.blocks[&pc];
        let guarded = block.words.is_some();
        self.cache[(pc >> 2) as usize & ((1 << CACHE_BITS) - 1)] = CacheSlot {
            // Blocks compare the whole address, so they never continue into
            // a guarded block.
            pc: pc | u64::from(guarded),
            func: block.func,
            len: block.len | if guarded { GUARDED } else { 0 },
        };
    }

    /// Copies compiled code into the code buffer and records the block, or
    /// rejects `pc` when it did not compile.
    fn add(&mut self, pc: u64, code: Option<Vec<u8>>, len: u32, words: Option<Box<[u8]>>) -> bool {
        let Some(code) = code else {
            self.rejected.insert(pc);
            return false;
        };
        let func = match self.code.append(&code) {
            Some(func) => func,
            None => {
                // The buffer is full: start over with only this block.
                if self.report {
                    eprintln!(
                        "Ycode JIT: {:.1} ms: code cache full at {} KiB",
                        super::input_trace_ms(),
                        self.code.used() / 1024
                    );
                }
                self.stats.capacity_flushes += 1;
                self.flush();
                let Some(func) = self.code.append(&code) else {
                    return false;
                };
                func
            }
        };
        self.stats.blocks += 1;
        self.stats.translated_instructions += u64::from(len);
        self.blocks.insert(
            pc,
            Block {
                func: func as usize,
                len,
                words,
                segment: 0,
            },
        );
        true
    }

    /// Installs the blocks the compiler thread finished.
    fn collect(&mut self) {
        let Some(worker) = &mut self.worker else {
            return;
        };
        let finished: Vec<Compiled> = worker.results.try_iter().collect();
        for result in finished {
            let worker = self.worker.as_mut().unwrap();
            worker.pending.remove(&result.pc);
            self.stats.compile_time += result.time;
            // Translations requested before a flush may be stale.
            if result.generation == worker.generation
                && self.add(result.pc, result.code, result.len, result.words)
            {
                self.show(result.pc);
            }
        }
    }

    /// The instructions of the block at `pc`, and their bytes if they come
    /// from an executable mapping rather than image text.
    #[allow(clippy::type_complexity)]
    fn scan(
        &mut self,
        pc: u64,
        text: &[(u64, std::borrow::Cow<'_, [u8]>)],
        data: &[MappedData],
    ) -> Option<(Vec<translate::Insn>, Option<Box<[u8]>>)> {
        let mut last_fetch = (true, 0);
        let mut from_text = true;
        let instructions = translate::scan(pc, self.stops, |address| {
            let word = fastpath::fetch(address, &mut last_fetch, text, data)?;
            if address == pc {
                from_text = last_fetch.0;
            } else if last_fetch.0 != from_text {
                return None;
            }
            Some(word)
        });
        if let Some(forms) = &mut self.forms {
            let end = pc + instructions.len() as u64 * 4;
            let last = instructions.last().map(|insn| insn.opcode);
            if end & 0xfff != 0
                && instructions.len() < translate::MAX_BLOCK
                && !last.is_some_and(translate::ends_block_opcode)
                && let Some(word) = fastpath::fetch(end, &mut last_fetch, text, data)
            {
                *forms.scan_stops.entry(word & !0x3ff).or_default() += 1;
            }
        }
        if instructions.is_empty() {
            return None;
        }
        let words = (!from_text).then(|| {
            instructions
                .iter()
                .flat_map(|insn| insn.word.to_le_bytes())
                .collect()
        });
        Some((instructions, words))
    }

    /// Whether guest memory still holds a block's instructions where the
    /// fast loop would fetch them.
    fn guard_holds(&mut self, pc: u64, memory: &Memory<'_, '_>) -> bool {
        let Some(block) = self.blocks.get_mut(&pc) else {
            return false;
        };
        let Some(bytes) = block.words.as_deref() else {
            return false;
        };
        // Each block remembers where its instructions were last found: the
        // dispatcher's own hint follows the code it interprets, and missing
        // it means scanning every data segment.
        let mut last_fetch = (false, block.segment);
        if fastpath::fetch(pc, &mut last_fetch, memory.text, memory.data).is_none() || last_fetch.0
        {
            return false;
        }
        block.segment = last_fetch.1;
        let segment = &memory.data[last_fetch.1];
        guest_offset(pc, segment.address, segment.bytes.len(), bytes.len())
            .is_some_and(|offset| segment.bytes[offset..offset + bytes.len()] == *bytes)
    }

    fn evict(&mut self, pc: u64) {
        self.blocks.remove(&pc);
        let index = (pc >> 2) as usize & ((1 << CACHE_BITS) - 1);
        if self.cache[index].pc & !1 == pc {
            self.cache[index] = empty_slot(index);
        }
        self.stats.guard_failures += 1;
    }
}

/// With `YCODE_JIT_CORPUS=<file>`, appends each block the compiler threads
/// get, one per line (`<guarded 0|1> <pc> <word>[=<fixed value>]...`, in
/// hex), for the ignored test that compiles them for x86-64.
fn record_corpus(block: &[translate::Insn], guarded: bool) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::var_os("YCODE_JIT_CORPUS")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(std::sync::Mutex::new)
    });
    let Some(file) = file else { return };
    let mut line = format!("{} {:x}", u8::from(guarded), block.first().map_or(0, |insn| insn.pc));
    for insn in block {
        line.push_str(&format!(" {:x}", insn.word));
        if let Some(fixed) = insn.fixed {
            line.push_str(&format!("={fixed:x}"));
        }
    }
    line.push('\n');
    if let Ok(mut file) = file.lock() {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Instructions and cycles this thread has run, where the host reports them.
fn thread_counts() -> Option<[u64; 2]> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn thread_selfcounts(kind: i32, buffer: *mut u64, size: usize) -> i32;
        }
        let mut counts = [0_u64; 2];
        // Kind 1 reports instructions and cycles.
        let status = unsafe { thread_selfcounts(1, counts.as_mut_ptr(), 16) };
        (status == 0).then_some(counts)
    }
    // Windows counts cycles (at the time-stamp counter's rate) but not
    // instructions; zero stands for the instructions.
    #[cfg(windows)]
    {
        let mut cycles = 0_u64;
        let ok = unsafe {
            windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime(
                windows_sys::Win32::System::Threading::GetCurrentThread(),
                &mut cycles,
            )
        };
        (ok != 0).then_some([0, cycles])
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}

impl Drop for Jit {
    fn drop(&mut self) {
        if let Some(path) = std::env::var_os("YCODE_JIT_DUMP") {
            // The code buffer and where each block starts, to disassemble.
            let (base, code) = self.code.contents();
            let mut map: Vec<String> = self
                .blocks
                .iter()
                .map(|(pc, block)| format!("{:#x} {pc:#x} {}", block.func, block.len))
                .collect();
            map.sort();
            map.insert(0, format!("{base:#x} base"));
            let path = std::path::PathBuf::from(path);
            let _ = std::fs::write(&path, code);
            let _ = std::fs::write(path.with_extension("map"), map.join("\n"));
        }
        if self.report {
            if let Some([instructions, cycles]) = thread_counts() {
                eprintln!(
                    "Ycode JIT: the guest thread ran {instructions} host instructions in {cycles} cycles"
                );
            }
            let stats = &self.stats;
            let total = stats.block_instructions + stats.interpreted;
            eprintln!(
                "Ycode JIT: {} blocks ({} instructions, {:.1} ms to compile, {} KiB of code), \
                 {} block runs, {} of {} instructions in blocks ({:.1}%), {} guard failures, \
                 {} flushes ({} for capacity), {} pages looked up, {} page table flushes",
                stats.blocks,
                stats.translated_instructions,
                stats.compile_time.as_secs_f64() * 1000.0,
                self.code.used() / 1024,
                stats.block_runs,
                stats.block_instructions,
                total,
                stats.block_instructions as f64 * 100.0 / total.max(1) as f64,
                stats.guard_failures,
                stats.flushes,
                stats.capacity_flushes,
                self.mem.misses,
                self.mem.flushes,
            );
            eprintln!(
                "Ycode JIT: pages not cached because of imports or the stack guard {}, \
                 because they span regions {}",
                self.mem.uncacheable[0], self.mem.uncacheable[1]
            );
            eprintln!(
                "Ycode JIT: page tables cleared for the segment layout {}, text {}, threads {}, \
                 a stack {}, the heap {} ({} only in part), write entries dropped for {} \
                 protection changes",
                self.mem.reasons[0],
                self.mem.reasons[1],
                self.mem.reasons[2],
                self.mem.reasons[3],
                self.mem.reasons[4],
                self.mem.partial_flushes,
                self.mem.protection_changes
            );
            eprintln!(
                "Ycode JIT: interpreted at the budget's end {}, after leaving a block {}, \
                 inside a block {}, at a cold block head {}",
                self.stats.why[0], self.stats.why[1], self.stats.why[2], self.stats.why[3]
            );
            eprintln!(
                "Ycode JIT: {} dispatcher runs ending at the budget {}, a stop {}, an import \
                 page {}, a fetch failure {}, a full-loop instruction {}",
                self.stats.calls,
                self.stats.ends[0],
                self.stats.ends[1],
                self.stats.ends[2],
                self.stats.ends[3],
                self.stats.ends[4]
            );
            eprintln!(
                "Ycode JIT: interpreted stretches {:?}",
                self.stats.stretches
            );
            eprintln!(
                "Ycode JIT: thread-local variable lookups {}, guarded block runs {}",
                self.stats.tlv, self.stats.guarded_runs
            );
            if self.verify > 0 {
                eprintln!("Ycode JIT: verified {} block runs", self.stats.verified);
            }
            if let Some(forms) = &self.forms {
                Forms::print("left to the full loop", &forms.full_loop);
                Forms::print("interpreted by the dispatcher", &forms.interpreted);
                Forms::print("block scans stopped before", &forms.scan_stops);
                Forms::print("left by blocks to the dispatcher", &forms.left);
                let mut pages: Vec<_> = forms.left_pages.iter().collect();
                pages.sort_by(|a, b| b.1.cmp(a.1));
                for ((page, special), count) in pages.iter().take(30) {
                    eprintln!("  {count:>12} page {page:#x} special {special}");
                }
            }
        }
    }
}

/// Runs one instruction as the fast loop does, plus the loads and stores the
/// dispatcher covers, and returns the next address, or `None` where the full
/// loop must run it.
#[inline(always)]
fn execute(
    mem: &mut MemCache,
    opcode: Opcode,
    instruction: u32,
    current_pc: u64,
    cpu: &mut Cpu,
    vectors: &mut [[u8; 16]; 32],
    memory: &mut Memory<'_, '_>,
) -> Result<Option<u64>, String> {
    Ok(if fastpath::is_register_op(opcode) {
        let mut next = current_pc + 4;
        fastpath::execute_register_op(
            opcode,
            instruction,
            current_pc,
            &mut cpu.x,
            &mut cpu.sp,
            &mut next,
            &mut cpu.flags,
        )?;
        Some(next)
    } else {
        match opcode {
            Opcode::Return => {
                let target = cpu.x[((instruction >> 5) & 31) as usize];
                (target != HOST_RETURN).then_some(target)
            }
            // Floating-point and SIMD register instructions, through the full
            // loop's own handler; an error is left to the full loop to report.
            _ if opcode != Opcode::SimdMoveImmediate && super::vector::covers(opcode) => {
                let done = super::vector::execute(
                    opcode,
                    instruction,
                    current_pc,
                    vectors,
                    &mut cpu.x,
                    &mut cpu.flags,
                );
                matches!(done, Ok(true)).then_some(current_pc + 4)
            }
            _ => {
                let access = translate::access(opcode, instruction, &cpu.x, cpu.sp);
                let done = match opcode {
                    Opcode::LoadStore => cpu.load_store(instruction, memory),
                    Opcode::LoadStorePair => cpu.load_store_pair(instruction, memory),
                    Opcode::StoreByte => cpu.store_byte(instruction, memory),
                    Opcode::LoadByte => cpu.load_byte(instruction, memory),
                    Opcode::LoadStoreHalfword | Opcode::LoadSignedWord | Opcode::LoadStoreRcpc => {
                        translate::interpret_extra(opcode, instruction, cpu, memory)
                    }
                    _ => translate::interpret_vector(opcode, instruction, cpu, vectors, memory),
                };
                let done = done.or_else(|| {
                    (opcode == Opcode::LoadStore)
                        .then(|| special_load(instruction, cpu, memory))
                        .flatten()
                });
                // Cache the page, so translated blocks access it inline.
                if done.is_some()
                    && let Some((address, size, write)) = access
                    && (address & 0xfff) + u64::from(size) <= 0x1000
                {
                    mem.fill(memory, address, write);
                }
                done.map(|()| current_pc + 4)
            }
        }
    })
}

fn guest_bytes(memory: &Memory<'_, '_>, address: u64, size: usize) -> Option<Vec<u8>> {
    super::fast_read_bytes(
        address,
        size,
        memory.current_tid,
        &mut super::SegmentHints::new(),
        memory.text,
        memory.threads,
        memory.heap,
        memory.data,
    )
    .map(<[u8]>::to_vec)
}

/// Runs a block both ways for `YCODE_JIT_VERIFY`: first in the interpreter,
/// recording what each store overwrites, along the path the block takes;
/// then, with memory and registers restored, as translated code, finishing in
/// the interpreter if the block stops early. Registers, flags, vector
/// registers, the program counter, the instruction count, and every stored
/// byte must agree.
fn verify_block(
    jit: &mut Jit,
    slot: &CacheSlot,
    cpu: &mut Cpu,
    vectors: &mut [[u8; 16]; 32],
    ctx: &mut Ctx,
    memory: &mut Memory<'_, '_>,
) -> Result<u64, String> {
    let start_pc = slot.pc & !1;
    let len = u64::from(slot.len & !GUARDED);
    let initial = (cpu.x, cpu.sp, cpu.pc, cpu.flags.clone(), *vectors);
    let mut log: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut interpreted = 0;
    let mut last_fetch = (true, 0);
    while interpreted < len {
        let current = cpu.pc;
        let Some(word) = fastpath::fetch(current, &mut last_fetch, memory.text, memory.data) else {
            break;
        };
        let opcode = crate::simulator_arm64::decode(word);
        if let Some((address, size, true)) = translate::access(opcode, word, &cpu.x, cpu.sp)
            && let Some(bytes) = guest_bytes(memory, address, size as usize)
        {
            log.push((address, bytes));
        }
        let Some(next) = execute(&mut jit.mem, opcode, word, current, cpu, vectors, memory)? else {
            break;
        };
        cpu.pc = next;
        interpreted += 1;
        if next != current + 4 {
            break;
        }
    }
    let expected = (cpu.x, cpu.sp, cpu.pc, cpu.flags.clone(), *vectors);
    let stored: Vec<Option<Vec<u8>>> = log
        .iter()
        .map(|(address, old)| guest_bytes(memory, *address, old.len()))
        .collect();
    for (address, old) in log.iter().rev() {
        if let Some(bytes) = super::fast_writable_slice(
            *address,
            old.len(),
            memory.current_tid,
            &mut super::SegmentHints::new(),
            memory.threads,
            memory.heap,
            memory.data,
        ) {
            bytes.copy_from_slice(old);
        }
    }
    (cpu.x, cpu.sp, cpu.pc, cpu.flags, *vectors) = initial;
    // A budget of its own length keeps the block from continuing into
    // another after its last instruction; hiding the block where the
    // interpreter stopped keeps it from continuing after a taken branch.
    // Continuing anywhere else runs more than the interpreter did.
    ctx.budget = len;
    let hidden = (expected.2 >> 2) as usize & ((1 << CACHE_BITS) - 1);
    let kept = std::mem::replace(&mut jit.cache[hidden], empty_slot(hidden));
    let ran = unsafe { (jit.trampoline)(slot.func, cpu, ctx) };
    cpu.settle_flags();
    jit.cache[hidden] = kept;
    let mut total = ran;
    while total < interpreted {
        let current = cpu.pc;
        let word = fastpath::fetch(current, &mut last_fetch, memory.text, memory.data)
            .ok_or("YCODE_JIT_VERIFY: the block stopped where the interpreter cannot fetch")?;
        let opcode = crate::simulator_arm64::decode(word);
        let Some(next) = execute(&mut jit.mem, opcode, word, current, cpu, vectors, memory)? else {
            break;
        };
        cpu.pc = next;
        total += 1;
    }
    jit.stats.verified += 1;
    let actual = (cpu.x, cpu.sp, cpu.pc, cpu.flags.clone(), *vectors);
    let flags = |f: &Flags| [f.negative, f.zero, f.carry, f.overflow];
    let same_state = actual.0 == expected.0
        && actual.1 == expected.1
        && actual.2 == expected.2
        && flags(&actual.3) == flags(&expected.3)
        && actual.4 == expected.4;
    let same_memory = log
        .iter()
        .zip(&stored)
        .all(|((address, old), bytes)| guest_bytes(memory, *address, old.len()) == *bytes);
    if ran > interpreted || total != interpreted || !same_state || !same_memory {
        let words: Vec<String> = (0..len)
            .filter_map(|index| {
                let address = start_pc + index * 4;
                fastpath::fetch(address, &mut last_fetch, memory.text, memory.data)
                    .map(|word| format!("{address:#x}: {word:08x}"))
            })
            .collect();
        return Err(format!(
            "YCODE_JIT_VERIFY: translated block at {start_pc:#x} disagrees with the interpreter \
             (block ran {ran}, interpreter {interpreted}, registers {}, memory {}).\n{}\n\
             interpreter: x={:x?} sp={:#x} pc={:#x}\ntranslated:  x={:x?} sp={:#x} pc={:#x}",
            if same_state { "agree" } else { "differ" },
            if same_memory { "agrees" } else { "differs" },
            words.join("\n"),
            expected.0,
            expected.1,
            expected.2,
            actual.0,
            actual.1,
            actual.2,
        ));
    }
    Ok(total)
}

/// Runs a 64-bit load that the fast loop leaves to the full loop because it
/// reads a pointer import or the stack guard, when the full loop's answer is
/// fixed: a callable import reads as its own address, `___stack_chk_guard`
/// as the guard's address, and the guard as its value. Returns `None`, before
/// changing any state, for every other case.
fn special_load(word: u32, cpu: &mut Cpu, memory: &Memory<'_, '_>) -> Option<()> {
    let op = translate::load_store_fields(word);
    if !op.load
        || (op.base == 31 && !cpu.sp.is_multiple_of(16))
        || (op.writeback && op.base != 31 && op.base == op.rt)
    {
        return None;
    }
    let base = if op.base == 31 {
        cpu.sp
    } else {
        cpu.x[op.base]
    };
    let (address, updated) = op.address(base, &cpu.x);
    let value = if memory.pointer_import_bloom.may_contain(address)
        && let Some(name) = memory.pointer_imports.get(&address)
    {
        if op.width != 8 {
            return None;
        }
        if super::is_callable_pointer(name) {
            address
        } else if name == "___stack_chk_guard" {
            super::STACK_GUARD_ADDRESS
        } else {
            return None;
        }
    } else if address == super::STACK_GUARD_ADDRESS {
        super::STACK_GUARD_VALUE
    } else {
        return None;
    };
    if op.rt != 31 {
        cpu.x[op.rt] = value;
    }
    if op.writeback {
        if op.base == 31 {
            cpu.sp = updated;
        } else {
            cpu.x[op.base] = updated;
        }
    }
    Some(())
}

/// Computes lazily left flags for a translated block that reads them.
pub(super) unsafe extern "C" fn settle_flags(cpu: *mut Cpu) {
    // Translated code holds no other reference to this state during the call.
    unsafe { (*cpu).settle_flags() }
}

/// Runs a floating-point or SIMD register instruction for a translated
/// block through the full loop's handler, from the guest registers and flags
/// in `cpu`. Returns 1, or 0 where the full loop must report an error.
pub(super) unsafe extern "C" fn vector_instruction(
    cpu: *mut Cpu,
    vectors: *mut [[u8; 16]; 32],
    word: u64,
    pc: u64,
) -> u64 {
    // Translated code holds no other reference to this state during the call.
    let (cpu, vectors) = unsafe { (&mut *cpu, &mut *vectors) };
    cpu.settle_flags();
    let word = word as u32;
    let opcode = crate::simulator_arm64::decode(word);
    let done = super::vector::execute(opcode, word, pc, vectors, &mut cpu.x, &mut cpu.flags);
    u64::from(matches!(done, Ok(true)))
}

/// Answers a call to `__tlv_bootstrap` through a thread-local variable's
/// descriptor, as the full loop's import handler does when the variable
/// already has storage on this thread: `x0` becomes that address and the
/// call returns to `x30`. Returns the next address, or `None`, without
/// changing anything, for a first access, which allocates, or a return to
/// the host.
fn thread_local_address(cpu: &mut Cpu, memory: &Memory<'_, '_>) -> Option<u64> {
    if cpu.x[30] == HOST_RETURN {
        return None;
    }
    let slot = *memory.threads[memory.current_tid]
        .tlv_storage
        .get(&cpu.x[0])?;
    cpu.x[0] = slot;
    Some(cpu.x[30])
}

/// The fast loop of `simulator_fastpath.rs` with translated blocks: runs at
/// most `budget` guest instructions from `pc` and returns how many ran,
/// stopping exactly where the fast loop would.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub(super) fn run(
    jit: &mut Jit,
    budget: u64,
    stops: [u64; 3],
    pc: &mut u64,
    sp: &mut u64,
    registers: &mut [u64; 32],
    flags: &mut Flags,
    vectors: &mut [[u8; 16]; 32],
    opcode_cache: &mut OpcodeCache,
    last_fetch: &mut (bool, usize),
    import_bloom: &PageBloom,
    imports: &std::collections::BTreeMap<u64, String>,
    memory: &mut Memory<'_, '_>,
) -> Result<u64, String> {
    if stops != jit.stops {
        jit.flush();
        jit.stops = stops;
    }
    jit.mem.validate(memory);
    jit.collect();
    let mut cpu = Cpu::new(*registers, *sp, *pc, flags.clone());
    let text = memory.text;
    let mut code: &[u8] = &[];
    let mut code_base = 0;
    let mut cleared_page = u64::MAX;
    let mut executed = 0;
    // Whether the current address starts a block: the first address, a
    // branch target, or the address after a block.
    let mut head = true;
    // Whether the last instruction ran in a translated block.
    let mut resumed = false;
    let mut stretch = 0;
    jit.stats.calls += 1;
    // Why the run ends, for the statistics.
    let mut end = 0;
    while executed < budget {
        let current_pc = cpu.pc;
        if current_pc >= SENTINEL_PC_MIN || stops.contains(&current_pc) {
            end = 1;
            break;
        }
        if current_pc >> 12 != cleared_page {
            if import_bloom.may_contain(current_pc) {
                if jit.is_thread_local_descriptor(current_pc, imports, memory)
                    && let Some(next) = thread_local_address(&mut cpu, memory)
                {
                    // The import ran as one instruction, as in the full loop.
                    jit.stats.tlv += 1;
                    cpu.pc = next;
                    executed += 1;
                    head = true;
                    resumed = false;
                    continue;
                }
                end = 2;
                break;
            }
            cleared_page = current_pc >> 12;
        }
        // Blocks are entered at block heads only: the lookup table is large,
        // and within a stretch of interpreted instructions the next branch
        // target is a head again.
        let slot = if head {
            *jit.slot(current_pc)
        } else {
            // Sentinel addresses never get here.
            CacheSlot {
                pc: u64::MAX,
                func: 0,
                len: 0,
            }
        };
        let len = u64::from(slot.len & !GUARDED);
        // Why the dispatcher interprets this instruction, if it does.
        let found = slot.pc & !1 == current_pc;
        let why = if found {
            usize::from(len <= budget - executed)
        } else if head {
            3
        } else {
            2
        };
        if found {
            if len <= budget - executed
                && (slot.len & GUARDED == 0 || {
                    jit.stats.guarded_runs += 1;
                    let holds = jit.guard_holds(current_pc, memory);
                    if !holds {
                        jit.evict(current_pc);
                    }
                    holds
                })
            {
                let mut ctx = Ctx {
                    budget: budget - executed,
                };
                cpu.vectors = &raw mut *vectors;
                let ran = if jit.verifying(current_pc) {
                    verify_block(jit, &slot, &mut cpu, vectors, &mut ctx, memory)?
                } else {
                    let ran = unsafe { (jit.trampoline)(slot.func, &mut cpu, &mut ctx) };
                    cpu.settle_flags();
                    ran
                };
                jit.stats.block_runs += 1;
                jit.stats.block_instructions += ran;
                executed += ran;
                resumed = true;
                if ran > 0 {
                    head = true;
                    continue;
                }
            }
        } else if head {
            // An empty slot means no block, apart from one whose slot went
            // to a block evicted since, which `install` shows again.
            if slot.func != 0 && jit.blocks.contains_key(&current_pc) {
                // Another block took its lookup slot.
                jit.show(current_pc);
                continue;
            }
            stretch = if resumed { 5 } else { 2 };
            if jit.report
                && jit
                    .worker
                    .as_ref()
                    .is_some_and(|worker| worker.pending.contains(&current_pc))
            {
                stretch = 6;
            }
            if jit.hot(current_pc) {
                head = false;
                stretch = if jit.rejected.contains(&current_pc) {
                    3
                } else {
                    4
                };
                jit.install(current_pc, text, memory.data, memory.pointer_imports);
                continue;
            }
        }
        if why < 2 {
            stretch = why;
        }
        jit.stats.stretches[stretch] += 1;
        let instruction = match guest_offset(current_pc, code_base, code.len(), 4) {
            Some(offset) if offset.is_multiple_of(4) => {
                u32::from_le_bytes(code[offset..offset + 4].try_into().unwrap())
            }
            _ => {
                let Some(word) = fastpath::fetch(current_pc, last_fetch, text, memory.data) else {
                    end = 3;
                    break;
                };
                if last_fetch.0 {
                    let (base, bytes) = &text[last_fetch.1];
                    code_base = *base;
                    code = bytes;
                }
                word
            }
        };
        let opcode = opcode_cache.decode(current_pc, instruction);
        // The address a block left to the dispatcher accesses, for statistics.
        let left_access = if jit.forms.is_some() && why == 1 {
            translate::access(opcode, instruction, &cpu.x, cpu.sp)
        } else {
            None
        };
        let next = execute(
            &mut jit.mem,
            opcode,
            instruction,
            current_pc,
            &mut cpu,
            vectors,
            memory,
        )?;
        if let Some(forms) = &mut jit.forms
            && let Some((address, _, _)) = left_access
        {
            let special = memory.special_load(address);
            *forms
                .left_pages
                .entry((address & !0xfff, special))
                .or_default() += 1;
        }
        if let Some(forms) = &mut jit.forms {
            let form = instruction & !0x3ff;
            let counts = if next.is_some() && why == 1 {
                &mut forms.left
            } else if next.is_some() {
                &mut forms.interpreted
            } else {
                &mut forms.full_loop
            };
            *counts.entry(form).or_default() += 1;
        }
        let Some(next) = next else {
            end = 4;
            break;
        };
        // A block that stopped before an instruction it could not run
        // continues after it in a block of its own.
        head = next != current_pc + 4 || resumed;
        resumed = false;
        jit.stats.why[why] += 1;
        cpu.pc = next;
        executed += 1;
        jit.stats.interpreted += 1;
    }
    jit.stats.ends[end] += 1;
    *registers = cpu.x;
    *sp = cpu.sp;
    *pc = cpu.pc;
    *flags = cpu.flags;
    Ok(executed)
}
