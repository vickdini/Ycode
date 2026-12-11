//! More of `Set`: the empty initializer, `insert`, `union` and `formUnion` with an
//! `Array` or `Set` sequence, and iteration through `Set.Iterator`.
//!
//! A `Set` is one native storage reference, laid out as the host's dictionary
//! tables without values (the bitmap at [`SET_BITMAP`]). Operations that change
//! membership build a new table holding copies of the members and release the
//! storage they replace, so shared storage is never written. `Set.Iterator`
//! has the host's 40-byte dictionary iterator layout (storage, bitmap, bucket
//! mask, next bucket) and its value witnesses.

use super::*;

const INIT_EMPTY: &str = "_$sS2hyxGycfC";
pub(super) const INSERT: &str = "_$sSh6insertySb8inserted_x17memberAfterInserttxnF";
const UNION: &str = "_$sSh5unionyShyxGqd__n7ElementQyd__RszSTRd__lF";
pub(super) const FORM_UNION: &str = "_$sSh9formUnionyyqd__n7ElementQyd__RszSTRd__lF";
pub(super) const MAKE_ITERATOR: &str = "_$sSh12makeIteratorSh0B0Vyx_GyF";
pub(super) const ITERATOR_NEXT: &str = "_$sSh8IteratorV4nextxSgyF";
pub(super) const ITERATOR_ACCESSOR: &str = "_$sSh8IteratorVMa";
const ITERATOR_DESCRIPTOR: &str = "_$sSh8IteratorVMn";
const SEQUENCE_CONFORMANCE: &str = "_$sShyxGSTsMc";
const SEQUENCE_WITNESS: &str = "_ycode$sShyxGSTsWP.unsupported";

pub(super) const NAMES: [&str; 8] = [
    INIT_EMPTY,
    INSERT,
    UNION,
    FORM_UNION,
    MAKE_ITERATOR,
    ITERATOR_NEXT,
    ITERATOR_ACCESSOR,
    SEQUENCE_WITNESS,
];

/// Installs `Set.Iterator`'s descriptor and Set's `Sequence` conformance, and
/// returns the iterator descriptor.
pub(super) fn install(data: &mut SwiftData, set_descriptor: u64) -> u64 {
    let iterator =
        generic_descriptor(data, ITERATOR_DESCRIPTOR, set_descriptor, b"Iterator", ITERATOR_ACCESSOR, 1);
    let sequence = data
        .existing("_$sSTMp")
        .expect("collections installs Sequence first");
    let slots = super::super::collections::SEQUENCE_WITNESS_SLOTS;
    let table = data.anonymous(8 * (slots as usize + 1));
    let unsupported = data.stub(SEQUENCE_WITNESS);
    for slot in 1..=slots {
        data.set_u64(table + 8 * slot, unsupported);
    }
    super::super::collections::conformance(data, SEQUENCE_CONFORMANCE, sequence, set_descriptor, table);
    iterator
}

pub(super) fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    match call.name {
        INIT_EMPTY => {
            call.x[0] = state.hashed.layout.empty_set;
            Ok(Outcome::Return)
        }
        INSERT => insert(state, call),
        UNION => {
            // x0 the sequence (consumed), x1 the set, x2 Element, x3 the sequence type.
            let [sequence, storage, element, sequence_type] =
                [call.x[0], call.x[1], call.x[2], call.x[3]];
            union(state, call, storage, sequence, element, sequence_type, None)
        }
        FORM_UNION => {
            // x0 the sequence (consumed), x1 `Set<Element>`, x2 the sequence type,
            // x20 the set's address.
            let [sequence, element, sequence_type, target] =
                [call.x[0], call.x[1], call.x[2], call.x[20]];
            let storage = call.host.read_u64(target)?;
            union(state, call, storage, sequence, element, sequence_type, Some(target))
        }
        MAKE_ITERATOR => {
            let [storage, dest] = [call.x[0], call.x[8]];
            let table = Table::read_with_bitmap(call.host, storage, SET_BITMAP)?;
            for (index, word) in [storage, table.bitmap, table.buckets - 1, 0, 0]
                .into_iter()
                .enumerate()
            {
                call.host.write_u64(dest + 8 * index as u64, word)?;
            }
            Ok(Outcome::Return)
        }
        ITERATOR_NEXT => next_member(state, call, SET_BITMAP),
        ITERATOR_ACCESSOR => iterator_metadata(state, call.host, call.x[1]).map(|metadata| {
            [call.x[0], call.x[1]] = [metadata, 0];
            Outcome::Return
        }),
        SEQUENCE_WITNESS => {
            Err("Set's Sequence witnesses are only available through host functions.".into())
        }
        _ => unreachable!(),
    }
}

/// `Set<Element>.Iterator` metadata, created once per element type.
fn iterator_metadata(state: &mut SwiftState, host: &mut dyn SwiftHost, element: u64) -> Result<u64, String> {
    if let Some(&metadata) = state.hashed.set_iterators.get(&element) {
        return Ok(metadata);
    }
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, state.hashed.layout.iterator_vwt)?;
    host.write_u64(metadata, KIND_STRUCT)?;
    host.write_u64(metadata + 8, state.hashed.layout.set_iterator_descriptor)?;
    host.write_u64(metadata + 16, element)?;
    host.write(metadata + 24, &0_u32.to_le_bytes())?;
    state.hashed.set_iterators.insert(element, metadata);
    Ok(metadata)
}

/// The element type from `Set<Element>` metadata, which methods of `Set` may
/// receive in place of Element's own.
fn element_type(state: &SwiftState, host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    if host.read_u64(metadata)? == KIND_STRUCT
        && host.read_u64(metadata + 8)? == state.hashed.layout.set_descriptor
    {
        return host.read_u64(metadata + 16);
    }
    Ok(metadata)
}

/// The members of a set, or the elements of an array, as addresses.
fn members(state: &SwiftState, host: &dyn SwiftHost, storage: u64, element: &Element) -> Result<Vec<u64>, String> {
    let table = Table::read_with_bitmap(host, storage, SET_BITMAP)?;
    let _ = state;
    Ok(table
        .occupied_buckets(host)?
        .into_iter()
        .map(|bucket| table.key(element, bucket))
        .collect())
}

fn array_elements(host: &dyn SwiftHost, buffer: u64, element: &Element) -> Result<Vec<u64>, String> {
    let count = host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    if count > 1 << MAX_SCALE {
        return Err("Swift Array exceeds the size budget.".into());
    }
    let start = (buffer + abi::ARRAY_ELEMENTS_OFFSET).next_multiple_of(element.align_mask() + 1);
    Ok((0..count).map(|index| start + index * element.stride).collect())
}

/// Builds a new set table holding copies of the distinct values at `sources`.
pub(super) fn build(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    element: &Element,
    sources: &[u64],
    steps: &mut Vec<Step>,
) -> Result<u64, String> {
    if sources.is_empty() {
        return Ok(state.hashed.layout.empty_set);
    }
    let kind = key_kind(state, &*host, element)?;
    let table = alloc_hash_storage(state, host, element, None, sources.len() as u64)?;
    // The copies run after this returns, so duplicates are found by key value
    // rather than in the table.
    let mut seen = Vec::with_capacity(sources.len());
    for &address in sources {
        let wanted = read_key(host, kind, address)?;
        if seen.contains(&wanted) {
            continue;
        }
        seen.push(wanted.clone());
        let bucket = table.claim(host, &wanted)?;
        let dest = table.key(element, bucket);
        if element.is_pod() {
            let bytes = read_bytes(host, address, element.size)?;
            host.write(dest, &bytes)?;
        } else {
            steps.push(Step::call(
                element.witness(host, VW_INIT_COPY)?,
                vec![dest, address, element.metadata],
            ));
        }
    }
    Ok(table.storage)
}

/// `union(_:)` and `formUnion(_:)` with an `Array` or `Set` of the same elements.
/// The sequence is consumed; `formUnion` replaces the set at `target`.
fn union(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    storage: u64,
    sequence: u64,
    element_metadata: u64,
    sequence_type: u64,
    target: Option<u64>,
) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let element_metadata = element_type(state, &*host, element_metadata)?;
    let element = Element::read(host, element_metadata)?;
    let descriptor = host.read_u64(sequence_type + 8)?;
    if host.read_u64(sequence_type + 16)? != element_metadata {
        return Err("Set.union requires a sequence of the set's own element type.".into());
    }
    let other = host.read_u64(sequence)?;
    let mut sources = members(state, &*host, storage, &element)?;
    if Some(descriptor) == state.data_symbol(super::super::collections::ARRAY_DESCRIPTOR) {
        sources.extend(array_elements(&*host, other, &element)?);
    } else if descriptor == state.hashed.layout.set_descriptor {
        sources.extend(members(state, &*host, other, &element)?);
    } else {
        return Err("Set.union supports only Array and Set sequences.".into());
    }
    let mut steps = Vec::new();
    let result = build(state, host, &element, &sources, &mut steps)?;
    let release = state.hashed.layout.release;
    // The sequence argument is owned.
    steps.push(Step::call(release, vec![other]));
    if let Some(target) = target {
        host.write_u64(target, result)?;
        steps.push(Step::call(release, vec![storage]));
        casts::run(&mut state.casts, call, steps, Finish::Value(0))
    } else {
        casts::run(&mut state.casts, call, steps, Finish::Value(result))
    }
}

/// `insert(_:)`: x8 the `(inserted: Bool, memberAfterInsert: Element)` result, x0
/// the new member (consumed), x1 Element, x20 the set.
fn insert(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [dest, value, element_metadata, target] = [call.x[8], call.x[0], call.x[1], call.x[20]];
    let host = &mut *call.host;
    let element_metadata = element_type(state, &*host, element_metadata)?;
    let element = Element::read(host, element_metadata)?;
    let kind = key_kind(state, &*host, &element)?;
    let storage = host.read_u64(target)?;
    let table = Table::read_with_bitmap(host, storage, SET_BITMAP)?;
    let wanted = read_key(host, kind, value)?;
    // The member follows the Bool at its own alignment.
    let member = dest + ((1 + element.align_mask()) & !element.align_mask());
    let copy = element.witness(host, VW_INIT_COPY)?;
    let mut steps = Vec::new();
    if let Some(bucket) = table.find(host, kind, &element, &wanted)? {
        // Already a member: return it, and destroy the new value.
        host.write(dest, &[0])?;
        steps.push(Step::call(copy, vec![member, table.key(&element, bucket), element_metadata]));
        steps.push(Step::call(element.witness(host, VW_DESTROY)?, vec![value, element_metadata]));
        return casts::run(&mut state.casts, call, steps, Finish::Value(0));
    }
    let mut sources = members(state, &*host, storage, &element)?;
    sources.push(value);
    let result = build(state, host, &element, &sources, &mut steps)?;
    host.write_u64(target, result)?;
    host.write(dest, &[1])?;
    // The result holds a copy; the set's copy replaces the consumed value.
    steps.push(Step::call(copy, vec![member, value, element_metadata]));
    steps.push(Step::call(element.witness(host, VW_DESTROY)?, vec![value, element_metadata]));
    steps.push(Step::call(state.hashed.layout.release, vec![storage]));
    casts::run(&mut state.casts, call, steps, Finish::Value(0))
}
