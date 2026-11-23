//! A minimal native `Dictionary`: literal construction, `_dictionaryUpCast`, and
//! bridging to `NSDictionary`. `url_launcher_ios` builds its open options this way.
//!
//! The storage follows `__RawDictionaryStorage` (stdlib/public/core/DictionaryStorage.swift)
//! so that inlined `count` and bitmap walks read the right fields: the object header,
//! `_count`, `_capacity`, `_scale`, `_reservedScale`, `_extra`, `_age`, `_seed`,
//! `_rawKeys`, `_rawValues`, then the occupied-bucket bitmap, keys, and values.
//!
//! The host does not hash keys. It fills buckets in order, so iteration and bridging
//! see every element, but an inlined hash lookup would not find them, and duplicate
//! literal keys are kept rather than trapping. Releasing the storage frees it without
//! destroying the elements.

use super::*;

pub(super) const DICTIONARY_LITERAL: &str = "_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfC";
pub(super) const DICTIONARY_UP_CAST: &str =
    "_$ss17_dictionaryUpCastySDyq0_q1_GSDyxq_GSHRzSHR0_r2_lF";
pub(super) const DICTIONARY_TO_NSDICTIONARY: &str =
    "_$sSD10FoundationE19_bridgeToObjectiveCSo12NSDictionaryCyF";
pub(super) const DICTIONARY_STORAGE_DESTROY: &str = "__ycode_swift_dictionary_storage_destroy";

const COUNT: u64 = 16;
const CAPACITY: u64 = 24;
const SCALE: u64 = 32;
const SEED: u64 = 40;
const RAW_KEYS: u64 = 48;
const RAW_VALUES: u64 = 56;
const BITMAP: u64 = 64;
const MAX_ELEMENTS: u64 = 1 << 16;

/// Heap metadata for host-allocated dictionary storage: destroy, value witnesses,
/// then the kind, with the address point at the kind.
pub(super) fn install(casts: &mut State, data: &mut SwiftData) {
    let header = data.anonymous(24);
    data.set_u64(header, casts.stubs[DICTIONARY_STORAGE_DESTROY]);
    data.set_u64(header + 16, KIND_HEAP_LOCAL_VARIABLE);
    casts.dictionary_storage = header + 16;
}

/// Size, stride, and alignment mask of a type.
fn layout(host: &dyn SwiftHost, metadata: u64) -> Result<(u64, u64, u64), String> {
    let witnesses = Witnesses::of(host, metadata)?;
    let stride = host.read_u64(witnesses.table + VWT_STRIDE)?;
    Ok((witnesses.size, stride, witnesses.align_mask()))
}

/// The smallest scale whose capacity (three quarters of the buckets) holds `count`.
fn scale_for(count: u64) -> u64 {
    let mut scale = 1;
    while (1 << scale) * 3 / 4 < count {
        scale += 1;
    }
    scale
}

/// Allocates storage for `count` elements in buckets `0..count` and returns it with
/// the addresses of its key and value arrays.
fn alloc_storage(
    casts: &State,
    host: &mut dyn SwiftHost,
    count: u64,
    key: u64,
    value: u64,
) -> Result<(u64, u64, u64), String> {
    if count > MAX_ELEMENTS {
        return Err("Swift dictionary exceeds the size budget.".into());
    }
    let (_, key_stride, key_align) = layout(host, key)?;
    let (_, value_stride, value_align) = layout(host, value)?;
    let scale = scale_for(count);
    let buckets = 1_u64 << scale;
    let words = buckets.div_ceil(64);
    let keys_offset = (BITMAP + 8 * words + key_align) & !key_align;
    let values_offset = (keys_offset + buckets * key_stride + value_align) & !value_align;
    let size = values_offset + buckets * value_stride;
    let storage = abi::alloc_object(host, casts.dictionary_storage, size)?;
    host.write_u64(storage + COUNT, count)?;
    host.write_u64(storage + CAPACITY, buckets * 3 / 4)?;
    // `_scale` and `_reservedScale`; `_extra` and `_age` stay zero.
    host.write(storage + SCALE, &[scale as u8, 0])?;
    host.write_u64(storage + SEED, storage)?;
    host.write_u64(storage + RAW_KEYS, storage + keys_offset)?;
    host.write_u64(storage + RAW_VALUES, storage + values_offset)?;
    for word in 0..words {
        let first = word * 64;
        let bits = match count.saturating_sub(first) {
            0 => 0,
            n if n >= 64 => u64::MAX,
            n => (1 << n) - 1,
        };
        host.write_u64(storage + BITMAP + 8 * word, bits)?;
    }
    Ok((storage, storage + keys_offset, storage + values_offset))
}

/// The occupied buckets of a native dictionary storage, in bucket order.
fn occupied(host: &dyn SwiftHost, storage: u64) -> Result<Vec<u64>, String> {
    let count = host.read_u64(storage + COUNT)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let scale = read_u8(host, storage + SCALE)?;
    if scale > 32 || count > MAX_ELEMENTS {
        return Err("Swift dictionary storage is malformed or too large.".into());
    }
    let buckets = 1_u64 << scale;
    let mut found = Vec::with_capacity(count as usize);
    for word in 0..buckets.div_ceil(64) {
        let bits = host.read_u64(storage + BITMAP + 8 * word)?;
        for bit in 0..64 {
            if bits & (1 << bit) != 0 {
                found.push(word * 64 + bit);
            }
        }
    }
    if found.len() as u64 != count {
        return Err("Swift dictionary bitmap does not match its count.".into());
    }
    Ok(found)
}

/// `Dictionary(dictionaryLiteral:)`: the owned `[(Key, Value)]` array in x0, then the
/// `Key` and `Value` metadata and `Key: Hashable`. Elements move into the storage, so
/// the array buffer is left without destroying them.
pub(super) fn literal(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [array, key, value] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    let count = host.read_u64(array + abi::ARRAY_COUNT_OFFSET)?;
    let (key_size, _, _) = layout(host, key)?;
    let (value_size, _, value_align) = layout(host, value)?;
    let value_offset = (key_size + value_align) & !value_align;
    let tuple = tuple_metadata(casts, host, &[key, value], None)?;
    let (_, tuple_stride, _) = layout(host, tuple)?;
    let (storage, keys, values) = alloc_storage(casts, host, count, key, value)?;
    let (_, key_stride, _) = layout(host, key)?;
    let (_, value_stride, _) = layout(host, value)?;
    for index in 0..count {
        let element = array + abi::ARRAY_ELEMENTS_OFFSET + index * tuple_stride;
        copy(host, keys + index * key_stride, element, key_size)?;
        copy(
            host,
            values + index * value_stride,
            element + value_offset,
            value_size,
        )?;
    }
    call.x[0] = storage;
    Ok(Outcome::Return)
}

/// `_dictionaryUpCast(_:)`: the borrowed source in x0, then the source `Key` and
/// `Value`, target `Key` and `Value`, and both `Hashable` conformances. Each key
/// and value is copied with a cast to its target type.
pub(super) fn up_cast(casts: &mut State, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [source, key, value, target_key, target_value] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let host = &mut *call.host;
    let buckets = occupied(host, source)?;
    let (storage, keys, values) =
        alloc_storage(casts, host, buckets.len() as u64, target_key, target_value)?;
    let (_, key_stride, _) = layout(host, key)?;
    let (_, value_stride, _) = layout(host, value)?;
    let (_, target_key_stride, _) = layout(host, target_key)?;
    let (_, target_value_stride, _) = layout(host, target_value)?;
    let [source_keys, source_values] = [
        host.read_u64(source + RAW_KEYS)?,
        host.read_u64(source + RAW_VALUES)?,
    ];
    let mut steps = Vec::new();
    for (index, &bucket) in buckets.iter().enumerate() {
        let index = index as u64;
        for (dest, src, from, to) in [
            (
                keys + index * target_key_stride,
                source_keys + bucket * key_stride,
                key,
                target_key,
            ),
            (
                values + index * target_value_stride,
                source_values + bucket * value_stride,
                value,
                target_value,
            ),
        ] {
            if !cast(casts, host, dest, src, from, to, false, &mut steps)? {
                return Err(format!(
                    "Swift dictionary up-cast from '{}' to '{}' failed.",
                    describe(casts, host, from),
                    describe(casts, host, to)
                ));
            }
        }
    }
    run(casts, call, steps, Finish::Value(storage))
}

/// `Dictionary._bridgeToObjectiveC()`: the dictionary in x0, then the `Key` and
/// `Value` metadata. Bridges each key and value, then builds an `NSDictionary`.
pub(super) fn to_nsdictionary(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [storage, key, value] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    let buckets = occupied(host, storage)?;
    let count = buckets.len() as u64;
    let (_, key_stride, _) = layout(host, key)?;
    let (_, value_stride, _) = layout(host, value)?;
    let [keys, values] = [
        host.read_u64(storage + RAW_KEYS)?,
        host.read_u64(storage + RAW_VALUES)?,
    ];
    // Bridged keys, then bridged values.
    let slots = host.alloc((16 * count as usize).max(8))?;
    let mut steps = Vec::new();
    for (index, &bucket) in buckets.iter().enumerate() {
        let index = index as u64;
        for (slot, address, metadata) in [
            (slots + 8 * index, keys + bucket * key_stride, key),
            (
                slots + 8 * (count + index),
                values + bucket * value_stride,
                value,
            ),
        ] {
            if let Some(object) = bridge_value(casts, host, address, metadata, slot, &mut steps)? {
                host.write_u64(slot, object)?;
            }
        }
    }
    run(casts, call, steps, Finish::NsDictionary { slots, count })
}
