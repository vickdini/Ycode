//! More of `Array`'s API that generic code calls into the standard library for:
//! `init(repeating:count:)`, `startIndex`, `endIndex`, the `subscript` modify
//! coroutine, and `RandomAccessCollection.indices`, plus the Array
//! `RandomAccessCollection` conformance that `indices` takes.

use super::*;

pub(super) const REPEATING: &str = "_$sSa9repeating5countSayxGx_SitcfC";
pub(super) const START_INDEX: &str = "_$sSa10startIndexSivg";
pub(super) const END_INDEX: &str = "_$sSa8endIndexSivg";
pub(super) const MODIFY: &str = "_$sSayxSiciM";
/// The continuation the modify coroutine returns: the element stays in place.
pub(super) const MODIFY_END: &str = "$ycode_array_modify_end";
pub(super) const INDICES: &str =
    "_$sSksSx5IndexRpzSnyABG7IndicesRtzSiAA_6StrideRTzrlE7indicesACvg";
pub(super) const RANDOM_ACCESS_PROTOCOL: &str = "_$sSkMp";
pub(super) const RANDOM_ACCESS_CONFORMANCE: &str = "_$sSayxGSksMc";

pub(super) const NAMES: [&str; 6] = [REPEATING, START_INDEX, END_INDEX, MODIFY, MODIFY_END, INDICES];

/// Installs `RandomAccessCollection` and Array's conformance, whose table
/// holds only the `BidirectionalCollection` base.
pub(super) fn install(data: &mut SwiftData, module: u64, array_descriptor: u64, bidirectional_table: u64) {
    let random_access = protocol(
        data,
        RANDOM_ACCESS_PROTOCOL,
        module,
        b"RandomAccessCollection",
        None,
        &[],
        &[],
    );
    let table = data.anonymous(16);
    data.set_u64(table + 8, bidirectional_table);
    conformance(data, RANDOM_ACCESS_CONFORMANCE, random_access, array_descriptor, table);
    data.stub(MODIFY_END);
}

pub(super) fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    match call.name {
        REPEATING => repeating(state, call),
        // x0 the buffer, x1 Element metadata.
        START_INDEX => {
            native_buffer(call.x[0])?;
            call.x[0] = 0;
            Ok(Outcome::Return)
        }
        END_INDEX => {
            let buffer = native_buffer(call.x[0])?;
            call.x[0] = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
            Ok(Outcome::Return)
        }
        MODIFY => modify(state, call),
        MODIFY_END => Ok(Outcome::Return),
        // x8 the Range<Int>, x0 Self, x1 Self: RandomAccessCollection, x2
        // Int: Strideable, x20 self by address. Supports Array.
        INDICES => {
            let layout = state.collections.layout;
            let metadata = call.x[0];
            let is_array = call.host.read_u64(metadata)? == STRUCT_METADATA_KIND
                && call.host.read_u64(metadata + 8)? == layout.array_descriptor;
            if !is_array {
                return Err("RandomAccessCollection.indices is only supported for Array.".into());
            }
            let buffer = native_buffer(call.host.read_u64(call.x[20])?)?;
            let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
            call.host.write_u64(call.x[8], 0)?;
            call.host.write_u64(call.x[8] + 8, count)?;
            Ok(Outcome::Return)
        }
        _ => unreachable!(),
    }
}

/// `Array(repeating:count:)`: x0 the value by address (owned), x1 the count, x2
/// Element metadata. Returns the buffer in x0.
fn repeating(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, count, metadata] = [call.x[0], call.x[1], call.x[2]];
    let element = element_metadata(&state.collections.layout, call.host, metadata)?;
    let layout = TypeLayout::read(call.host, element)?;
    if count as i64 <= 0 {
        if count as i64 != 0 {
            return Err("Fatal error: Can't construct Array with count < 0".into());
        }
        call.x[0] = state.collections.layout.empty_storage;
        if layout.is_pod() {
            return Ok(Outcome::Return);
        }
        let empty = state.collections.layout.empty_storage;
        return Ok(Outcome::Call {
            target: layout.witnesses[VW_DESTROY],
            args: vec![value, element],
            context: None,
            resume: return_buffer,
            data: vec![empty],
        });
    }
    let buffer = super::growth::allocate_buffer(state, call.host, element, &layout, count)?;
    call.host.write_u64(buffer + abi::ARRAY_COUNT_OFFSET, count)?;
    if layout.is_pod() {
        let size = layout.checked_size()?;
        let bytes = call
            .host
            .read(value, size)
            .ok_or_else(|| format!("Swift value outside mapped memory at {value:#x}."))?;
        for index in 0..count {
            call.host.write(buffer + elements_offset(&layout) + index * layout.stride, &bytes)?;
        }
        call.x[0] = buffer;
        return Ok(Outcome::Return);
    }
    repeat_next(state, call, &[buffer, element, 0, count, value])
}

/// Copies the value into element `index`, then the next; the last takes it.
fn repeat_next(state: &mut SwiftState, call: &mut SwiftCall<'_>, data: &[u64]) -> Result<Outcome, String> {
    let [buffer, element, index, count, value] = data[..] else {
        return Err("Corrupt Array(repeating:count:) continuation.".into());
    };
    let layout = TypeLayout::read(call.host, element)?;
    let slot = buffer + elements_offset(&layout) + index * layout.stride;
    if index + 1 == count {
        let bytes = call
            .host
            .read(value, layout.checked_size()?)
            .ok_or_else(|| format!("Swift value outside mapped memory at {value:#x}."))?;
        call.host.write(slot, &bytes)?;
        call.x[0] = buffer;
        return Ok(Outcome::Return);
    }
    copy_value(
        state,
        call,
        (&layout, element),
        slot,
        value,
        repeat_next,
        vec![buffer, element, index + 1, count, value],
    )
}

/// The Element metadata these functions take, or Array metadata's element.
fn element_metadata(layout: &Layout, host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    if host.read_u64(metadata)? == STRUCT_METADATA_KIND && host.read_u64(metadata + 8)? == layout.array_descriptor {
        return host.read_u64(metadata + 16);
    }
    Ok(metadata)
}

fn return_buffer(_: &mut SwiftState, call: &mut SwiftCall<'_>, data: &[u64]) -> Result<Outcome, String> {
    call.x[0] = data[0];
    Ok(Outcome::Return)
}

/// `Array.subscript.modify`: x0 the coroutine's frame buffer, x1 the index,
/// x2 Element metadata, x20 the array by address. Returns the continuation in
/// x0 and the element's address in x1. A shared buffer of trivial elements is
/// copied first; one of other elements is unsupported.
fn modify(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [index, metadata, array] = [call.x[1], call.x[2], call.x[20]];
    let element = element_metadata(&state.collections.layout, call.host, metadata)?;
    let layout = TypeLayout::read(call.host, element)?;
    let mut buffer = native_buffer(call.host.read_u64(array)?)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    if index >= count {
        return Err(format!(
            "Fatal error: Index out of range (Array subscript index {}, count {count}).",
            index as i64
        ));
    }
    if !super::growth::is_unique(call.host, buffer)? {
        if !layout.is_pod() {
            return Err("Array.subscript.modify on a shared array of non-trivial elements is unsupported.".into());
        }
        let copy = super::growth::allocate_buffer(state, call.host, element, &layout, count)?;
        call.host.write_u64(copy + abi::ARRAY_COUNT_OFFSET, count)?;
        let bytes = usize::try_from(count * layout.stride).map_err(|_| "Swift array overflow.")?;
        let elements = call
            .host
            .read(buffer + elements_offset(&layout), bytes)
            .ok_or("Swift array elements outside mapped memory.")?;
        call.host.write(copy + elements_offset(&layout), &elements)?;
        super::growth::drop_shared_reference(call.host, buffer)?;
        call.host.write_u64(array, copy)?;
        buffer = copy;
    }
    call.x[0] = state
        .stub_address(MODIFY_END)
        .ok_or("Missing the Array modify continuation.")?;
    call.x[1] = buffer + elements_offset(&layout) + index * layout.stride;
    Ok(Outcome::Return)
}
