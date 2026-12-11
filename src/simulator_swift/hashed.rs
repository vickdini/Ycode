//! Dictionary: native hash table storage, metadata, literals, iteration, mutation, and
//! filtering, plus the helpers Foundation bridging builds on. Set supports native
//! construction from an Array and membership tests.
//!
//! Layouts follow the arm64 Swift 5 ABI (`stdlib/public/core/DictionaryStorage.swift`,
//! `HashTable.swift`, and `NativeDictionary.swift`):
//!
//! - `Dictionary<Key, Value>` is one pointer to a `__RawDictionaryStorage`: the heap
//!   header, `_count` at +16, `_capacity` +24, `_scale` (Int8) +32, `_reservedScale`
//!   +33, `_extra` (Int16) +34, `_age` (Int32) +36, `_seed` +40, `_rawKeys` +48 and
//!   `_rawValues` +56, then the occupied-bucket bitmap at +64, the keys, and the values.
//! - A table has 2^scale buckets and holds at most 3/4 of them. A key sits in bucket
//!   `key._rawHashValue(seed: _seed) & (buckets - 1)` or the next free one (linear
//!   probing). The seed is the scale, as with deterministic hashing, and hashes go
//!   through `abi::Hasher`, so they match the guest's own Hashable witnesses.
//! - `__swiftEmptyDictionarySingleton` has scale 0 and the bitmap word `~1`: bucket 0
//!   is empty and the others are out of bounds.
//! - `Dictionary.Iterator` is 40 bytes. Compiled code releases word 0 when bit 63 is
//!   clear (the native case), so word 0 holds the storage reference; the host keeps its
//!   position in the other words (bitmap address, bucket mask, next bucket).
//! - The metadata for `Dictionary<Key, Value>` and its iterator is generic struct
//!   metadata with Key at +16 and Value at +24. Their descriptors declare two key
//!   arguments: the host finds the `Key: Hashable` conformance itself. `Set<Element>`
//!   is one storage pointer too, with Element at +16.
//!
//! Native Set storage shares the header and key fields, with the bitmap at +56.
//!
//! Keys must be `String`, `Int`, objects, or trivial enums. Mutation always builds a new table: a unique table's
//! entries move bitwise, a shared one's are copied with value witnesses. Released
//! storage frees its memory without destroying its elements, which leak.

use std::collections::HashMap;

mod native;
mod sets;

use super::casts::{self, Finish, Step};
use super::strings::string_hash;
use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

pub const DICTIONARY_ACCESSOR: &str = "_$sSDMa";
const DICTIONARY_DESCRIPTOR: &str = "_$sSDMn";
const ITERATOR_ACCESSOR: &str = "_$sSD8IteratorVMa";
const ITERATOR_DESCRIPTOR: &str = "_$sSD8IteratorVMn";
const KEYS_ACCESSOR: &str = "_$sSD4KeysVMa";
const KEYS_DESCRIPTOR: &str = "_$sSD4KeysVMn";
const KEYS_ITERATOR_ACCESSOR: &str = "_$sSD4KeysV8IteratorVMa";
const KEYS_ITERATOR_DESCRIPTOR: &str = "_$sSD4KeysV8IteratorVMn";
const KEYS_SEQUENCE_CONFORMANCE: &str = "_$sSD4KeysVyxq__GSTsMc";
const KEYS_WITNESS: &str = "_ycode$sSD4KeysVyxq__GSTsWP.unsupported";
const DICTIONARY_KEYS: &str = "_$sSD4keysSD4KeysVyxq__Gvg";
const VALUES_ACCESSOR: &str = "_$sSD6ValuesVMa";
const VALUES_DESCRIPTOR: &str = "_$sSD6ValuesVMn";
const VALUES_COLLECTION_CONFORMANCE: &str = "_$sSD6ValuesVyxq__GSlsMc";
const VALUES_SEQUENCE_CONFORMANCE: &str = "_$sSD6ValuesVyxq__GSTsMc";
const DICTIONARY_VALUES: &str = "_$sSD6valuesSD6ValuesVyxq__Gvg";
const KEYS_MAKE_ITERATOR: &str = "_$sSD4KeysV12makeIteratorAB0C0Vyxq___GyF";
const KEYS_ITERATOR_NEXT: &str = "_$sSD4KeysV8IteratorV4nextxSgyF";
const ARRAY_FROM_SEQUENCE: &str = "_$sSaySayxGqd__c7ElementQyd__RszSTRd__lufC";
const EMPTY_SINGLETON: &str = "__swiftEmptyDictionarySingleton";
pub const SET_ACCESSOR: &str = "_$sShMa";
const SET_DESCRIPTOR: &str = "_$sShMn";
const SET_EMPTY_SINGLETON: &str = "__swiftEmptySetSingleton";
const SET_FROM_SEQUENCE: &str = "_$sShyShyxGqd__nc7ElementQyd__RszSTRd__lufC";
const SET_CONTAINS: &str = "_$sSh8containsySbxF";
const LITERAL: &str = "_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfC";
const MAKE_ITERATOR: &str = "_$sSD12makeIteratorSD0B0Vyxq__GyF";
const ITERATOR_NEXT: &str = "_$sSD8IteratorV4nextx3key_q_5valuetSgyF";
const SUBSCRIPT_SET: &str = "_$sSDyq_Sgxcis";
const UNIQUE_KEYS_WITH_VALUES: &str =
    "_$sSD20uniqueKeysWithValuesSDyxq_Gqd__n_tcSTRd__x_q_t7ElementRtd__lufC";
const SUBSCRIPT_GET: &str = "_$sSDyq_Sgxcig";
const FILTER: &str = "_$sSD6filterySDyxq_GSbx3key_q_5valuet_tKXEKF";
const STORAGE_DESTROY: &str = "_ycode$ss18_DictionaryStorageCfD";
const COLLECTION_CONFORMANCE: &str = "_$sSDyxq_GSlsMc";
const SEQUENCE_CONFORMANCE: &str = "_$sSDyxq_GSTsMc";
const COLLECTION_WITNESS: &str = "_ycode$sSDyxq_GSlsWP.unsupported";
const SWIFT_RETAIN: &str = "_swift_retain";
const SWIFT_RELEASE: &str = "_swift_release";

const ITERATOR_WITNESSES: [&str; 8] = [
    "_ycode$sSD8IteratorVWV.initializeBufferWithCopyOfBuffer",
    "_ycode$sSD8IteratorVWV.destroy",
    "_ycode$sSD8IteratorVWV.initializeWithCopy",
    "_ycode$sSD8IteratorVWV.assignWithCopy",
    "_ycode$sSD8IteratorVWV.initializeWithTake",
    "_ycode$sSD8IteratorVWV.assignWithTake",
    "_ycode$sSD8IteratorVWV.getEnumTagSinglePayload",
    "_ycode$sSD8IteratorVWV.storeEnumTagSinglePayload",
];

/// `__RawDictionaryStorage` field offsets.
const COUNT: u64 = 16;
const CAPACITY: u64 = 24;
const SCALE: u64 = 32;
const SEED: u64 = 40;
const RAW_KEYS: u64 = 48;
const RAW_VALUES: u64 = 56;
const BITMAP: u64 = 64;
const SET_BITMAP: u64 = RAW_VALUES;
const ITERATOR_SIZE: u64 = 40;
/// Largest table the host builds: 2^20 buckets.
const MAX_SCALE: u32 = 20;

const KIND_STRUCT: u64 = 0x200;
/// Struct, unique, generic.
const GENERIC_STRUCT_FLAGS: u32 = 0x11 | 0x40 | 0x80;
/// Value witness table layout and flags.
const VWT_BYTES: usize = 88;
const VW_INIT_COPY: u64 = 2;
const VW_DESTROY: u64 = 1;
const VW_GET_TAG: u64 = 6;
const VW_STORE_TAG: u64 = 7;
const VW_ALIGN_MASK: u32 = 0xff;
const VW_NON_POD: u32 = 0x1_0000;
const VW_NON_INLINE: u32 = 0x2_0000;
const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;
/// Pointers below this are extra inhabitants (the null page, as for arrays).
const LEAST_VALID_POINTER: u64 = 0x1000;
/// `InlineRefCounts`: immortal objects have all low 32 bits set; bit 63 marks a side
/// table; the strong extra count is in bits 33–62.
const IMMORTAL_MASK: u64 = 0xffff_ffff;
const USE_SLOW_RC: u64 = 1 << 63;
const STRONG_SHIFT: u32 = 33;
const STRONG_MASK: u64 = 0x3fff_ffff;
const IMMORTAL_REFCOUNT: u64 = (2 << 33) | IMMORTAL_MASK | USE_SLOW_RC;

#[derive(Default)]
pub struct State {
    layout: Layout,
    /// `Dictionary<Key, Value>` metadata by (Key, Value).
    dictionaries: HashMap<(u64, u64), u64>,
    /// `Dictionary<Key, Value>.Iterator` metadata by (Key, Value).
    iterators: HashMap<(u64, u64), u64>,
    keys: HashMap<(u64, u64), u64>,
    values: HashMap<(u64, u64), u64>,
    key_iterators: HashMap<(u64, u64), u64>,
    /// `_NativeDictionary<Key, Value>` metadata by (Key, Value).
    natives: HashMap<(u64, u64), u64>,
    /// `Set<Element>` metadata by Element.
    sets: HashMap<u64, u64>,
    set_iterators: HashMap<u64, u64>,
    jobs: HashMap<u64, Job>,
    next_job: u64,
}

#[derive(Default, Clone, Copy)]
struct Layout {
    empty: u64,
    storage_metadata: u64,
    dictionary_vwt: u64,
    dictionary_descriptor: u64,
    iterator_vwt: u64,
    iterator_descriptor: u64,
    keys_descriptor: u64,
    keys_iterator_descriptor: u64,
    native_descriptor: u64,
    set_descriptor: u64,
    set_iterator_descriptor: u64,
    empty_set: u64,
    retain: u64,
    release: u64,
    collection_conformance: u64,
    collection_table: u64,
    sequence_conformance: u64,
    sequence_table: u64,
    values_descriptor: u64,
    values_collection_table: u64,
    values_sequence_table: u64,
}

/// A handler waiting for a guest call.
enum Job {
    /// `subscript(key:).set`, waiting for the new value's Optional tag.
    Update(Update),
    /// `filter(_:)`, waiting for the predicate's answer about `buckets[next - 1]`.
    Filter(Filter),
}

struct Update {
    new_value: u64,
    key: u64,
    key_type: Element,
    value_type: Element,
    target: u64,
}

struct Filter {
    function: u64,
    context: u64,
    storage: u64,
    key_type: Element,
    value_type: Element,
    buckets: Vec<u64>,
    next: usize,
    kept: Vec<u64>,
    saved_self: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data
        .existing(super::strings::SWIFT_MODULE)
        .unwrap_or_else(|| data.symbol(super::strings::SWIFT_MODULE, 16));

    // Placeholder class metadata for every table: destroy, value witnesses, then the
    // class fields Swift's runtime reads.
    let block = data.anonymous(16 + 80);
    let storage_metadata = block + 16;
    let destroy = data.stub(STORAGE_DESTROY);
    data.set_u64(block, destroy);
    if let Some(vwt) = data.existing("_$sBoWV") {
        data.set_u64(block + 8, vwt);
    }
    data.set_u64(storage_metadata + 32, 2); // Swift class bit
    data.set_u32(storage_metadata + 48, BITMAP as u32); // instance size
    data.set_bytes(storage_metadata + 52, &15_u16.to_le_bytes());
    data.set_u32(storage_metadata + 56, 96);
    data.set_u32(storage_metadata + 60, 16);

    let empty = data.symbol(EMPTY_SINGLETON, BITMAP as usize + 8);
    data.set_u64(empty, storage_metadata);
    data.set_u64(empty + 8, IMMORTAL_REFCOUNT);
    // Non-null placeholder key and value pointers, as in the runtime's singleton.
    data.set_u64(empty + RAW_KEYS, 1);
    data.set_u64(empty + RAW_VALUES, 1);
    data.set_u64(empty + BITMAP, !1);

    let empty_set = data.symbol(SET_EMPTY_SINGLETON, SET_BITMAP as usize + 8);
    data.set_u64(empty_set, storage_metadata);
    data.set_u64(empty_set + 8, IMMORTAL_REFCOUNT);
    data.set_u64(empty_set + RAW_KEYS, 1);
    data.set_u64(empty_set + SET_BITMAP, !1);

    let dictionary_descriptor = generic_descriptor(
        data,
        DICTIONARY_DESCRIPTOR,
        module,
        b"Dictionary",
        DICTIONARY_ACCESSOR,
        2,
    );
    let iterator_descriptor = generic_descriptor(
        data,
        ITERATOR_DESCRIPTOR,
        dictionary_descriptor,
        b"Iterator",
        ITERATOR_ACCESSOR,
        2,
    );
    let keys_descriptor = generic_descriptor(
        data,
        KEYS_DESCRIPTOR,
        dictionary_descriptor,
        b"Keys",
        KEYS_ACCESSOR,
        2,
    );
    let keys_iterator_descriptor = generic_descriptor(
        data,
        KEYS_ITERATOR_DESCRIPTOR,
        keys_descriptor,
        b"Iterator",
        KEYS_ITERATOR_ACCESSOR,
        2,
    );
    let sequence = data
        .existing("_$sSTMp")
        .expect("collections installs Sequence first");
    let slots = super::collections::SEQUENCE_WITNESS_SLOTS;
    let keys_table = data.anonymous(8 * (slots as usize + 1));
    let unsupported = data.stub(KEYS_WITNESS);
    for slot in 1..=slots {
        data.set_u64(keys_table + 8 * slot, unsupported);
    }
    super::collections::conformance(
        data,
        KEYS_SEQUENCE_CONFORMANCE,
        sequence,
        keys_descriptor,
        keys_table,
    );
    // Dictionary: Collection and Sequence, for generic code such as the
    // `map` Swift emits into clients; the tables only reach host functions.
    let collection = data
        .existing("_$sSlMp")
        .expect("collections installs Collection first");
    let collection_slots = super::collections::COLLECTION_WITNESS_SLOTS;
    let collection_table = data.anonymous(8 * (collection_slots as usize + 1));
    let sequence_table = data.anonymous(8 * (slots as usize + 1));
    let unsupported = data.stub(COLLECTION_WITNESS);
    for slot in 1..=collection_slots {
        data.set_u64(collection_table + 8 * slot, unsupported);
    }
    for slot in 1..=slots {
        data.set_u64(sequence_table + 8 * slot, unsupported);
    }
    let collection_conformance = super::collections::conformance(
        data,
        COLLECTION_CONFORMANCE,
        collection,
        dictionary_descriptor,
        collection_table,
    );
    let sequence_conformance = super::collections::conformance(
        data,
        SEQUENCE_CONFORMANCE,
        sequence,
        dictionary_descriptor,
        sequence_table,
    );
    // Collection's base conformance to Sequence, where `Element` is found.
    data.set_u64(collection_table + 8, sequence_table);
    // Dictionary.Values: Collection and Sequence, the same way, over the
    // dictionary's storage.
    let values_descriptor = generic_descriptor(
        data,
        VALUES_DESCRIPTOR,
        dictionary_descriptor,
        b"Values",
        VALUES_ACCESSOR,
        2,
    );
    let values_collection_table = data.anonymous(8 * (collection_slots as usize + 1));
    let values_sequence_table = data.anonymous(8 * (slots as usize + 1));
    for slot in 1..=collection_slots {
        data.set_u64(values_collection_table + 8 * slot, unsupported);
    }
    for slot in 1..=slots {
        data.set_u64(values_sequence_table + 8 * slot, unsupported);
    }
    super::collections::conformance(
        data,
        VALUES_COLLECTION_CONFORMANCE,
        collection,
        values_descriptor,
        values_collection_table,
    );
    super::collections::conformance(
        data,
        VALUES_SEQUENCE_CONFORMANCE,
        sequence,
        values_descriptor,
        values_sequence_table,
    );
    data.set_u64(values_collection_table + 8, values_sequence_table);
    let set_descriptor = generic_descriptor(data, SET_DESCRIPTOR, module, b"Set", SET_ACCESSOR, 1);
    let native_descriptor = native::install(data, dictionary_descriptor);
    let set_iterator_descriptor = sets::install(data, set_descriptor);

    let iterator_vwt = data.anonymous(VWT_BYTES);
    for (index, name) in ITERATOR_WITNESSES.into_iter().enumerate() {
        let stub = data.stub(name);
        data.set_u64(iterator_vwt + 8 * index as u64, stub);
    }
    data.set_u64(iterator_vwt + 64, ITERATOR_SIZE);
    data.set_u64(iterator_vwt + 72, ITERATOR_SIZE);
    data.set_u32(iterator_vwt + 80, 7 | VW_NON_POD | VW_NON_INLINE);
    data.set_u32(iterator_vwt + 84, POINTER_EXTRA_INHABITANTS);

    state.hashed.layout = Layout {
        empty,
        storage_metadata,
        dictionary_vwt: super::collections::array_value_witnesses(data),
        dictionary_descriptor,
        iterator_vwt,
        iterator_descriptor,
        keys_descriptor,
        keys_iterator_descriptor,
        native_descriptor,
        set_descriptor,
        set_iterator_descriptor,
        empty_set,
        retain: data.stub(SWIFT_RETAIN),
        release: data.stub(SWIFT_RELEASE),
        collection_conformance,
        collection_table,
        sequence_conformance,
        sequence_table,
        values_descriptor,
        values_collection_table,
        values_sequence_table,
    };
}

/// A generic struct descriptor with `params` key arguments and one stored field.
fn generic_descriptor(
    data: &mut SwiftData,
    symbol: &'static str,
    parent: u64,
    name: &[u8],
    accessor: &'static str,
    params: u16,
) -> u64 {
    let descriptor = data.symbol(symbol, 48);
    data.set_u32(descriptor, GENERIC_STRUCT_FLAGS);
    data.set_relative(descriptor + 4, parent);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(accessor);
    data.set_relative(descriptor + 12, accessor);
    data.set_u32(descriptor + 20, 1); // NumFields
    // FieldOffsetVectorOffset, in words: after the kind, descriptor, and arguments.
    data.set_u32(descriptor + 24, 2 + u32::from(params));
    let cache = data.anonymous(16 * 8);
    data.set_relative(descriptor + 28, cache);
    // NumParams, NumRequirements 0, NumKeyArguments, Flags 0.
    data.set_u32(descriptor + 36, u32::from(params));
    data.set_u32(descriptor + 40, u32::from(params));
    data.set_bytes(descriptor + 44, &vec![0x80; usize::from(params)]);
    descriptor
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(result) = native::call(state, call) {
        return Some(result);
    }
    Some(match call.name {
        DICTIONARY_ACCESSOR | ITERATOR_ACCESSOR => {
            let iterator = call.name == ITERATOR_ACCESSOR;
            metadata(state, call.host, call.x[1], call.x[2], iterator).map(|metadata| {
                [call.x[0], call.x[1]] = [metadata, 0];
                Outcome::Return
            })
        }
        SET_ACCESSOR => set_metadata(state, call.host, call.x[1]).map(|metadata| {
            [call.x[0], call.x[1]] = [metadata, 0];
            Outcome::Return
        }),
        LITERAL
            if [
                super::strings::STRING_METADATA,
                super::strings::INT_METADATA,
            ]
            .iter()
            .any(|name| state.data_symbol(name) == Some(call.x[1]))
                || is_object_type(call.host, call.x[1]) =>
        {
            literal(state, call)
        }
        SUBSCRIPT_GET => lookup(state, call),
        UNIQUE_KEYS_WITH_VALUES => unique_keys_with_values(state, call),
        KEYS_ACCESSOR | KEYS_ITERATOR_ACCESSOR | VALUES_ACCESSOR => {
            let view = match call.name {
                KEYS_ACCESSOR => DictionaryKind::Keys,
                VALUES_ACCESSOR => DictionaryKind::Values,
                _ => DictionaryKind::KeyIterator,
            };
            dictionary_metadata(state, call.host, call.x[1], call.x[2], view).map(|metadata| {
                [call.x[0], call.x[1]] = [metadata, 0];
                Outcome::Return
            })
        }
        DICTIONARY_KEYS | DICTIONARY_VALUES => {
            let storage = call.x[0];
            let steps = vec![Step::call(state.hashed.layout.retain, vec![storage])];
            casts::run(&mut state.casts, call, steps, Finish::Value(storage))
        }
        KEYS_MAKE_ITERATOR => make_iterator(state, call),
        KEYS_ITERATOR_NEXT => next_key(state, call),
        ARRAY_FROM_SEQUENCE => super::collections::array_from_contiguous(state, call)
            .unwrap_or_else(|| array_from_keys(state, call)),
        KEYS_WITNESS => Err("Dictionary.Keys requires a native sequence operation.".into()),
        COLLECTION_WITNESS => Err(
            "Dictionary's Collection and Sequence witnesses are only available through host functions."
                .into(),
        ),
        SET_FROM_SEQUENCE => set_from_array(state, call),
        SET_CONTAINS => set_contains(state, call),
        name if sets::NAMES.contains(&name) => sets::call(state, call),
        MAKE_ITERATOR => make_iterator(state, call),
        ITERATOR_NEXT => next(state, call),
        SUBSCRIPT_SET => update(state, call),
        FILTER => filter(state, call),
        STORAGE_DESTROY => call.host.free(call.x[0]).map(|()| Outcome::Return),
        name if ITERATOR_WITNESSES.contains(&name) => iterator_witness(state, call),
        _ => return None,
    })
}

// MARK: - Metadata

/// `Dictionary<Key, Value>` metadata, or its `Iterator`'s, created once per pair.
pub fn metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    key: u64,
    value: u64,
    iterator: bool,
) -> Result<u64, String> {
    let kind = if iterator {
        DictionaryKind::Iterator
    } else {
        DictionaryKind::Dictionary
    };
    dictionary_metadata(state, host, key, value, kind)
}

enum DictionaryKind {
    Dictionary,
    Iterator,
    Keys,
    KeyIterator,
    Values,
    Native,
}

fn dictionary_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    key: u64,
    value: u64,
    kind: DictionaryKind,
) -> Result<u64, String> {
    if key == 0 || value == 0 {
        return Err("Dictionary metadata requested for a null type.".into());
    }
    let hashed = &mut state.hashed;
    let layout = hashed.layout;
    let (cache, vwt, descriptor) = match kind {
        DictionaryKind::Dictionary => (
            &mut hashed.dictionaries,
            layout.dictionary_vwt,
            layout.dictionary_descriptor,
        ),
        DictionaryKind::Iterator => (
            &mut hashed.iterators,
            layout.iterator_vwt,
            layout.iterator_descriptor,
        ),
        DictionaryKind::Keys => (
            &mut hashed.keys,
            layout.dictionary_vwt,
            layout.keys_descriptor,
        ),
        DictionaryKind::Values => (
            &mut hashed.values,
            layout.dictionary_vwt,
            layout.values_descriptor,
        ),
        DictionaryKind::KeyIterator => (
            &mut hashed.key_iterators,
            layout.iterator_vwt,
            layout.keys_iterator_descriptor,
        ),
        DictionaryKind::Native => (
            &mut hashed.natives,
            layout.dictionary_vwt,
            layout.native_descriptor,
        ),
    };
    if let Some(&metadata) = cache.get(&(key, value)) {
        return Ok(metadata);
    }
    let block = host.alloc(48)?;
    let metadata = block + 8;
    host.write_u64(block, vwt)?;
    host.write_u64(metadata, KIND_STRUCT)?;
    host.write_u64(metadata + 8, descriptor)?;
    host.write_u64(metadata + 16, key)?;
    host.write_u64(metadata + 24, value)?;
    // Field offset vector: the single stored field at offset 0.
    host.write(metadata + 32, &0_u32.to_le_bytes())?;
    cache.insert((key, value), metadata);
    Ok(metadata)
}

/// `Set<Element>` metadata, created once per element type.
pub fn set_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    element: u64,
) -> Result<u64, String> {
    if element == 0 {
        return Err("Set metadata requested for a null element type.".into());
    }
    let hashed = &mut state.hashed;
    if let Some(&metadata) = hashed.sets.get(&element) {
        return Ok(metadata);
    }
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, hashed.layout.dictionary_vwt)?;
    host.write_u64(metadata, KIND_STRUCT)?;
    host.write_u64(metadata + 8, hashed.layout.set_descriptor)?;
    host.write_u64(metadata + 16, element)?;
    host.write(metadata + 24, &0_u32.to_le_bytes())?;
    hashed.sets.insert(element, metadata);
    Ok(metadata)
}

/// The (Key, Value) metadata of `Dictionary<Key, Value>` metadata, or `None` for other
/// types.
pub fn dictionary_types(
    state: &SwiftState,
    host: &dyn SwiftHost,
    metadata: u64,
) -> Result<Option<(u64, u64)>, String> {
    if host.read_u64(metadata)? != KIND_STRUCT
        || host.read_u64(metadata + 8)? != state.hashed.layout.dictionary_descriptor
    {
        return Ok(None);
    }
    Ok(Some((
        host.read_u64(metadata + 16)?,
        host.read_u64(metadata + 24)?,
    )))
}

// MARK: - Collection

/// Whether `table` is Dictionary's `Collection` or `Sequence` witness table.
/// Generic code sees its indices as bucket offsets (`Int`): the start index
/// is the first occupied bucket and the end index the bucket count.
pub(super) fn is_collection(state: &SwiftState, host: &dyn SwiftHost, table: u64) -> Result<bool, String> {
    let layout = &state.hashed.layout;
    if table == 0 {
        return Ok(false);
    }
    if table == layout.collection_table || table == layout.sequence_table {
        return Ok(true);
    }
    let conformance = host.read_u64(table)?;
    Ok(conformance != 0
        && (conformance == layout.collection_conformance
            || conformance == layout.sequence_conformance)
        || is_values(state, table))
}

/// Whether `table` is `Dictionary.Values`' `Collection` or `Sequence` table,
/// whose indices are the dictionary's and whose elements are its values.
pub(super) fn is_values(state: &SwiftState, table: u64) -> bool {
    let layout = &state.hashed.layout;
    table != 0 && (table == layout.values_collection_table || table == layout.values_sequence_table)
}

/// The `Value` metadata of `Dictionary<Key, Value>.Values` metadata.
pub(super) fn values_element(host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    host.read_u64(metadata + 24)
}

/// The address of the value at `bucket` of the storage `Values` wraps.
pub(super) fn value_address(
    host: &dyn SwiftHost,
    metadata: u64,
    storage: u64,
    bucket: u64,
) -> Result<u64, String> {
    let value = Element::read(host, values_element(host, metadata)?)?;
    let table = Table::read(host, storage)?;
    if bucket >= table.buckets || !table.occupied(host, bucket)? {
        return Err(format!(
            "Fatal error: Attempting to access Dictionary elements using an invalid index (bucket {bucket})."
        ));
    }
    Ok(table.value(&value, bucket))
}

/// `Element`, `(key: Key, value: Value)`, of `Dictionary<Key, Value>` metadata.
pub(super) fn element_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    metadata: u64,
) -> Result<u64, String> {
    let (key, value) = dictionary_types(state, host, metadata)?
        .ok_or("Dictionary's Collection conformance was used with another type.")?;
    casts::tuple_metadata(&mut state.casts, host, &[key, value], Some(b"key value "))
}

pub(super) fn collection_count(host: &dyn SwiftHost, storage: u64) -> Result<u64, String> {
    Table::read(host, storage)?.count(host)
}

/// The first occupied bucket at or after `from`, or the bucket count.
pub(super) fn occupied_from(host: &dyn SwiftHost, storage: u64, from: u64) -> Result<u64, String> {
    let table = Table::read(host, storage)?;
    let mut bucket = from;
    while bucket < table.buckets && !table.occupied(host, bucket)? {
        bucket += 1;
    }
    Ok(bucket.min(table.buckets))
}

pub(super) fn end_index(host: &dyn SwiftHost, storage: u64) -> Result<u64, String> {
    Ok(Table::read(host, storage)?.buckets)
}

/// Lays the entry at `bucket` out as a `(key: Key, value: Value)` tuple in new
/// memory, without retaining it: the caller copies it out and then frees it.
pub(super) fn borrow_element(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    metadata: u64,
    storage: u64,
    bucket: u64,
) -> Result<u64, String> {
    let (key, value) = dictionary_types(state, host, metadata)?
        .ok_or("Dictionary's Collection conformance was used with another type.")?;
    let key = Element::read(host, key)?;
    let value = Element::read(host, value)?;
    let table = Table::read(host, storage)?;
    if bucket >= table.buckets || !table.occupied(host, bucket)? {
        return Err(format!(
            "Fatal error: Attempting to access Dictionary elements using an invalid index (bucket {bucket})."
        ));
    }
    let (value_offset, size, _) = pair_layout(&key, &value);
    let element = host.alloc(size.max(1) as usize)?;
    let key_bytes = read_bytes(host, table.key(&key, bucket), key.size)?;
    host.write(element, &key_bytes)?;
    let value_bytes = read_bytes(host, table.value(&value, bucket), value.size)?;
    host.write(element + value_offset, &value_bytes)?;
    Ok(element)
}

// MARK: - Element types

/// Layout of a key or value type from its value witness table.
#[derive(Clone, Copy, Debug)]
struct Element {
    metadata: u64,
    vwt: u64,
    size: u64,
    stride: u64,
    flags: u32,
    extra_inhabitants: u32,
}

impl Element {
    fn read(host: &dyn SwiftHost, metadata: u64) -> Result<Self, String> {
        if metadata == 0 {
            return Err("Dictionary element type metadata is null.".into());
        }
        let vwt = host.read_u64(metadata - 8)?;
        let word = |offset: u64| host.read_u64(vwt + offset);
        let flags_word = word(80)?;
        let element = Self {
            metadata,
            vwt,
            size: word(64)?,
            stride: word(72)?.max(1),
            flags: flags_word as u32,
            extra_inhabitants: (flags_word >> 32) as u32,
        };
        if element.size > 1 << 16 {
            return Err("Dictionary element type is too large.".into());
        }
        // Elements move between buckets bitwise. Swift types that aren't
        // bitwise takable hold weak references (`swift_unknownObjectWeak*` on
        // platforms with Objective-C), which Ycode keeps independent of their
        // address, so moving them bitwise is safe here; FirebaseCoreInternal's
        // `[String: WeakContainer<HeartbeatStorage>]` needs it. C++ types that
        // aren't bitwise movable can't be Swift dictionary elements.
        Ok(element)
    }

    fn witness(&self, host: &dyn SwiftHost, index: u64) -> Result<u64, String> {
        host.read_u64(self.vwt + 8 * index)
    }

    fn align_mask(&self) -> u64 {
        u64::from(self.flags & VW_ALIGN_MASK)
    }

    fn is_pod(&self) -> bool {
        self.flags & VW_NON_POD == 0
    }
}

/// Key types the host can hash and compare.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyKind {
    String,
    Int,
    /// A Core Foundation or Objective-C object, such as the `CFString` keys of a
    /// Security framework query (`[CFString: Any]`).
    Object,
    /// An `AnyHashable` holding one of the above, as in a bridged
    /// `[AnyHashable: Any]` such as `Notification.userInfo`: the metadata of
    /// `String` and `Int`. It hashes and compares as its base does.
    AnyHashable { string: u64, int: u64 },
    /// `String?`, as in Pigeon's `[String?: Any?]`: nil is two zero words.
    OptionalString,
    /// A trivial enum of this many bytes, such as a Pigeon enum with an `Int`
    /// raw value (`[KeyValueChangeKey: Any]`): equal cases have equal bytes.
    Trivial(u64),
}

/// Metadata kinds of object keys: foreign (Core Foundation) classes, Objective-C
/// class wrappers, and class metadata (any kind word above the enumerated kinds).
const KIND_ENUM: u64 = 0x201;
const KIND_OPTIONAL: u64 = 0x202;
const KIND_FOREIGN_CLASS: u64 = 0x203;
const KIND_OBJC_WRAPPER: u64 = 0x305;
const LAST_ENUMERATED_KIND: u64 = 0x7ff;

fn key_kind(state: &SwiftState, host: &dyn SwiftHost, key: &Element) -> Result<KeyKind, String> {
    if state.data_symbol(super::strings::STRING_METADATA) == Some(key.metadata) {
        Ok(KeyKind::String)
    } else if state.data_symbol(super::strings::INT_METADATA) == Some(key.metadata) {
        Ok(KeyKind::Int)
    } else if is_object_key(host, key.metadata) {
        Ok(KeyKind::Object)
    } else if state.data_symbol("_$ss11AnyHashableVN") == Some(key.metadata) {
        Ok(KeyKind::AnyHashable {
            string: state.data_symbol(super::strings::STRING_METADATA).unwrap_or(0),
            int: state.data_symbol(super::strings::INT_METADATA).unwrap_or(0),
        })
    } else if host.read_u64(key.metadata)? == KIND_OPTIONAL
        && state.data_symbol(super::strings::STRING_METADATA) == Some(host.read_u64(key.metadata + 16)?)
    {
        Ok(KeyKind::OptionalString)
    } else if host.read_u64(key.metadata)? == KIND_ENUM && key.is_pod() && key.size <= 8 {
        Ok(KeyKind::Trivial(key.size))
    } else {
        Err(format!(
            "Dictionary keys of the type with metadata {:#x} are unsupported; use String, Int, or an object.",
            key.metadata
        ))
    }
}

pub(super) fn is_object_type(host: &dyn SwiftHost, metadata: u64) -> bool {
    host.read_u64(metadata).is_ok_and(|kind| {
        matches!(kind, KIND_FOREIGN_CLASS | KIND_OBJC_WRAPPER) || kind > LAST_ENUMERATED_KIND
    })
}

/// Whether dictionary keys of a type are one object reference: a class, or an
/// imported `swift_newtype` struct around one, such as `UIApplication.LaunchOptionsKey`.
pub(super) fn is_object_key(host: &dyn SwiftHost, metadata: u64) -> bool {
    is_object_type(host, metadata)
        || super::casts::is_object_newtype(host, metadata).unwrap_or(false)
}

/// A key's identity: its UTF-8 bytes, its integer value, or, for object keys, the
/// text of a string object (which `CFEqual` compares) or else the object's address.
#[derive(Clone, PartialEq, Eq, Debug)]
enum KeyValue {
    String(Vec<u8>),
    Int(u64),
    ObjectText(Vec<u8>),
    Object(u64),
    Bytes(Vec<u8>),
}

fn read_key(host: &dyn SwiftHost, kind: KeyKind, address: u64) -> Result<KeyValue, String> {
    Ok(match kind {
        KeyKind::String => KeyValue::String(abi::read_string(
            host,
            [host.read_u64(address)?, host.read_u64(address + 8)?],
        )?),
        KeyKind::Int => KeyValue::Int(host.read_u64(address)?),
        KeyKind::OptionalString => {
            let words = [host.read_u64(address)?, host.read_u64(address + 8)?];
            if words == [0, 0] {
                KeyValue::Bytes(Vec::new())
            } else {
                KeyValue::String(abi::read_string(host, words)?)
            }
        }
        KeyKind::Trivial(size) => KeyValue::Bytes(read_bytes(host, address, size)?),
        KeyKind::Object => {
            let object = host.read_u64(address)?;
            match host.nsstring_bytes(object) {
                Ok(text) => KeyValue::ObjectText(text),
                Err(_) => KeyValue::Object(object),
            }
        }
        KeyKind::AnyHashable { string, int } => {
            // The base sits inline in the container's three-word buffer, its type
            // after it (see casts/stdlib.rs).
            let base = host.read_u64(address + 24)?;
            let kind = if base == string {
                KeyKind::String
            } else if base == int {
                KeyKind::Int
            } else if is_object_type(host, base) {
                KeyKind::Object
            } else {
                return Err(format!(
                    "AnyHashable dictionary keys holding the type with metadata {base:#x} are unsupported."
                ));
            };
            read_key(host, kind, address)?
        }
    })
}

/// `key._rawHashValue(seed:)`. Object keys hash their text or address; their tables
/// are only probed through host entry points, so the hash need not match `CFHash`.
fn hash(key: &KeyValue, seed: i64) -> u64 {
    (match key {
        KeyValue::String(bytes) | KeyValue::ObjectText(bytes) | KeyValue::Bytes(bytes) => {
            string_hash(seed, bytes)
        }
        KeyValue::Int(value) | KeyValue::Object(value) => abi::Hasher::hash_u64(seed, *value),
    }) as u64
}

/// Offset of the value in a `(key: Key, value: Value)` tuple, and the tuple's size and
/// stride.
fn pair_layout(key: &Element, value: &Element) -> (u64, u64, u64) {
    let mask = value.align_mask();
    let value_offset = (key.size + mask) & !mask;
    let size = value_offset + value.size;
    let align = key.align_mask().max(mask);
    (value_offset, size, ((size + align) & !align).max(1))
}

// MARK: - Tables

/// The host's view of one `__RawDictionaryStorage`.
#[derive(Clone, Copy, Debug)]
struct Table {
    storage: u64,
    buckets: u64,
    seed: i64,
    bitmap: u64,
    keys: u64,
    values: u64,
}

impl Table {
    fn read(host: &dyn SwiftHost, storage: u64) -> Result<Self, String> {
        Self::read_with_bitmap(host, storage, BITMAP)
    }

    fn read_with_bitmap(host: &dyn SwiftHost, storage: u64, bitmap: u64) -> Result<Self, String> {
        if storage < LEAST_VALID_POINTER || storage & (3 << 62) != 0 {
            return Err(format!(
                "Unsupported non-native Swift dictionary storage {storage:#x}."
            ));
        }
        let scale = host
            .read(storage + SCALE, 1)
            .ok_or_else(|| format!("Dictionary storage outside mapped memory at {storage:#x}."))?
            [0];
        if u32::from(scale) > MAX_SCALE {
            return Err(format!("Dictionary storage at {storage:#x} is corrupt."));
        }
        Ok(Self {
            storage,
            buckets: 1 << scale,
            seed: host.read_u64(storage + SEED)? as i64,
            bitmap: storage + bitmap,
            keys: host.read_u64(storage + RAW_KEYS)?,
            values: if bitmap == BITMAP {
                host.read_u64(storage + RAW_VALUES)?
            } else {
                0
            },
        })
    }

    fn count(&self, host: &dyn SwiftHost) -> Result<u64, String> {
        host.read_u64(self.storage + COUNT)
    }

    fn occupied(&self, host: &dyn SwiftHost, bucket: u64) -> Result<bool, String> {
        let word = host.read_u64(self.bitmap + 8 * (bucket / 64))?;
        Ok(word >> (bucket % 64) & 1 != 0)
    }

    /// Occupied buckets in iteration order.
    fn occupied_buckets(&self, host: &dyn SwiftHost) -> Result<Vec<u64>, String> {
        let mut buckets = Vec::new();
        for bucket in 0..self.buckets {
            if self.occupied(host, bucket)? {
                buckets.push(bucket);
            }
        }
        Ok(buckets)
    }

    fn key(&self, key: &Element, bucket: u64) -> u64 {
        self.keys + bucket * key.stride
    }

    fn value(&self, value: &Element, bucket: u64) -> u64 {
        self.values + bucket * value.stride
    }

    /// The bucket holding `wanted`, if any.
    fn find(
        &self,
        host: &dyn SwiftHost,
        kind: KeyKind,
        key: &Element,
        wanted: &KeyValue,
    ) -> Result<Option<u64>, String> {
        let mask = self.buckets - 1;
        let mut bucket = hash(wanted, self.seed) & mask;
        for _ in 0..self.buckets {
            if !self.occupied(host, bucket)? {
                return Ok(None);
            }
            if read_key(host, kind, self.key(key, bucket))? == *wanted {
                return Ok(Some(bucket));
            }
            bucket = (bucket + 1) & mask;
        }
        Ok(None)
    }

    /// Claims the free bucket for a key that is not in the table yet and bumps the
    /// count. The caller fills in the key and value.
    fn claim(&self, host: &mut dyn SwiftHost, wanted: &KeyValue) -> Result<u64, String> {
        let count = self.count(host)?;
        if count >= host.read_u64(self.storage + CAPACITY)? {
            return Err("Dictionary table is full.".into());
        }
        let mask = self.buckets - 1;
        let mut bucket = hash(wanted, self.seed) & mask;
        while self.occupied(host, bucket)? {
            bucket = (bucket + 1) & mask;
        }
        let word = self.bitmap + 8 * (bucket / 64);
        let bits = host.read_u64(word)?;
        host.write_u64(word, bits | 1 << (bucket % 64))?;
        host.write_u64(self.storage + COUNT, count + 1)?;
        Ok(bucket)
    }
}

/// `_HashTable.scale(forCapacity:)` with a maximum load factor of 3/4.
fn scale_for(capacity: u64) -> Result<u32, String> {
    let capacity = capacity.max(1);
    if capacity > 1 << MAX_SCALE {
        return Err("Swift hash table exceeds the size budget.".into());
    }
    let minimum = (capacity * 4).div_ceil(3).max(capacity + 1).max(2);
    let scale = 64 - (minimum - 1).leading_zeros();
    if scale > MAX_SCALE {
        return Err("Dictionary exceeds the size budget.".into());
    }
    Ok(scale)
}

/// Allocates an empty table that holds at least `capacity` entries.
fn alloc_table(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    key: &Element,
    value: &Element,
    capacity: u64,
) -> Result<Table, String> {
    alloc_hash_storage(state, host, key, Some(value), capacity)
}

fn alloc_hash_storage(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    key: &Element,
    value: Option<&Element>,
    capacity: u64,
) -> Result<Table, String> {
    let bitmap = if value.is_some() { BITMAP } else { SET_BITMAP };
    let scale = scale_for(capacity)?;
    let buckets = 1_u64 << scale;
    let words = buckets.div_ceil(64);
    let key_mask = key.align_mask();
    let keys_offset = (bitmap + 8 * words + key_mask) & !key_mask;
    let keys_end = keys_offset + key.stride * buckets;
    let size = value.map_or(keys_end, |value| {
        keys_end.next_multiple_of(value.align_mask() + 1) + value.stride * buckets
    });
    let storage = abi::alloc_object(host, state.hashed.layout.storage_metadata, size)?;
    host.write(
        storage + COUNT,
        &[0; (BITMAP - COUNT) as usize][..(bitmap - COUNT) as usize],
    )?;
    host.write(storage + bitmap, &vec![0; 8 * words as usize])?;
    host.write_u64(storage + CAPACITY, buckets * 3 / 4)?;
    host.write(storage + SCALE, &[scale as u8])?;
    host.write_u64(storage + SEED, u64::from(scale))?;
    host.write_u64(storage + RAW_KEYS, storage + keys_offset)?;
    if let Some(value) = value {
        let values_offset = keys_end.next_multiple_of(value.align_mask() + 1);
        host.write_u64(storage + RAW_VALUES, storage + values_offset)?;
    }
    Table::read_with_bitmap(host, storage, bitmap)
}

/// Whether compiled code may mutate `storage` in place: one strong reference and no
/// side table.
fn is_unique(host: &dyn SwiftHost, storage: u64) -> Result<bool, String> {
    let bits = host.read_u64(storage + 8)?;
    Ok(bits & IMMORTAL_MASK != IMMORTAL_MASK
        && bits & USE_SLOW_RC == 0
        && (bits >> STRONG_SHIFT) & STRONG_MASK == 0)
}

fn read_bytes(host: &dyn SwiftHost, address: u64, len: u64) -> Result<Vec<u8>, String> {
    // A zero-sized value (such as a single-case enum) may come with any address.
    if len == 0 {
        return Ok(Vec::new());
    }
    host.read(address, len as usize)
        .ok_or_else(|| format!("Dictionary element outside mapped memory at {address:#x}."))
}

/// Builds a `Dictionary` from owned key and value bytes, as Foundation bridging does.
/// Later duplicates replace earlier ones.
pub fn build(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    key_metadata: u64,
    value_metadata: u64,
    entries: &[(Vec<u8>, Vec<u8>)],
) -> Result<u64, String> {
    if entries.is_empty() {
        return Ok(state.hashed.layout.empty);
    }
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let kind = key_kind(state, &*host, &key)?;
    let table = alloc_table(state, host, &key, &value, entries.len() as u64)?;
    for (key_bytes, value_bytes) in entries {
        if key_bytes.len() as u64 != key.size || value_bytes.len() as u64 != value.size {
            return Err("Dictionary entry bytes do not match the element sizes.".into());
        }
        let scratch = host.alloc(key_bytes.len().max(1))?;
        host.write(scratch, key_bytes)?;
        let wanted = read_key(host, kind, scratch)?;
        host.free(scratch)?;
        let bucket = match table.find(host, kind, &key, &wanted)? {
            Some(bucket) => bucket,
            None => table.claim(host, &wanted)?,
        };
        host.write(table.key(&key, bucket), key_bytes)?;
        host.write(table.value(&value, bucket), value_bytes)?;
    }
    Ok(table.storage)
}

/// `Dictionary(uniqueKeysWithValues:)` from an Array of `(Key, Value)`: x0 the
/// owned array by address, x1 Key, x2 Value, x3 the sequence type, x4 `Key:
/// Hashable`, x5 its `Sequence` conformance. The entries move into the new
/// table, which takes over the array's references; its buffer leaks.
fn unique_keys_with_values(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [source, key_metadata, value_metadata, source_type] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    let host = &mut *call.host;
    let buffer = host.read_u64(source)?;
    let items = super::collections::array_items(state, host, source_type, buffer)
        .map_err(|error| format!("Dictionary(uniqueKeysWithValues:) needs an Array of pairs: {error}"))?;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let (value_offset, _, _) = pair_layout(&key, &value);
    let kind = key_kind(state, host, &key)?;
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(items.len());
    for item in items {
        let key_bytes = read_bytes(host, item, key.size)?;
        let wanted = read_key(host, kind, item)?;
        for (existing, _) in &entries {
            let scratch = host.alloc(existing.len().max(1))?;
            host.write(scratch, existing)?;
            let same = read_key(host, kind, scratch)? == wanted;
            host.free(scratch)?;
            if same {
                return Err("Fatal error: Duplicate values for key in Dictionary(uniqueKeysWithValues:).".into());
            }
        }
        entries.push((key_bytes, read_bytes(host, item + value_offset, value.size)?));
    }
    call.x[0] = build(state, host, key_metadata, value_metadata, &entries)?;
    Ok(Outcome::Return)
}

/// The key and value addresses of each entry, in iteration order.
pub fn entries(
    host: &dyn SwiftHost,
    storage: u64,
    key_metadata: u64,
    value_metadata: u64,
) -> Result<Vec<(u64, u64)>, String> {
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let table = Table::read(host, storage)?;
    Ok(table
        .occupied_buckets(host)?
        .into_iter()
        .map(|bucket| (table.key(&key, bucket), table.value(&value, bucket)))
        .collect())
}

/// Copies the entries of `source` at `buckets` into a new table with room for `extra`
/// more. Unique sources move their entries bitwise; shared ones get copy steps.
#[allow(clippy::too_many_arguments)]
fn rebuild(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    (key, value): (&Element, &Element),
    source: &Table,
    buckets: &[u64],
    extra: u64,
    unique: bool,
    steps: &mut Vec<Step>,
) -> Result<Table, String> {
    let kind = key_kind(state, &*host, key)?;
    let table = alloc_table(state, host, key, value, buckets.len() as u64 + extra)?;
    for &bucket in buckets {
        let key_address = source.key(key, bucket);
        let wanted = read_key(host, kind, key_address)?;
        let slot = table.claim(host, &wanted)?;
        // String and Int keys are bitwise copyable (see the strings module).
        let bytes = read_bytes(host, key_address, key.size)?;
        host.write(table.key(key, slot), &bytes)?;
        let (from, to) = (source.value(value, bucket), table.value(value, slot));
        if unique || value.is_pod() {
            let bytes = read_bytes(host, from, value.size)?;
            host.write(to, &bytes)?;
        } else {
            steps.push(Step::call(
                value.witness(host, VW_INIT_COPY)?,
                vec![to, from, value.metadata],
            ));
        }
    }
    Ok(table)
}

// MARK: - Functions

/// `Set.init<Source: Sequence>`: x0 points to the consumed source Array,
/// x1 is Element and x2 is Source metadata. Only native Arrays are supported.
fn set_from_array(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [source, metadata, array] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    if Some(host.read_u64(array + 8)?) != state.data_symbol(super::collections::ARRAY_DESCRIPTOR)
        || host.read_u64(array + 16)? != metadata
    {
        return Err("Swift Set initialization requires an Array of the same element type.".into());
    }
    let buffer = host.read_u64(source)?;
    let count = host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    let mut steps = Vec::new();
    let storage = if count == 0 {
        state.hashed.layout.empty_set
    } else {
        let element = Element::read(host, metadata)?;
        let start =
            (buffer + abi::ARRAY_ELEMENTS_OFFSET).next_multiple_of(element.align_mask() + 1);
        let sources: Vec<u64> = (0..count).map(|index| start + index * element.stride).collect();
        sets::build(state, host, &element, &sources, &mut steps)?
    };
    steps.push(Step::call(state.hashed.layout.release, vec![buffer]));
    casts::run(&mut state.casts, call, steps, Finish::Value(storage))
}

/// `Set.contains`: x0 points to Element, x1 is native storage, x2 is Element metadata.
fn set_contains(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, storage, metadata] = [call.x[0], call.x[1], call.x[2]];
    let element = Element::read(call.host, metadata)?;
    let kind = key_kind(state, &*call.host, &element)?;
    let table = Table::read_with_bitmap(call.host, storage, SET_BITMAP)?;
    let wanted = read_key(call.host, kind, value)?;
    call.x[0] = u64::from(table.find(call.host, kind, &element, &wanted)?.is_some());
    Ok(Outcome::Return)
}

/// `Dictionary(dictionaryLiteral:)`: x0 the `[(Key, Value)]` array (consumed), x1 Key,
/// x2 Value, x3 Key: Hashable. The pairs move into the table.
fn literal(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [array, key_metadata, value_metadata] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let (value_offset, _, stride) = pair_layout(&key, &value);
    let count = host.read_u64(array + abi::ARRAY_COUNT_OFFSET)?;
    if count > 1 << 20 {
        return Err("Dictionary literal exceeds the size budget.".into());
    }
    let align = key.align_mask().max(value.align_mask());
    let elements = (array + abi::ARRAY_ELEMENTS_OFFSET + align) & !align;
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count {
        let pair = elements + index * stride;
        entries.push((
            read_bytes(host, pair, key.size)?,
            read_bytes(host, pair + value_offset, value.size)?,
        ));
    }
    let kind = key_kind(state, &*host, &key)?;
    let mut seen = Vec::new();
    for (bytes, _) in &entries {
        let scratch = host.alloc(bytes.len().max(1))?;
        host.write(scratch, bytes)?;
        let wanted = read_key(host, kind, scratch)?;
        host.free(scratch)?;
        if seen.contains(&wanted) {
            return Err("Fatal error: Dictionary literal contains duplicate keys".into());
        }
        seen.push(wanted);
    }
    call.x[0] = build(state, host, key_metadata, value_metadata, &entries)?;
    Ok(Outcome::Return)
}

/// `Dictionary.makeIterator()`: x0 the dictionary (consumed), x1 Key, x2 Value, x8 the
/// iterator. The iterator takes over the storage reference.
fn make_iterator(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [storage, dest] = [call.x[0], call.x[8]];
    let table = Table::read(call.host, storage)?;
    let _ = state;
    for (index, word) in [storage, table.bitmap, table.buckets - 1, 0, 0]
        .into_iter()
        .enumerate()
    {
        call.host.write_u64(dest + 8 * index as u64, word)?;
    }
    Ok(Outcome::Return)
}

/// `Dictionary.Iterator.next()`: x20 the iterator, x0 its metadata, x8 the
/// `(key: Key, value: Value)?` result.
fn next(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [iterator, metadata, dest] = [call.x[20], call.x[0], call.x[8]];
    let host = &mut *call.host;
    let key = Element::read(host, host.read_u64(metadata + 16)?)?;
    let value = Element::read(host, host.read_u64(metadata + 24)?)?;
    let storage = host.read_u64(iterator)?;
    let table = Table::read(host, storage)?;
    let mut bucket = host.read_u64(iterator + 24)?;
    while bucket < table.buckets && !table.occupied(host, bucket)? {
        bucket += 1;
    }
    let (value_offset, size, _) = pair_layout(&key, &value);
    let mut steps = Vec::new();
    if bucket < table.buckets {
        host.write_u64(iterator + 24, bucket + 1)?;
        for (element, from, to) in [
            (&key, table.key(&key, bucket), dest),
            (&value, table.value(&value, bucket), dest + value_offset),
        ] {
            if element.is_pod() {
                let bytes = read_bytes(host, from, element.size)?;
                host.write(to, &bytes)?;
            } else {
                steps.push(Step::call(
                    element.witness(host, VW_INIT_COPY)?,
                    vec![to, from, element.metadata],
                ));
            }
        }
        if key.extra_inhabitants == 0 && value.extra_inhabitants == 0 {
            host.write(dest + size, &[0])?;
        }
    } else {
        host.write_u64(iterator + 24, table.buckets)?;
        // `none`: the tuple's extra inhabitants come from the first element with the
        // most, otherwise a tag byte follows the payload.
        if key.extra_inhabitants == 0 && value.extra_inhabitants == 0 {
            host.write(dest + size, &[1])?;
        } else {
            let (element, at) = if key.extra_inhabitants >= value.extra_inhabitants {
                (&key, dest)
            } else {
                (&value, dest + value_offset)
            };
            steps.push(Step::call(
                element.witness(host, VW_STORE_TAG)?,
                vec![at, 1, 1, element.metadata],
            ));
        }
    }
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}

/// `Dictionary.Keys.Iterator.next()` uses the same cursor layout as the
/// dictionary iterator and returns an optional Key without the associated Value.
fn next_key(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    next_member(state, call, BITMAP)
}

/// The next key of a dictionary or member of a set (whose bitmap is at `bitmap`)
/// from an iterator at x20 whose metadata (x0) has the element type first; x8 the
/// `Element?` result.
fn next_member(state: &mut SwiftState, call: &mut SwiftCall<'_>, bitmap: u64) -> Result<Outcome, String> {
    let [iterator, metadata, dest] = [call.x[20], call.x[0], call.x[8]];
    let host = &mut *call.host;
    let key = Element::read(host, host.read_u64(metadata + 16)?)?;
    let table = Table::read_with_bitmap(host, host.read_u64(iterator)?, bitmap)?;
    let mut bucket = host.read_u64(iterator + 24)?;
    while bucket < table.buckets && !table.occupied(host, bucket)? {
        bucket += 1;
    }
    let mut steps = Vec::new();
    if bucket < table.buckets {
        host.write_u64(iterator + 24, bucket + 1)?;
        let source = table.key(&key, bucket);
        if key.is_pod() {
            let bytes = read_bytes(host, source, key.size)?;
            host.write(dest, &bytes)?;
        } else {
            steps.push(Step::call(
                key.witness(host, VW_INIT_COPY)?,
                vec![dest, source, key.metadata],
            ));
        }
        if key.extra_inhabitants == 0 {
            host.write(dest + key.size, &[0])?;
        }
    } else {
        host.write_u64(iterator + 24, table.buckets)?;
        if key.extra_inhabitants == 0 {
            host.write(dest + key.size, &[1])?;
        } else {
            steps.push(Step::call(
                key.witness(host, VW_STORE_TAG)?,
                vec![dest, 1, 1, key.metadata],
            ));
        }
    }
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}

/// `Array.init<Source: Sequence>` for a native Dictionary.Keys source.
fn array_from_keys(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [source, element, source_type] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    if host.read_u64(source_type + 8)? != state.hashed.layout.keys_descriptor
        || host.read_u64(source_type + 16)? != element
    {
        let descriptor = host.read_u64(source_type + 8).unwrap_or(0);
        let name = host
            .read(descriptor + 8, 4)
            .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap()))
            .and_then(|offset| host.read_c_string((descriptor + 8).wrapping_add_signed(offset.into())).ok())
            .unwrap_or_default();
        return Err(format!(
            "This Swift Array initializer requires Dictionary.Keys, not {} (kind {:#x}).",
            String::from_utf8_lossy(&name),
            host.read_u64(source_type).unwrap_or(0)
        ));
    }
    let storage = host.read_u64(source)?;
    let table = Table::read(host, storage)?;
    let key = Element::read(host, element)?;
    let buckets = table.occupied_buckets(host)?;
    let buffer = if buckets.is_empty() {
        state
            .data_symbol(super::collections::EMPTY_ARRAY_STORAGE)
            .ok_or("Missing empty Swift Array storage.")?
    } else {
        let offset = abi::ARRAY_ELEMENTS_OFFSET.next_multiple_of(key.align_mask() + 1);
        let size = offset + key.stride * buckets.len() as u64;
        let buffer = abi::alloc_object(
            host,
            super::collections::native_storage_metadata(state),
            size,
        )?;
        host.write_u64(buffer + abi::ARRAY_COUNT_OFFSET, buckets.len() as u64)?;
        host.write_u64(
            buffer + abi::ARRAY_CAPACITY_OFFSET,
            (buckets.len() as u64) << 1,
        )?;
        buffer
    };
    let mut steps = Vec::new();
    let start = (buffer + abi::ARRAY_ELEMENTS_OFFSET).next_multiple_of(key.align_mask() + 1);
    for (index, bucket) in buckets.into_iter().enumerate() {
        let src = table.key(&key, bucket);
        let dest = start + index as u64 * key.stride;
        if key.is_pod() {
            let bytes = read_bytes(host, src, key.size)?;
            host.write(dest, &bytes)?;
        } else {
            steps.push(Step::call(
                key.witness(host, VW_INIT_COPY)?,
                vec![dest, src, key.metadata],
            ));
        }
    }
    steps.push(Step::call(state.hashed.layout.release, vec![storage]));
    casts::run(&mut state.casts, call, steps, Finish::Value(buffer))
}

/// `subscript(key:).set`: x0 the new `Value?` and x1 the key (both consumed), x2 the
/// `Dictionary<Key, Value>` metadata, x20 the inout dictionary. nil removes the key.
/// `subscript(_:) -> Value?` getter: x0 the key's address, x1 the dictionary, x2 Key,
/// x3 Value, x4 `Key: Hashable`, and x8 the `Optional<Value>` result. A found value
/// is copied with its witness, then the optional's tag is stored.
fn lookup(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [key_address, storage, key_metadata, value_metadata] =
        [call.x[0], call.x[1], call.x[2], call.x[3]];
    let result = call.x[8];
    let host = &*call.host;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let kind = key_kind(state, host, &key)?;
    let table = Table::read(host, storage)?;
    let wanted = read_key(host, kind, key_address)?;
    let found = table.find(host, kind, &key, &wanted)?;
    let mut steps = Vec::new();
    if let Some(bucket) = found {
        steps.push(Step::call(
            value.witness(host, VW_INIT_COPY)?,
            vec![result, table.value(&value, bucket), value_metadata],
        ));
    }
    let case = u64::from(found.is_none());
    if value.extra_inhabitants == 0 {
        steps.push(Step::Write {
            address: result + value.size,
            byte: case as u8,
        });
    } else {
        steps.push(Step::call(
            value.witness(host, VW_STORE_TAG)?,
            vec![result, case, 1, value_metadata],
        ));
    }
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}

fn update(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [new_value, key_address, metadata, target] = [call.x[0], call.x[1], call.x[2], call.x[20]];
    let host = &mut *call.host;
    let key_metadata = host.read_u64(metadata + 16)?;
    let value_metadata = host.read_u64(metadata + 24)?;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let job = Update {
        new_value,
        key: key_address,
        key_type: key,
        value_type: value,
        target,
    };
    if value.extra_inhabitants == 0 {
        let none = host
            .read(new_value + value.size, 1)
            .ok_or("Dictionary update value outside mapped memory.")?[0]
            != 0;
        return finish_update(state, call, job, none);
    }
    let get_tag = value.witness(host, VW_GET_TAG)?;
    let id = add_job(state, Job::Update(job));
    Ok(Outcome::Call {
        target: get_tag,
        args: vec![new_value, 1, value_metadata],
        context: None,
        resume: update_tagged,
        data: vec![id],
    })
}

fn add_job(state: &mut SwiftState, job: Job) -> u64 {
    state.hashed.next_job += 1;
    let id = state.hashed.next_job;
    state.hashed.jobs.insert(id, job);
    id
}

fn take_job(state: &mut SwiftState, id: u64) -> Result<Job, String> {
    state
        .hashed
        .jobs
        .remove(&id)
        .ok_or_else(|| "Missing Dictionary continuation.".into())
}

fn update_tagged(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let Job::Update(job) = take_job(state, data[0])? else {
        return Err("Corrupt Dictionary update continuation.".into());
    };
    let none = call.x[0] & 0xffff_ffff != 0;
    finish_update(state, call, job, none)
}

/// Builds the updated table and stores it in the dictionary.
fn finish_update(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    job: Update,
    none: bool,
) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let (key, value) = (&job.key_type, &job.value_type);
    let kind = key_kind(state, &*host, key)?;
    let storage = host.read_u64(job.target)?;
    let table = Table::read(host, storage)?;
    let unique = storage != state.hashed.layout.empty && is_unique(host, storage)?;
    let wanted = read_key(host, kind, job.key)?;
    let existing = table.find(host, kind, key, &wanted)?;
    let mut keep = table.occupied_buckets(host)?;
    keep.retain(|&bucket| Some(bucket) != existing);
    let mut steps = Vec::new();
    let updated = rebuild(
        state,
        host,
        (key, value),
        &table,
        &keep,
        u64::from(!none),
        unique,
        &mut steps,
    )?;
    if !none {
        let slot = updated.claim(host, &wanted)?;
        let bytes = read_bytes(host, job.key, key.size)?;
        host.write(updated.key(key, slot), &bytes)?;
        let bytes = read_bytes(host, job.new_value, value.size)?;
        host.write(updated.value(value, slot), &bytes)?;
    }
    if unique {
        // The old table's entries moved; destroy the replaced or removed value.
        if let Some(bucket) = existing
            && !value.is_pod()
        {
            steps.push(Step::call(
                value.witness(host, VW_DESTROY)?,
                vec![table.value(value, bucket), value.metadata],
            ));
        }
        steps.push(Step::call(state.hashed.layout.release, vec![storage]));
    } else if storage != state.hashed.layout.empty {
        steps.push(Step::call(state.hashed.layout.release, vec![storage]));
    }
    host.write_u64(job.target, updated.storage)?;
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}

/// `filter(_:)`: x0/x1 the predicate and its context, x2 the dictionary, x3 Key,
/// x4 Value, x5 Key: Hashable. The predicate takes the key and value by address in
/// x0 and x1 and may throw through x21. Returns the new dictionary in x0.
fn filter(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [function, context, storage, key_metadata, value_metadata] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let host = &*call.host;
    let table = Table::read(host, storage)?;
    let job = Filter {
        function,
        context,
        storage,
        key_type: Element::read(host, key_metadata)?,
        value_type: Element::read(host, value_metadata)?,
        buckets: table.occupied_buckets(host)?,
        next: 0,
        kept: Vec::new(),
        saved_self: call.x[20],
    };
    filter_next(state, call, job)
}

fn filter_next(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    mut job: Filter,
) -> Result<Outcome, String> {
    let table = Table::read(call.host, job.storage)?;
    if let Some(&bucket) = job.buckets.get(job.next) {
        job.next += 1;
        let args = vec![
            table.key(&job.key_type, bucket),
            table.value(&job.value_type, bucket),
        ];
        let (target, context) = (job.function, job.context);
        let id = add_job(state, Job::Filter(job));
        // Callers clear the error register before a throwing call.
        call.x[21] = 0;
        return Ok(Outcome::Call {
            target,
            args,
            context: Some(context),
            resume: filter_answered,
            data: vec![id],
        });
    }
    call.x[20] = job.saved_self;
    let mut steps = Vec::new();
    let kept = rebuild(
        state,
        call.host,
        (&job.key_type, &job.value_type),
        &table,
        &job.kept,
        0,
        false,
        &mut steps,
    )?;
    casts::run(&mut state.casts, call, steps, Finish::Value(kept.storage))
}

fn filter_answered(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let Job::Filter(mut job) = take_job(state, data[0])? else {
        return Err("Corrupt Dictionary filter continuation.".into());
    };
    if call.x[21] != 0 {
        // Rethrow the predicate's error.
        call.x[20] = job.saved_self;
        call.x[0] = 0;
        return Ok(Outcome::Return);
    }
    if call.x[0] & 1 != 0 {
        job.kept.push(job.buckets[job.next - 1]);
    }
    filter_next(state, call, job)
}

// MARK: - Iterator value witnesses

/// Value witnesses of `Dictionary.Iterator`: word 0 is a strong storage reference and
/// the rest is plain data.
fn iterator_witness(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let index = ITERATOR_WITNESSES
        .iter()
        .position(|name| *name == call.name)
        .ok_or("Unknown Dictionary.Iterator witness.")?;
    let [dest, src] = [call.x[0], call.x[1]];
    let layout = state.hashed.layout;
    let host = &mut *call.host;
    let mut steps = Vec::new();
    match index {
        0 => {
            return Err(
                "Dictionary.Iterator does not fit an existential buffer; boxing it is unsupported."
                    .into(),
            );
        }
        // destroy
        1 => steps.push(Step::call(layout.release, vec![host.read_u64(dest)?])),
        // initializeWithCopy, assignWithCopy, initializeWithTake, assignWithTake
        2..=5 => {
            if index == 3 || index == 5 {
                steps.push(Step::call(layout.release, vec![host.read_u64(dest)?]));
            }
            if index <= 3 {
                steps.push(Step::call(layout.retain, vec![host.read_u64(src)?]));
            }
            let bytes = read_bytes(host, src, ITERATOR_SIZE)?;
            host.write(dest, &bytes)?;
        }
        // getEnumTagSinglePayload(value, emptyCases)
        6 => {
            let word = host.read_u64(dest)?;
            call.x[0] = if word < LEAST_VALID_POINTER {
                word + 1
            } else {
                0
            };
            return Ok(Outcome::Return);
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases)
        _ => {
            let case = src & 0xffff_ffff;
            if case != 0 {
                host.write_u64(dest, case - 1)?;
            }
            return Ok(Outcome::Return);
        }
    }
    casts::run(&mut state.casts, call, steps, Finish::Value(dest))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    struct Fixture {
        state: SwiftState,
        host: TestHost,
        string: u64,
        int: u64,
        any: u64,
    }

    fn fixture() -> Fixture {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        let string = state.data_symbol("_$sSSN").unwrap();
        let int = state.data_symbol("_$sSiN").unwrap();
        // `$sypN` is full metadata; the address point follows the witness table.
        let any = state.data_symbol("_$sypN").unwrap() + 8;
        Fixture {
            state,
            host,
            string,
            int,
            any,
        }
    }

    fn no_guest(target: u64, _: &mut [u64; 32], _: &mut TestHost) {
        panic!("Unexpected guest call to {target:#x}.");
    }

    impl Fixture {
        fn run(
            &mut self,
            name: &str,
            args: &[u64],
            respond: &mut dyn FnMut(u64, &mut [u64; 32], &mut TestHost),
        ) -> Result<[u64; 32], String> {
            let mut x = [0; 32];
            x[..args.len()].copy_from_slice(args);
            run_guest(&mut self.state, &mut self.host, name, &mut x, respond).map(|()| x)
        }

        fn words(&mut self, words: &[u64]) -> u64 {
            let address = self.host.alloc(8 * words.len().max(1)).unwrap();
            for (index, &word) in words.iter().enumerate() {
                self.host
                    .write_u64(address + 8 * index as u64, word)
                    .unwrap();
            }
            address
        }

        fn string(&mut self, text: &str) -> [u64; 2] {
            abi::make_string(&mut self.host, text.as_bytes()).unwrap()
        }

        fn metadata(&mut self, accessor: &str, key: u64, value: u64) -> u64 {
            self.run(accessor, &[0, key, value], &mut no_guest).unwrap()[0]
        }

        /// A `[String: Int]` from a dictionary literal.
        fn literal(&mut self, entries: &[(&str, i64)]) -> Result<u64, String> {
            let mut bytes = Vec::new();
            for &(key, value) in entries {
                for word in self.string(key) {
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            let array =
                abi::alloc_array(&mut self.host, 0, 24, entries.len() as u64, &bytes).unwrap();
            let (string, int) = (self.string, self.int);
            self.run(LITERAL, &[array, string, int, 0], &mut no_guest)
                .map(|x| x[0])
        }

        /// The entries of a `[String: Int]`, sorted by key.
        fn contents(&self, storage: u64) -> Vec<(String, i64)> {
            let mut pairs: Vec<_> = entries(&self.host, storage, self.string, self.int)
                .unwrap()
                .into_iter()
                .map(|(key, value)| {
                    let words = [
                        self.host.read_u64(key).unwrap(),
                        self.host.read_u64(key + 8).unwrap(),
                    ];
                    let key = abi::read_string(&self.host, words).unwrap();
                    (
                        String::from_utf8(key).unwrap(),
                        self.host.read_u64(value).unwrap() as i64,
                    )
                })
                .collect();
            pairs.sort();
            pairs
        }

        fn count(&self, storage: u64) -> u64 {
            self.host.read_u64(storage + COUNT).unwrap()
        }

        /// `dictionary[key] = value` on the dictionary stored at `target`.
        fn set(&mut self, target: u64, key: &str, value: Option<i64>) -> Result<(), String> {
            let words = self.string(key);
            let key = self.words(&words);
            // Optional<Int>: the payload, then a tag byte that is 1 for nil.
            let value = self.words(&[value.unwrap_or(0) as u64, u64::from(value.is_none())]);
            let (string, int) = (self.string, self.int);
            let metadata = self.metadata(DICTIONARY_ACCESSOR, string, int);
            let mut x = [0; 32];
            x[..3].copy_from_slice(&[value, key, metadata]);
            x[20] = target;
            run_guest(
                &mut self.state,
                &mut self.host,
                SUBSCRIPT_SET,
                &mut x,
                &mut no_guest,
            )
        }
    }

    #[test]
    fn accessors_return_cached_generic_metadata() {
        let mut f = fixture();
        let (string, int) = (f.string, f.int);
        let dictionary = f.metadata(DICTIONARY_ACCESSOR, string, int);
        assert_eq!(f.metadata(DICTIONARY_ACCESSOR, string, int), dictionary);
        assert_eq!(f.host.read_u64(dictionary).unwrap(), KIND_STRUCT);
        assert_eq!(
            f.host.read_u64(dictionary + 8).unwrap(),
            f.state.data_symbol(DICTIONARY_DESCRIPTOR).unwrap()
        );
        assert_eq!(
            dictionary_types(&f.state, &f.host, dictionary).unwrap(),
            Some((string, int))
        );
        assert_eq!(dictionary_types(&f.state, &f.host, string).unwrap(), None);
        let iterator = f.metadata(ITERATOR_ACCESSOR, string, int);
        assert_ne!(iterator, dictionary);
        let set = f.run(SET_ACCESSOR, &[0, string], &mut no_guest).unwrap()[0];
        for (metadata, name, size) in [
            (dictionary, "Swift.Dictionary<Swift.String, Swift.Int>", 8),
            (
                iterator,
                "Swift.Dictionary.Iterator<Swift.String, Swift.Int>",
                ITERATOR_SIZE,
            ),
            (set, "Swift.Set<Swift.String>", 8),
        ] {
            assert_eq!(
                casts::type_name(&f.state.casts, &f.host, metadata, true).unwrap(),
                name
            );
            let vwt = f.host.read_u64(metadata - 8).unwrap();
            assert_eq!(f.host.read_u64(vwt + 64).unwrap(), size);
        }
    }

    #[test]
    fn literals_hash_keys_into_their_buckets() {
        let mut f = fixture();
        let storage = f
            .literal(&[("name", 1), ("answer", 42), ("ratio", -3)])
            .unwrap();
        assert_eq!(f.count(storage), 3);
        // Three entries need four buckets (scale 2) at a 3/4 load factor.
        assert_eq!(f.host.read(storage + SCALE, 1).unwrap(), [2]);
        assert_eq!(f.host.read_u64(storage + CAPACITY).unwrap(), 3);
        assert_eq!(
            f.contents(storage),
            [
                ("answer".into(), 42),
                ("name".into(), 1),
                ("ratio".into(), -3)
            ]
        );
        // Each key is in its hash bucket or after it, as the guest's inlined lookups
        // expect.
        let table = Table::read(&f.host, storage).unwrap();
        let key = Element::read(&f.host, f.string).unwrap();
        for text in ["name", "answer", "ratio"] {
            let wanted = KeyValue::String(text.into());
            let bucket = table
                .find(&f.host, KeyKind::String, &key, &wanted)
                .unwrap()
                .unwrap();
            let home = string_hash(table.seed, text.as_bytes()) as u64 & (table.buckets - 1);
            assert!(table.occupied(&f.host, home).unwrap());
            assert!((bucket + table.buckets - home) % table.buckets < 3);
        }

        assert_eq!(
            f.literal(&[]).unwrap(),
            f.state.data_symbol(EMPTY_SINGLETON).unwrap()
        );
        assert!(
            f.literal(&[("a", 1), ("a", 2)])
                .unwrap_err()
                .contains("duplicate keys")
        );
    }

    #[test]
    fn iterators_visit_every_entry_then_return_nil() {
        let mut f = fixture();
        let storage = f.literal(&[("a", 1), ("b", 2), ("c", 3)]).unwrap();
        let (string, int) = (f.string, f.int);
        let iterator = f.words(&[0; 5]);
        let mut x = [0; 32];
        x[..4].copy_from_slice(&[storage, string, int, 0]);
        x[8] = iterator;
        run_guest(
            &mut f.state,
            &mut f.host,
            MAKE_ITERATOR,
            &mut x,
            &mut no_guest,
        )
        .unwrap();
        // Word 0 is the native storage reference compiled code releases.
        assert_eq!(f.host.read_u64(iterator).unwrap(), storage);
        let metadata = f.metadata(ITERATOR_ACCESSOR, string, int);
        let result = f.words(&[0xff; 3]);
        let mut seen = Vec::new();
        loop {
            let mut x = [0; 32];
            x[0] = metadata;
            x[8] = result;
            x[20] = iterator;
            run_guest(
                &mut f.state,
                &mut f.host,
                ITERATOR_NEXT,
                &mut x,
                &mut no_guest,
            )
            .unwrap();
            let words = [
                f.host.read_u64(result).unwrap(),
                f.host.read_u64(result + 8).unwrap(),
            ];
            // `(key: String, value: Int)?` is nil when the String holds extra
            // inhabitant 0.
            if words == [0, 0] {
                break;
            }
            let key = abi::read_string(&f.host, words).unwrap();
            seen.push((key, f.host.read_u64(result + 16).unwrap()));
            assert!(seen.len() <= 3);
        }
        seen.sort();
        assert_eq!(
            seen,
            [(b"a".to_vec(), 1), (b"b".to_vec(), 2), (b"c".to_vec(), 3)]
        );
    }

    #[test]
    fn iterating_any_values_copies_them_with_their_witnesses() {
        let mut f = fixture();
        let (string, int, any) = (f.string, f.int, f.any);
        let key: Vec<u8> = f
            .string("key")
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        // An Any holding the Int 7 inline.
        let value: Vec<u8> = [7_u64, 0, 0, int]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let storage = build(&f.state, &mut f.host, string, any, &[(key, value)]).unwrap();
        let table = Table::read(&f.host, storage).unwrap();
        let iterator = f.words(&[storage, table.bitmap, table.buckets - 1, 0, 0]);
        let metadata = f.metadata(ITERATOR_ACCESSOR, string, any);
        let result = f.words(&[0; 6]);
        let mut x = [0; 32];
        x[0] = metadata;
        x[8] = result;
        x[20] = iterator;
        run_guest(
            &mut f.state,
            &mut f.host,
            ITERATOR_NEXT,
            &mut x,
            &mut no_guest,
        )
        .unwrap();
        let words = [
            f.host.read_u64(result).unwrap(),
            f.host.read_u64(result + 8).unwrap(),
        ];
        assert_eq!(abi::read_string(&f.host, words).unwrap(), b"key");
        assert_eq!(f.host.read_u64(result + 16).unwrap(), 7);
        assert_eq!(f.host.read_u64(result + 40).unwrap(), int);
    }

    #[test]
    fn subscript_set_inserts_replaces_removes_and_copies_shared_tables() {
        let mut f = fixture();
        let empty = f.state.data_symbol(EMPTY_SINGLETON).unwrap();
        let target = f.words(&[empty]);
        f.set(target, "a", Some(1)).unwrap();
        f.set(target, "b", Some(2)).unwrap();
        f.set(target, "c", Some(3)).unwrap();
        f.set(target, "a", Some(10)).unwrap();
        f.set(target, "b", None).unwrap();
        f.set(target, "missing", None).unwrap();
        let storage = f.host.read_u64(target).unwrap();
        assert_eq!(f.contents(storage), [("a".into(), 10), ("c".into(), 3)]);
        assert_eq!(f.count(storage), 2);

        // A second reference makes the table shared, so the update copies it.
        let shared = f.host.read_u64(storage + 8).unwrap() + (1 << STRONG_SHIFT);
        f.host.write_u64(storage + 8, shared).unwrap();
        f.set(target, "d", Some(4)).unwrap();
        let copy = f.host.read_u64(target).unwrap();
        assert_ne!(copy, storage);
        assert_eq!(f.contents(storage), [("a".into(), 10), ("c".into(), 3)]);
        assert_eq!(
            f.contents(copy),
            [("a".into(), 10), ("c".into(), 3), ("d".into(), 4)]
        );
        // The update released the dictionary's reference to the shared table.
        assert_eq!(
            f.host.read_u64(storage + 8).unwrap(),
            shared - (1 << STRONG_SHIFT)
        );
    }

    #[test]
    fn filter_keeps_entries_the_predicate_accepts_and_rethrows() {
        const PREDICATE: u64 = 0x4000_0000;
        const CONTEXT: u64 = 0x4000_1000;
        let mut f = fixture();
        let storage = f
            .literal(&[("one", 1), ("two", 2), ("three", 3), ("four", 4)])
            .unwrap();
        let (string, int) = (f.string, f.int);
        let mut calls = 0;
        let mut even = |target: u64, x: &mut [u64; 32], host: &mut TestHost| {
            assert_eq!((target, x[20], x[21]), (PREDICATE, CONTEXT, 0));
            calls += 1;
            x[0] = u64::from(host.read_u64(x[1]).unwrap().is_multiple_of(2));
        };
        let x = f
            .run(
                FILTER,
                &[PREDICATE, CONTEXT, storage, string, int, 0],
                &mut even,
            )
            .unwrap();
        assert_eq!(calls, 4);
        assert_eq!(x[21], 0);
        assert_eq!(f.contents(x[0]), [("four".into(), 4), ("two".into(), 2)]);
        assert_eq!(f.contents(storage).len(), 4);

        let mut throws = |_: u64, x: &mut [u64; 32], _: &mut TestHost| x[21] = 0xe770;
        let x = f
            .run(
                FILTER,
                &[PREDICATE, CONTEXT, storage, string, int, 0],
                &mut throws,
            )
            .unwrap();
        assert_eq!(x[21], 0xe770);
    }

    #[test]
    fn iterator_witnesses_manage_the_storage_reference() {
        let mut f = fixture();
        let storage = f.literal(&[("a", 1)]).unwrap();
        let refcount = f.host.read_u64(storage + 8).unwrap();
        let source = f.words(&[storage, 1, 2, 3, 4]);
        let dest = f.words(&[0; 5]);
        f.run(ITERATOR_WITNESSES[2], &[dest, source, 0], &mut no_guest)
            .unwrap();
        assert_eq!(f.host.read_u64(dest + 32).unwrap(), 4);
        assert_eq!(
            f.host.read_u64(storage + 8).unwrap(),
            refcount + (1 << STRONG_SHIFT)
        );
        f.run(ITERATOR_WITNESSES[1], &[dest, 0], &mut no_guest)
            .unwrap();
        assert_eq!(f.host.read_u64(storage + 8).unwrap(), refcount);
        // Optional<Iterator>: null-page values of word 0 are extra inhabitants.
        f.run(ITERATOR_WITNESSES[7], &[dest, 1, 1, 0], &mut no_guest)
            .unwrap();
        let x = f
            .run(ITERATOR_WITNESSES[6], &[dest, 1, 0], &mut no_guest)
            .unwrap();
        assert_eq!(x[0], 1);
        let x = f
            .run(ITERATOR_WITNESSES[6], &[source, 1, 0], &mut no_guest)
            .unwrap();
        assert_eq!(x[0], 0);
    }

    #[test]
    fn tables_grow_by_powers_of_two_at_three_quarters_load() {
        assert_eq!(scale_for(0).unwrap(), 1);
        assert_eq!(scale_for(1).unwrap(), 1);
        assert_eq!(scale_for(2).unwrap(), 2);
        assert_eq!(scale_for(3).unwrap(), 2);
        assert_eq!(scale_for(4).unwrap(), 3);
        assert_eq!(scale_for(6).unwrap(), 3);
        assert_eq!(scale_for(7).unwrap(), 4);
        assert!(scale_for(1 << 30).is_err());
    }

    #[test]
    fn set_from_array_deduplicates_and_finds_members() {
        let mut f = fixture();
        let int = f.int;
        let array_metadata =
            super::super::collections::array_metadata(&mut f.state, &mut f.host, int).unwrap();
        let elements: Vec<u8> = [17_u64, 29, 17]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        let buffer = abi::alloc_array(
            &mut f.host,
            f.state.hashed.layout.storage_metadata,
            8,
            3,
            &elements,
        )
        .unwrap();
        let source = f.words(&[buffer]);
        let storage = f
            .run(
                SET_FROM_SEQUENCE,
                &[source, int, array_metadata],
                &mut no_guest,
            )
            .unwrap()[0];
        assert_eq!(f.count(storage), 2);
        for (value, expected) in [(17, 1), (29, 1), (31, 0)] {
            let key = f.words(&[value]);
            let result = f
                .run(SET_CONTAINS, &[key, storage, int], &mut no_guest)
                .unwrap();
            assert_eq!(result[0], expected);
        }
    }

    #[test]
    fn sets_insert_form_unions_and_iterate_their_members() {
        let mut f = fixture();
        let int = f.int;
        let array_metadata =
            super::super::collections::array_metadata(&mut f.state, &mut f.host, int).unwrap();
        let set_metadata = set_metadata(&mut f.state, &mut f.host, int).unwrap();
        let array = |f: &mut Fixture, values: &[u64]| {
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            let buffer = abi::alloc_array(
                &mut f.host,
                f.state.hashed.layout.storage_metadata,
                8,
                values.len() as u64,
                &bytes,
            )
            .unwrap();
            f.words(&[buffer])
        };
        let source = array(&mut f, &[17, 29, 17]);
        let storage = f
            .run(SET_FROM_SEQUENCE, &[source, int, array_metadata], &mut no_guest)
            .unwrap()[0];
        let target = f.words(&[storage]);
        // insert(_:) reports whether the value was new and returns the member.
        for (value, inserted, count) in [(31, 1, 3), (17, 0, 3)] {
            let new = f.words(&[value]);
            let result = f.words(&[0, 0]);
            let mut x = [0; 32];
            x[..2].copy_from_slice(&[new, int]);
            x[8] = result;
            x[20] = target;
            run_guest(&mut f.state, &mut f.host, sets::INSERT, &mut x, &mut no_guest).unwrap();
            assert_eq!(f.host.read(result, 1).unwrap()[0], inserted);
            assert_eq!(f.host.read_u64(result + 8).unwrap(), value);
            assert_eq!(f.count(f.host.read_u64(target).unwrap()), count);
        }
        // formUnion(_:) with an Array, which Set methods name by Set metadata.
        let other = array(&mut f, &[29, 40]);
        let mut x = [0; 32];
        x[..3].copy_from_slice(&[other, set_metadata, array_metadata]);
        x[20] = target;
        run_guest(&mut f.state, &mut f.host, sets::FORM_UNION, &mut x, &mut no_guest).unwrap();
        let storage = f.host.read_u64(target).unwrap();
        assert_eq!(f.count(storage), 4);
        // Iteration visits each member once, then returns nil.
        let iterator_metadata = f.run(sets::ITERATOR_ACCESSOR, &[0, int], &mut no_guest).unwrap()[0];
        let iterator = f.words(&[0; 5]);
        let mut x = [0; 32];
        x[0] = storage;
        x[8] = iterator;
        run_guest(&mut f.state, &mut f.host, sets::MAKE_ITERATOR, &mut x, &mut no_guest).unwrap();
        let mut members = Vec::new();
        loop {
            let slot = f.words(&[0, 0]);
            let mut x = [0; 32];
            x[0] = iterator_metadata;
            x[8] = slot;
            x[20] = iterator;
            run_guest(&mut f.state, &mut f.host, sets::ITERATOR_NEXT, &mut x, &mut no_guest).unwrap();
            if f.host.read(slot + 8, 1).unwrap()[0] != 0 {
                break;
            }
            members.push(f.host.read_u64(slot).unwrap());
        }
        members.sort_unstable();
        assert_eq!(members, [17, 29, 31, 40]);
    }

    #[test]
    fn subscript_get_copies_found_values_and_reports_missing_keys() {
        let mut f = fixture();
        let storage = f.literal(&[("one", 1), ("two", 2)]).unwrap();
        let (string, int) = (f.string, f.int);
        for (text, expected) in [("two", Some(2)), ("three", None)] {
            let words = f.string(text);
            let key = f.words(&words);
            // Optional<Int>: the payload, then a tag byte that is 1 for nil.
            let result = f.words(&[0xdead, 0xff]);
            f.run(
                SUBSCRIPT_GET,
                &[key, storage, string, int, 0, 0, 0, 0, result],
                &mut no_guest,
            )
            .unwrap();
            let tag = f.host.read(result + 8, 1).unwrap()[0];
            assert_eq!(tag, u8::from(expected.is_none()), "{text}");
            if let Some(value) = expected {
                assert_eq!(f.host.read_u64(result).unwrap(), value);
            }
        }
    }

    #[test]
    fn object_keys_match_string_objects_by_text() {
        let mut f = fixture();
        // A Core Foundation class key, such as `CFString`, laid out with Int's witnesses.
        let witnesses = f.state.data_symbol("_$sSiWV").unwrap();
        let key_type = f.words(&[witnesses, KIND_FOREIGN_CLASS, 0]) + 8;
        let int = f.int;
        let stored = f.host.object(FakeObject::String(b"acct".to_vec()));
        let other = f.host.object(FakeObject::String(b"svce".to_vec()));
        let entries = [
            (stored.to_le_bytes().to_vec(), 7_u64.to_le_bytes().to_vec()),
            (other.to_le_bytes().to_vec(), 9_u64.to_le_bytes().to_vec()),
        ];
        let storage = build(&f.state, &mut f.host, key_type, int, &entries).unwrap();
        // A different object with the same text finds the entry.
        let probe = f.host.object(FakeObject::String(b"acct".to_vec()));
        let key = f.words(&[probe]);
        let result = f.words(&[0, 0xff]);
        f.run(
            SUBSCRIPT_GET,
            &[key, storage, key_type, int, 0, 0, 0, 0, result],
            &mut no_guest,
        )
        .unwrap();
        assert_eq!(f.host.read_u64(result).unwrap(), 7);
        assert_eq!(f.host.read(result + 8, 1).unwrap()[0], 0);
    }

    /// What Swift 6.2's inlined `Dictionary.filter` does: build a table with
    /// `_NativeDictionary(capacity:)` and `_unsafeInsertNew`, grow a shared one with
    /// `insertNew`, and read it through `_keys` and `_values`.
    #[test]
    fn native_dictionary_internals_build_tables() {
        let mut f = fixture();
        let (string, int) = (f.string, f.int);
        let empty = f
            .run("_$ss17_NativeDictionaryVAByxq_GycfC", &[string, int, 0], &mut no_guest)
            .unwrap()[0];
        assert_eq!(empty, f.state.hashed.layout.empty);
        let zero = f
            .run(
                "_$ss17_NativeDictionaryV8capacityAByxq_GSi_tcfC",
                &[0, string, int, 0],
                &mut no_guest,
            )
            .unwrap()[0];
        assert_eq!(zero, empty);
        let storage = f
            .run(
                "_$ss17_NativeDictionaryV8capacityAByxq_GSi_tcfC",
                &[2, string, int, 0],
                &mut no_guest,
            )
            .unwrap()[0];
        for (key, value) in [("a", 1), ("b", 2)] {
            let key = self::words_of(&mut f, key);
            let value = f.words(&[value]);
            f.run(
                "_$ss17_NativeDictionaryV16_unsafeInsertNew3key5valueyxn_q_ntF",
                &[key, value, storage, string, int, 0],
                &mut no_guest,
            )
            .unwrap();
        }
        assert_eq!(f.contents(storage), [("a".into(), 1), ("b".into(), 2)]);
        let keys = f
            .run("_$ss17_NativeDictionaryV5_keysSpyxGvg", &[storage, string, int, 0], &mut no_guest)
            .unwrap()[0];
        assert_eq!(keys, f.host.read_u64(storage + RAW_KEYS).unwrap());

        // `insertNew` into the empty singleton allocates a table.
        let target = f.words(&[empty]);
        let key = self::words_of(&mut f, "c");
        let value = f.words(&[3]);
        let mut x = [0; 32];
        x[..5].copy_from_slice(&[key, value, string, int, 0]);
        x[20] = target;
        run_guest(
            &mut f.state,
            &mut f.host,
            "_$ss17_NativeDictionaryV9insertNew3key5valueyxn_q_ntF",
            &mut x,
            &mut no_guest,
        )
        .unwrap();
        let grown = f.host.read_u64(target).unwrap();
        assert_ne!(grown, empty);
        assert_eq!(f.contents(grown), [("c".into(), 3)]);
    }

    /// A String stored in fresh memory, as an owned argument passed by address.
    fn words_of(f: &mut Fixture, text: &str) -> u64 {
        let string = f.string(text);
        f.words(&string)
    }
}
