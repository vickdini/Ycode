//! Growing arrays and joining strings: `Array.append(_:)`, `Array.count`,
//! `Array._allocateBufferUninitialized(minimumCapacity:)`, and
//! `BidirectionalCollection.joined(separator:)` for `[String]`.
//!
//! `append` follows the stdlib's copy-on-write rule: it writes in place when the
//! buffer is uniquely referenced and has room, and otherwise moves (unique) or
//! copies (shared) the elements into a new buffer with twice the capacity.

use super::*;

pub(super) const APPEND: &str = "_$sSa6appendyyxnF";
pub(super) const COUNT: &str = "_$sSa5countSivg";
pub(super) const ALLOCATE_BUFFER: &str =
    "_$sSa28_allocateBufferUninitialized15minimumCapacitys06_ArrayB0VyxGSi_tFZ";
pub(super) const JOINED: &str = "_$sSKsSS7ElementRtzrlE6joined9separatorS2S_tF";
pub(super) const BIDIRECTIONAL_CONFORMANCE: &str = "_$sSayxGSKsMc";
pub(super) const BIDIRECTIONAL_PROTOCOL: &str = "_$sSKMp";
pub(super) const ARRAY_BIDIRECTIONAL_WITNESS: &str = "_ycode$sSayxGSKsWP.unsupported";

/// `InlineRefCounts`: strong extra references above bit 33, and the bit that marks
/// immortal objects and side tables.
const STRONG_EXTRA_SHIFT: u64 = 33;
const STRONG_EXTRA_MASK: u64 = (1 << 30) - 1;
const USE_SLOW_RC: u64 = 1 << 63;

/// Whether only one reference holds the native object, as `isUniquelyReferenced`
/// checks before an array writes in place. Immortal buffers never are.
pub(super) fn is_unique(host: &dyn SwiftHost, object: u64) -> Result<bool, String> {
    let bits = host.read_u64(object + 8)?;
    Ok(bits & USE_SLOW_RC == 0 && (bits >> STRONG_EXTRA_SHIFT) & STRONG_EXTRA_MASK == 0)
}

/// Drops one strong reference to a buffer that [`is_unique`] found shared, so
/// it can't be the last. Immortal buffers keep theirs.
pub(super) fn drop_shared_reference(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    let bits = host.read_u64(object + 8)?;
    if bits & USE_SLOW_RC == 0 && (bits >> STRONG_EXTRA_SHIFT) & STRONG_EXTRA_MASK != 0 {
        host.write_u64(object + 8, bits - (1 << STRONG_EXTRA_SHIFT))?;
    }
    Ok(())
}

/// Allocates a native buffer for `capacity` elements holding none yet.
pub(super) fn allocate_buffer(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    element: u64,
    layout: &TypeLayout,
    capacity: u64,
) -> Result<u64, String> {
    let size = layout
        .stride
        .max(1)
        .checked_mul(capacity)
        .and_then(|bytes| bytes.checked_add(elements_offset(layout)))
        .filter(|size| *size <= 1 << 26)
        .ok_or("Swift array exceeds the size budget.")?;
    let buffer = abi::alloc_object(host, state.collections.layout.storage_metadata, size)?;
    host.write_u64(buffer + abi::ARRAY_COUNT_OFFSET, 0)?;
    let verbatim = u64::from(is_class_metadata(host, element)?);
    host.write_u64(
        buffer + abi::ARRAY_CAPACITY_OFFSET,
        (capacity << 1) | verbatim,
    )?;
    Ok(buffer)
}

/// `Array._allocateBufferUninitialized(minimumCapacity:)`: x0 the capacity, x1
/// Element metadata. Returns an empty buffer; the caller sets the count.
pub(super) fn allocate_buffer_uninitialized(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [capacity, element] = [call.x[0], call.x[1]];
    if capacity as i64 <= 0 {
        call.x[0] = state.collections.layout.empty_storage;
        return Ok(Outcome::Return);
    }
    let layout = TypeLayout::read(call.host, element)?;
    call.x[0] = allocate_buffer(state, call.host, element, &layout, capacity)?;
    Ok(Outcome::Return)
}

/// `Array.count`: x0 the buffer, x1 Array metadata.
pub(super) fn count(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let buffer = native_buffer(call.x[0])?;
    call.x[0] = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    Ok(Outcome::Return)
}

/// `Array.append(_:)`: x0 the element to take, x1 Array metadata, x20 the array.
/// `ContiguousArray.reserveCapacity(_:)`: x0 the minimum capacity, x1 Self, x20
/// self (inout). Moves a unique buffer's elements, or copies plain-data ones,
/// into a buffer with room for at least that many.
pub(super) fn reserve_capacity(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [minimum, metadata, array] = [call.x[0], call.x[1], call.x[20]];
    let element = array_element(&state.collections.layout, call.host, metadata)?;
    let layout = TypeLayout::read(call.host, element)?;
    let buffer = native_buffer(call.host.read_u64(array)?)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    let capacity = call.host.read_u64(buffer + abi::ARRAY_CAPACITY_OFFSET)? >> 1;
    let empty = buffer == state.collections.layout.empty_storage;
    let unique = !empty && is_unique(call.host, buffer)?;
    if minimum as i64 <= 0 || (unique && capacity >= minimum) {
        return Ok(Outcome::Return);
    }
    if count > 0 && !(unique && layout.flags & VW_IS_NON_BITWISE_TAKABLE == 0) && !layout.is_pod() {
        return Err("ContiguousArray.reserveCapacity of a shared array of non-trivial elements is unsupported.".into());
    }
    let grown = allocate_buffer(state, call.host, element, &layout, minimum.max(count))?;
    let offset = elements_offset(&layout);
    let bytes = usize::try_from(count * layout.stride).map_err(|_| "Swift array overflow.")?;
    if bytes > 0 {
        let moved = call
            .host
            .read(buffer + offset, bytes)
            .ok_or("Swift array elements outside mapped memory.")?;
        call.host.write(grown + offset, &moved)?;
    }
    call.host.write_u64(grown + abi::ARRAY_COUNT_OFFSET, count)?;
    call.host.write_u64(array, grown)?;
    if empty {
        return Ok(Outcome::Return);
    }
    if unique {
        // The elements moved out; free the old storage without destroying them.
        super::super::runtime::dealloc_host_object(state, call.host, buffer)?;
        return Ok(Outcome::Return);
    }
    // Plain-data elements were copied; drop this array's reference to the old buffer.
    Ok(Outcome::Call {
        target: state.collections.layout.release,
        args: vec![buffer],
        context: None,
        resume: finish,
        data: Vec::new(),
    })
}

pub(super) fn append(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, metadata, array] = [call.x[0], call.x[1], call.x[20]];
    let element = array_element(&state.collections.layout, call.host, metadata)?;
    let layout = TypeLayout::read(call.host, element)?;
    if layout.flags & VW_IS_NON_BITWISE_TAKABLE != 0 {
        return Err("Array.append of elements that are not bitwise takable is unsupported.".into());
    }
    let buffer = native_buffer(call.host.read_u64(array)?)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    let capacity = call.host.read_u64(buffer + abi::ARRAY_CAPACITY_OFFSET)? >> 1;
    let empty = buffer == state.collections.layout.empty_storage;
    let unique = !empty && is_unique(call.host, buffer)?;
    if unique && count < capacity {
        return store_appended(call.host, buffer, &layout, value, count);
    }
    let grown = allocate_buffer(
        state,
        call.host,
        element,
        &layout,
        (capacity * 2).max(count + 1),
    )?;
    let offset = elements_offset(&layout);
    let bytes = usize::try_from(count * layout.stride).map_err(|_| "Swift array overflow.")?;
    if unique || layout.is_pod() {
        if bytes > 0 {
            let moved = call
                .host
                .read(buffer + offset, bytes)
                .ok_or("Swift array elements outside mapped memory.")?;
            call.host.write(grown + offset, &moved)?;
        }
        call.host.write_u64(array, grown)?;
        if unique {
            // The elements moved out; free the old storage without destroying them.
            super::super::runtime::dealloc_host_object(state, call.host, buffer)?;
            return store_appended(call.host, grown, &layout, value, count);
        }
        return release_shared(state, call, buffer, grown, &layout, value, count);
    }
    // A shared buffer of non-trivial elements: copy each with its witness.
    call.host.write_u64(array, grown)?;
    copy_next(state, call, &[buffer, grown, element, 0, count, value])
}

/// Copies element `index` of a shared buffer into the grown one, then the next.
fn copy_next(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [old, grown, element, index, count, value] = data[..] else {
        return Err("Corrupt Array.append continuation.".into());
    };
    let layout = TypeLayout::read(call.host, element)?;
    if index == count {
        return release_shared(state, call, old, grown, &layout, value, count);
    }
    let offset = elements_offset(&layout) + index * layout.stride;
    copy_value(
        state,
        call,
        (&layout, element),
        grown + offset,
        old + offset,
        copy_next,
        vec![old, grown, element, index + 1, count, value],
    )
}

/// Drops this array's reference to the shared buffer it copied from, then stores
/// the new element.
fn release_shared(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    old: u64,
    grown: u64,
    layout: &TypeLayout,
    value: u64,
    count: u64,
) -> Result<Outcome, String> {
    store_appended(call.host, grown, layout, value, count)?;
    if old == state.collections.layout.empty_storage {
        return Ok(Outcome::Return);
    }
    Ok(Outcome::Call {
        target: state.collections.layout.release,
        args: vec![old],
        context: None,
        resume: finish,
        data: Vec::new(),
    })
}

/// Moves the element into slot `count` and counts it.
fn store_appended(
    host: &mut dyn SwiftHost,
    buffer: u64,
    layout: &TypeLayout,
    value: u64,
    count: u64,
) -> Result<Outcome, String> {
    let size = layout.checked_size()?;
    let slot = buffer + elements_offset(layout) + count * layout.stride;
    let bytes = host
        .read(value, size)
        .ok_or_else(|| format!("Swift value outside mapped memory at {value:#x}."))?;
    host.write(slot, &bytes)?;
    host.write_u64(buffer + abi::ARRAY_COUNT_OFFSET, count + 1)?;
    Ok(Outcome::Return)
}

/// `BidirectionalCollection.joined(separator:)` where `Element == String`: x0/x1
/// the separator, x2 Self metadata, x3 Self: BidirectionalCollection, x20 self.
/// Supports Array.
pub(super) fn joined(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let separator = abi::read_string(call.host, [call.x[0], call.x[1]])?;
    array_element(&state.collections.layout, call.host, call.x[2])?;
    let buffer = native_buffer(call.host.read_u64(call.x[20])?)?;
    let elements = abi::read_array(call.host, buffer, 16)?;
    let mut text = Vec::new();
    for (index, chunk) in elements.chunks(16).enumerate() {
        if index > 0 {
            text.extend_from_slice(&separator);
        }
        let word = |i: usize| u64::from_le_bytes(chunk[i * 8..i * 8 + 8].try_into().unwrap());
        text.extend_from_slice(&abi::read_string(call.host, [word(0), word(1)])?);
    }
    [call.x[0], call.x[1]] = abi::make_string(call.host, &text)?;
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::*;
    use super::*;

    fn string_array(state: &mut SwiftState, host: &mut TestHost, items: &[&str]) -> u64 {
        let mut bytes = Vec::new();
        for item in items {
            let [low, high] = abi::make_string(host, item.as_bytes()).unwrap();
            bytes.extend_from_slice(&low.to_le_bytes());
            bytes.extend_from_slice(&high.to_le_bytes());
        }
        let storage = state.collections.layout.storage_metadata;
        abi::alloc_array(host, storage, 16, items.len() as u64, &bytes).unwrap()
    }

    #[test]
    fn append_grows_unique_and_shared_buffers_and_joins_strings() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let string = state.data_symbol("_$sSSN").unwrap();
        let metadata = array_metadata(&mut state, &mut host, string).unwrap();
        let empty = state.collections.layout.empty_storage;
        let array = host.alloc(8).unwrap();
        host.write_u64(array, empty).unwrap();
        let element = host.alloc(16).unwrap();
        let mut x = [0; 32];
        for word in ["one", "two", "three"] {
            let value = abi::make_string(&mut host, word.as_bytes()).unwrap();
            host.write_u64(element, value[0]).unwrap();
            host.write_u64(element + 8, value[1]).unwrap();
            x[0] = element;
            x[1] = metadata;
            x[20] = array;
            run_guest(&mut state, &mut host, APPEND, &mut x, &mut |_, _, _| {}).unwrap();
        }
        let buffer = host.read_u64(array).unwrap();
        assert_ne!(buffer, empty, "append leaves the empty singleton");
        assert_eq!(host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET).unwrap(), 3);
        assert!(host.read_u64(buffer + abi::ARRAY_CAPACITY_OFFSET).unwrap() >> 1 >= 3);

        // A second reference makes the next append copy into a new buffer.
        host.write_u64(buffer + 8, host.read_u64(buffer + 8).unwrap() + (1 << 33))
            .unwrap();
        let value = abi::make_string(&mut host, b"four").unwrap();
        host.write_u64(element, value[0]).unwrap();
        host.write_u64(element + 8, value[1]).unwrap();
        let mut released = Vec::new();
        x[0] = element;
        x[1] = metadata;
        x[20] = array;
        run_guest(
            &mut state,
            &mut host,
            APPEND,
            &mut x,
            &mut |target, x, _| {
                released.push((target, x[0]));
            },
        )
        .unwrap();
        let copy = host.read_u64(array).unwrap();
        assert_ne!(copy, buffer, "a shared buffer is copied");
        assert_eq!(host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET).unwrap(), 3);
        assert_eq!(host.read_u64(copy + abi::ARRAY_COUNT_OFFSET).unwrap(), 4);

        let mut x = [0; 32];
        x[20] = array;
        [x[0], x[1]] = abi::make_string(&mut host, b", ").unwrap();
        x[2] = metadata;
        run_guest(&mut state, &mut host, JOINED, &mut x, &mut |_, _, _| {}).unwrap();
        let joined = abi::read_string(&host, [x[0], x[1]]).unwrap();
        assert_eq!(joined, b"one, two, three, four");

        let words = string_array(&mut state, &mut host, &["a", "b"]);
        let mut x = [0; 32];
        x[0] = words;
        x[1] = metadata;
        run_guest(&mut state, &mut host, COUNT, &mut x, &mut |_, _, _| {}).unwrap();
        assert_eq!(x[0], 2);

        let int = state.data_symbol("_$sSiN").unwrap();
        let mut x = [0; 32];
        x[0] = 4;
        x[1] = int;
        run_guest(
            &mut state,
            &mut host,
            ALLOCATE_BUFFER,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(
            host.read_u64(x[0] + abi::ARRAY_CAPACITY_OFFSET).unwrap() >> 1,
            4
        );
        assert_eq!(host.read_u64(x[0] + abi::ARRAY_COUNT_OFFSET).unwrap(), 0);
    }
}
