//! `_NativeDictionary` entry points that client code calls from standard library code
//! it inlined. Swift 6.2 (Xcode 27) emits `Dictionary.filter` into the client
//! (`@_alwaysEmitIntoClient`, with typed throws), so a plugin walks the hash table
//! itself and calls these internals: the empty, capacity, and storage initializers,
//! `_keys` and `_values`, `insertNew` and `_unsafeInsertNew`, `makeIterator`, and the
//! `Dictionary` and `Dictionary.Iterator` initializers that wrap a native value.
//!
//! `_NativeDictionary<Key, Value>` is one `__RawDictionaryStorage` reference, so the
//! host tables serve as is. Its iterator has the 40-byte layout of the host's
//! `Dictionary.Iterator` (storage, bitmap, bucket mask, next bucket), which is what
//! `Dictionary.Iterator.init(_native:)` wraps in the native case. The host bridges
//! `NSDictionary` to native storage eagerly, so the Cocoa paths of that code never
//! run. `_UnsafeBitset.Word` metadata is a one-word POD struct for the temporary
//! bitset the inlined `filter` allocates.

use super::*;

pub(super) const ACCESSOR: &str = "_$ss17_NativeDictionaryVMa";
const DESCRIPTOR: &str = "_$ss17_NativeDictionaryVMn";
const INIT_EMPTY: &str = "_$ss17_NativeDictionaryVAByxq_GycfC";
const INIT_CAPACITY: &str = "_$ss17_NativeDictionaryV8capacityAByxq_GSi_tcfC";
const INIT_STORAGE: &str = "_$ss17_NativeDictionaryVyAByxq_Gs05__RawB7StorageCncfC";
const KEYS: &str = "_$ss17_NativeDictionaryV5_keysSpyxGvg";
const VALUES: &str = "_$ss17_NativeDictionaryV7_valuesSpyq_Gvg";
const INSERT_NEW: &str = "_$ss17_NativeDictionaryV9insertNew3key5valueyxn_q_ntF";
const UNSAFE_INSERT_NEW: &str = "_$ss17_NativeDictionaryV16_unsafeInsertNew3key5valueyxn_q_ntF";
const MAKE_ITERATOR: &str = "_$ss17_NativeDictionaryV12makeIteratorAB0D0Vyxq__GyF";
const DICTIONARY_FROM_NATIVE: &str = "_$sSD7_nativeSDyxq_Gs17_NativeDictionaryVyxq_Gn_tcfC";
const ITERATOR_FROM_NATIVE: &str =
    "_$sSD8IteratorV7_nativeAByxq__Gs17_NativeDictionaryVAAVyxq__Gn_tcfC";
pub(super) const BITSET_WORD_METADATA: &str = "_$ss13_UnsafeBitsetV4WordVN";

/// Installs the `_NativeDictionary` descriptor and `_UnsafeBitset.Word` metadata, and
/// returns the descriptor.
pub(super) fn install(data: &mut SwiftData, dictionary_descriptor: u64) -> u64 {
    // A one-word POD struct, laid out like Int: the witness table, then the metadata.
    let prefix = data.anonymous(16);
    let word = data.symbol(BITSET_WORD_METADATA, 24);
    debug_assert_eq!(word, prefix + 16);
    if let Some(vwt) = data.existing("_$sSiWV") {
        data.set_u64(word - 8, vwt);
    }
    data.set_u64(word, KIND_STRUCT);
    if let Some(descriptor) = data.existing("_$sSiMn") {
        data.set_u64(word + 8, descriptor);
    }
    generic_descriptor(
        data,
        DESCRIPTOR,
        dictionary_descriptor,
        b"_NativeDictionary",
        ACCESSOR,
        2,
    )
}

pub(super) fn call(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Option<Result<Outcome, String>> {
    Some(match call.name {
        // (request, Key, Value, Key: Hashable)
        ACCESSOR => dictionary_metadata(
            state,
            call.host,
            call.x[1],
            call.x[2],
            DictionaryKind::Native,
        )
        .map(|metadata| {
            [call.x[0], call.x[1]] = [metadata, 0];
            Outcome::Return
        }),
        // (Key, Value, Key: Hashable)
        INIT_EMPTY => {
            call.x[0] = state.hashed.layout.empty;
            Ok(Outcome::Return)
        }
        // (capacity, Key, Value, Key: Hashable)
        INIT_CAPACITY => with_capacity(state, call),
        // The storage (consumed) becomes the value; `Dictionary(_native:)` likewise.
        INIT_STORAGE | DICTIONARY_FROM_NATIVE => Ok(Outcome::Return),
        // (self, Key, Value, Key: Hashable)
        KEYS | VALUES => {
            let field = if call.name == KEYS {
                RAW_KEYS
            } else {
                RAW_VALUES
            };
            call.host.read_u64(call.x[0] + field).map(|pointer| {
                call.x[0] = pointer;
                Outcome::Return
            })
        }
        // (self consumed, Key, Value, Key: Hashable), the iterator at x8.
        MAKE_ITERATOR => make_iterator(state, call),
        // (the native iterator by address, consumed, Key, Value, Key: Hashable), the
        // dictionary iterator at x8.
        ITERATOR_FROM_NATIVE => {
            let [source, dest] = [call.x[0], call.x[8]];
            read_bytes(call.host, source, ITERATOR_SIZE)
                .and_then(|bytes| call.host.write(dest, &bytes))
                .map(|()| Outcome::Return)
        }
        UNSAFE_INSERT_NEW => unsafe_insert_new(state, call),
        INSERT_NEW => insert_new(state, call),
        _ => return None,
    })
}

/// `_NativeDictionary(capacity:)`: the empty singleton for zero, else a new table.
fn with_capacity(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [capacity, key_metadata, value_metadata] = [call.x[0], call.x[1], call.x[2]];
    if capacity as i64 <= 0 {
        call.x[0] = state.hashed.layout.empty;
        return Ok(Outcome::Return);
    }
    let host = &mut *call.host;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    key_kind(state, &*host, &key)?;
    call.x[0] = alloc_table(state, host, &key, &value, capacity)?.storage;
    Ok(Outcome::Return)
}

/// Moves a key that is not in `table` and its value into a free bucket.
fn move_in(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    table: &Table,
    (key, value): (&Element, &Element),
    (key_address, value_address): (u64, u64),
) -> Result<(), String> {
    let kind = key_kind(state, &*host, key)?;
    let wanted = read_key(host, kind, key_address)?;
    let bucket = table.claim(host, &wanted)?;
    // Keys and values are bitwise takable (see `Element::read`).
    let bytes = read_bytes(host, key_address, key.size)?;
    host.write(table.key(key, bucket), &bytes)?;
    let bytes = read_bytes(host, value_address, value.size)?;
    host.write(table.value(value, bucket), &bytes)
}

/// `_unsafeInsertNew(key:value:)`: x0 and x1 the key and value by address (consumed),
/// x2 the storage, which has room, x3 Key, x4 Value, x5 Key: Hashable.
fn unsafe_insert_new(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [
        key_address,
        value_address,
        storage,
        key_metadata,
        value_metadata,
    ] = [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let host = &mut *call.host;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let table = Table::read(host, storage)?;
    move_in(
        state,
        host,
        &table,
        (&key, &value),
        (key_address, value_address),
    )?;
    Ok(Outcome::Return)
}

/// `insertNew(key:value:)`: x0 and x1 the key and value by address (consumed), x2
/// Key, x3 Value, x4 Key: Hashable, x20 the inout `_NativeDictionary`. A shared or
/// full table is copied into a larger one first, as `ensureUnique` does.
fn insert_new(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [key_address, value_address, key_metadata, value_metadata] =
        [call.x[0], call.x[1], call.x[2], call.x[3]];
    let target = call.x[20];
    let host = &mut *call.host;
    let key = Element::read(host, key_metadata)?;
    let value = Element::read(host, value_metadata)?;
    let storage = host.read_u64(target)?;
    let table = Table::read(host, storage)?;
    let empty = state.hashed.layout.empty;
    let unique = storage != empty && is_unique(host, storage)?;
    let full = table.count(host)? >= host.read_u64(storage + CAPACITY)?;
    let mut steps = Vec::new();
    let table = if unique && !full {
        table
    } else {
        let buckets = table.occupied_buckets(host)?;
        let grown = rebuild(
            state,
            host,
            (&key, &value),
            &table,
            &buckets,
            1,
            unique,
            &mut steps,
        )?;
        if storage != empty {
            // A unique table's entries moved, so releasing it frees only its memory.
            steps.push(Step::call(state.hashed.layout.release, vec![storage]));
        }
        host.write_u64(target, grown.storage)?;
        grown
    };
    move_in(
        state,
        host,
        &table,
        (&key, &value),
        (key_address, value_address),
    )?;
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}
