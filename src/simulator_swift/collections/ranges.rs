//! `Range<Int>` iteration, as `for i in 0..<n` compiles at `-Onone`.
//!
//! The client builds the range inline (`lowerBound` at 0, `upperBound` at 8), finds
//! `Range<Int>` and `IndexingIterator<Range<Int>>` by mangled name, instantiates the
//! conditional `Range: Collection` conformance with `Int: Strideable` and
//! `Int.Stride: SignedInteger`, and calls `Collection.makeIterator()` and
//! `IndexingIterator.next()`. `IndexingIterator<Range<Int>>` holds the range, then
//! the position (24 bytes). Both are plain data, so their value witnesses copy bytes
//! (see [`pod_witness`]).

use super::*;

pub(super) const RANGE_ACCESSOR: &str = "_$sSnMa";
pub(super) const RANGE_DESCRIPTOR: &str = "_$sSnMn";
const RANGE_COLLECTION: &str = "_$sSnyxGSlsSxRzSZ6StrideRpzrlMc";
const RANGE_COLLECTION_WITNESS: &str = "_ycode$sSnyxGSlsWP.unsupported";
const RANGE_SIZE: u64 = 16;
const ITERATOR_SIZE: u64 = 24;

/// Value witnesses of plain data whose size the metadata's table records.
pub(in super::super) const POD_WITNESSES: [&str; 8] = [
    "_ycode_pod.initializeBufferWithCopyOfBuffer",
    "_ycode_pod.destroy",
    "_ycode_pod.initializeWithCopy",
    "_ycode_pod.assignWithCopy",
    "_ycode_pod.initializeWithTake",
    "_ycode_pod.assignWithTake",
    "_ycode_pod.getEnumTagSinglePayload",
    "_ycode_pod.storeEnumTagSinglePayload",
];

/// `Int: Strideable` and `Int: SignedInteger`, which client code only passes to
/// `swift_getWitnessTable` as the Range conformance's conditional requirements.
const INT_CONFORMANCES: [(&str, &str, &str, &[u8], &str); 2] = [
    (
        "_$sSiSxsWP",
        "_$sSiSxsMc",
        "_$sSxMp",
        b"Strideable",
        "_ycode$sSiSxsWP.unsupported",
    ),
    (
        "_$sSiSZsWP",
        "_$sSiSZsMc",
        "_$sSZMp",
        b"SignedInteger",
        "_ycode$sSiSZsWP.unsupported",
    ),
];

pub(super) fn unsupported_witnesses() -> [&'static str; 3] {
    [
        RANGE_COLLECTION_WITNESS,
        INT_CONFORMANCES[0].4,
        INT_CONFORMANCES[1].4,
    ]
}

/// Range's descriptor and conformances, and the value witnesses of `Range<Int>` and
/// its iterator.
pub(super) fn install(data: &mut SwiftData, module: u64, collection: u64) -> (u64, u64, u64, u64) {
    let descriptor =
        collection_struct_descriptor(data, module, RANGE_DESCRIPTOR, b"Range", RANGE_ACCESSOR, 2);
    let range_vwt = pod_value_witnesses(data, RANGE_SIZE);
    let iterator_vwt = pod_value_witnesses(data, ITERATOR_SIZE);
    let table = data.anonymous(8 * (1 + COLLECTION_WITNESS_SLOTS as usize));
    let unsupported = data.stub(RANGE_COLLECTION_WITNESS);
    for slot in 1..=COLLECTION_WITNESS_SLOTS {
        data.set_u64(table + 8 * slot, unsupported);
    }
    let range_conformance = conformance(data, RANGE_COLLECTION, collection, descriptor, table);
    let int = data.existing("_$sSiMn").unwrap_or(0);
    for (table_symbol, conformance_symbol, protocol_symbol, name, witness) in INT_CONFORMANCES {
        let protocol = data
            .existing(protocol_symbol)
            .unwrap_or_else(|| protocol(data, protocol_symbol, module, name, None, &[], &[]));
        let table = data.symbol(table_symbol, 16);
        let unsupported = data.stub(witness);
        data.set_u64(table + 8, unsupported);
        conformance(data, conformance_symbol, protocol, int, table);
    }
    (descriptor, range_vwt, iterator_vwt, range_conformance)
}

fn pod_value_witnesses(data: &mut SwiftData, size: u64) -> u64 {
    let vwt = data.anonymous(VWT_SIZE);
    for (index, name) in POD_WITNESSES.into_iter().enumerate() {
        let stub = data.stub(name);
        data.set_u64(vwt + 8 * index as u64, stub);
    }
    data.set_u64(vwt + 64, size);
    data.set_u64(vwt + 72, size);
    data.set_u32(vwt + 80, 7);
    data.set_u32(vwt + 84, 0);
    vwt
}

/// `Range<Bound>` metadata accessor: x0 request, x1 Bound metadata (then the
/// `Bound: Comparable` table, which the host does not need). Supports Int.
pub(super) fn accessor(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let bound = call.x[1];
    if Some(bound) != state.data_symbol("_$sSiN") {
        return Err("Swift Range is only supported with Int bounds.".into());
    }
    call.x[0] = range_metadata(state, call.host, bound)?;
    call.x[1] = 0;
    Ok(Outcome::Return)
}

pub(super) fn range_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    bound: u64,
) -> Result<u64, String> {
    if let Some(&metadata) = state.collections.ranges.get(&bound) {
        return Ok(metadata);
    }
    let layout = state.collections.layout;
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, layout.range_vwt)?;
    host.write_u64(metadata, STRUCT_METADATA_KIND)?;
    host.write_u64(metadata + 8, layout.range_descriptor)?;
    host.write_u64(metadata + 16, bound)?;
    host.write(metadata + 24, &[0, 0, 0, 0, 8, 0, 0, 0])?;
    state.collections.ranges.insert(bound, metadata);
    Ok(metadata)
}

/// Whether `metadata` is `Range<Bound>` from [`range_metadata`].
pub(super) fn is_range(
    layout: &Layout,
    host: &dyn SwiftHost,
    metadata: u64,
) -> Result<bool, String> {
    Ok(host.read_u64(metadata)? == STRUCT_METADATA_KIND
        && host.read_u64(metadata + 8)? == layout.range_descriptor)
}

/// `IndexingIterator<Range<Int>>` metadata.
pub(super) fn iterator_metadata(
    layout: &Layout,
    host: &mut dyn SwiftHost,
    range: u64,
) -> Result<u64, String> {
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, layout.range_iterator_vwt)?;
    host.write_u64(metadata, STRUCT_METADATA_KIND)?;
    host.write_u64(metadata + 8, layout.indexing_iterator_descriptor)?;
    host.write_u64(metadata + 16, range)?;
    host.write(metadata + 24, &[0, 0, 0, 0, 16, 0, 0, 0])?;
    Ok(metadata)
}

/// `Collection.makeIterator()` for a range: x20 the range, x8 the iterator, which
/// starts at the lower bound.
pub(super) fn make_iterator(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [range, dest] = [call.x[20], call.x[8]];
    let [lower, upper] = [call.host.read_u64(range)?, call.host.read_u64(range + 8)?];
    call.host.write_u64(dest, lower)?;
    call.host.write_u64(dest + 8, upper)?;
    call.host.write_u64(dest + 16, lower)?;
    Ok(Outcome::Return)
}

/// `IndexingIterator.next()` over a range: x20 the iterator, x8 an `Int?`, whose
/// tag byte follows the payload because Int has no extra inhabitants.
pub(super) fn next(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [iterator, dest] = [call.x[20], call.x[8]];
    let upper = call.host.read_u64(iterator + 8)? as i64;
    let position = call.host.read_u64(iterator + 16)? as i64;
    if position < upper {
        call.host.write_u64(iterator + 16, (position + 1) as u64)?;
        call.host.write_u64(dest, position as u64)?;
        call.host.write(dest + 8, &[0])?;
    } else {
        call.host.write_u64(dest, 0)?;
        call.host.write(dest + 8, &[1])?;
    }
    Ok(Outcome::Return)
}

/// The plain-data value witnesses: each reads the size from the metadata's table.
pub(super) fn pod_witness(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let index = POD_WITNESSES
        .iter()
        .position(|name| *name == call.name)
        .ok_or("Unknown plain-data value witness.")?;
    let metadata = match index {
        1 => call.x[1],
        6 => call.x[2],
        7 => call.x[3],
        _ => call.x[2],
    };
    let layout = TypeLayout::read(call.host, metadata)?;
    match index {
        1 => {}
        0 | 2..=5 => {
            let size = layout.checked_size()?;
            let bytes = call
                .host
                .read(call.x[1], size)
                .ok_or("Swift value outside mapped memory.")?;
            call.host.write(call.x[0], &bytes)?;
        }
        6 => {
            let [value, empty_cases] = [call.x[0], call.x[1] & 0xffff_ffff];
            call.x[0] = pod_enum_tag(call.host, value, empty_cases as u32, &layout)?;
            return Ok(Outcome::Return);
        }
        _ => {
            let [value, which_case, empty_cases] =
                [call.x[0], call.x[1] & 0xffff_ffff, call.x[2] & 0xffff_ffff];
            store_single_payload_tag(
                call.host,
                value,
                which_case as u32,
                empty_cases as u32,
                &layout,
            )?;
            return Ok(Outcome::Return);
        }
    }
    Ok(Outcome::Return)
}

/// `getEnumTagSinglePayload` for plain data without extra inhabitants: the extra tag
/// bytes after the payload, then the payload's low bytes for the empty case index.
fn pod_enum_tag(
    host: &dyn SwiftHost,
    value: u64,
    empty_cases: u32,
    payload: &TypeLayout,
) -> Result<u64, String> {
    let tag_bytes = extra_tag_bytes(payload.size, empty_cases, 0);
    if empty_cases == 0 || tag_bytes == 0 {
        return Ok(0);
    }
    let tag_bytes = usize::try_from(tag_bytes).unwrap();
    let read = |address: u64, len: usize| -> Result<u64, String> {
        let bytes = host
            .read(address, len)
            .ok_or("Swift enum outside mapped memory.")?;
        let mut word = [0; 8];
        word[..len].copy_from_slice(&bytes);
        Ok(u64::from_le_bytes(word))
    };
    let tag = read(value + payload.size, tag_bytes)?;
    if tag == 0 {
        return Ok(0);
    }
    let used = usize::try_from(payload.size.min(4)).unwrap();
    let payload_index = if used == 0 { 0 } else { read(value, used)? };
    let index = if payload.size >= 4 {
        payload_index
    } else {
        ((tag - 1) << (payload.size * 8)) | payload_index
    };
    Ok(index + 1)
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::*;
    use super::*;

    #[test]
    fn ranges_iterate_through_indexing_iterators() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let int = state.data_symbol("_$sSiN").unwrap();
        let mut x = [0; 32];
        x[1] = int;
        run_guest(
            &mut state,
            &mut host,
            RANGE_ACCESSOR,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let range_type = x[0];
        assert_eq!(host.read_u64(range_type + 16).unwrap(), int);
        // The conformance has no generic table, so the pattern comes back as is.
        let conformance = state.data_symbol(RANGE_COLLECTION).unwrap();
        let mut x = [0; 32];
        [x[0], x[1]] = [conformance, range_type];
        run_guest(
            &mut state,
            &mut host,
            "_swift_getWitnessTable",
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let table = x[0];
        assert_eq!(host.read_u64(table).unwrap(), conformance);

        let mut x = [0; 32];
        x[1] = range_type;
        run_guest(
            &mut state,
            &mut host,
            INDEXING_ITERATOR_ACCESSOR,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let iterator_type = x[0];
        assert_eq!(TypeLayout::read(&host, iterator_type).unwrap().size, 24);

        let range = host.alloc(16).unwrap();
        host.write_u64(range, 2).unwrap();
        host.write_u64(range + 8, 5).unwrap();
        let iterator = host.alloc(24).unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[8], x[20]] = [range_type, table, iterator, range];
        run_guest(
            &mut state,
            &mut host,
            MAKE_INDEXING_ITERATOR,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let next = host.alloc(16).unwrap();
        let mut seen = Vec::new();
        loop {
            let mut x = [0; 32];
            [x[0], x[8], x[20]] = [iterator_type, next, iterator];
            run_guest(
                &mut state,
                &mut host,
                INDEXING_ITERATOR_NEXT,
                &mut x,
                &mut |_, _, _| {},
            )
            .unwrap();
            if host.read(next + 8, 1).unwrap()[0] == 1 {
                break;
            }
            seen.push(host.read_u64(next).unwrap());
        }
        assert_eq!(seen, [2, 3, 4]);

        // The iterator's value witnesses copy its bytes, and Optional<Range<Int>>
        // keeps its tag in an extra byte.
        let copy = host.alloc(32).unwrap();
        let vwt = host.read_u64(iterator_type - 8).unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [copy, iterator, iterator_type];
        let witness = state.stubs[&host.read_u64(vwt + 16).unwrap()];
        run_guest(&mut state, &mut host, witness, &mut x, &mut |_, _, _| {}).unwrap();
        assert_eq!(host.read_u64(copy + 8).unwrap(), 5);
        let mut x = [0; 32];
        [x[0], x[1], x[2], x[3]] = [copy, 1, 1, range_type];
        run_guest(
            &mut state,
            &mut host,
            POD_WITNESSES[7],
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [copy, 1, range_type];
        run_guest(
            &mut state,
            &mut host,
            POD_WITNESSES[6],
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(x[0], 1);
    }
}
