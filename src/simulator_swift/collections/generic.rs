//! Generic `Collection` code that Swift 6 emits into clients, such as the
//! typed-throws `map` (`@_alwaysEmitIntoClient`): `Collection`'s `count`,
//! `startIndex`, `endIndex`, `formIndex(after:)`, and `subscript` read
//! coroutine through their dispatch thunks, `_expectEnd(of:is:)`,
//! `swift_getAssociatedTypeWitness` for `Element` and `Index`, and the
//! `ContiguousArray` the result is built in, which `Array(_:)` then adopts.
//!
//! These work on `Array` (and `ContiguousArray`, whose layout and metadata are
//! the same as `Array`'s with `$ss15ContiguousArrayVMn` as the descriptor) and
//! on native `Dictionary` storage, whose `Element` is `(key: Key, value:
//! Value)`; other conforming types report the gap. Array indices are `Int`
//! offsets, and Dictionary indices `Int` bucket offsets. A Dictionary element
//! has no address of its own, so the read coroutine lays one out in memory
//! that its continuation frees.

use super::*;

const SEQUENCE_REQUIREMENTS_BASE: &str = "_$sSTTL";
const COLLECTION_REQUIREMENTS_BASE: &str = "_$sSlTL";
const ELEMENT: &str = "_$s7ElementSTTl";
const INDEX: &str = "_$s5IndexSlTl";
pub(super) const GET_ASSOCIATED_TYPE: &str = "_swift_getAssociatedTypeWitness";
const INT_METADATA: &str = "_$sSiN";

pub(super) const COUNT: &str = "_$sSl5countSivgTj";
pub(super) const START_INDEX: &str = "_$sSl10startIndex0B0QzvgTj";
pub(super) const END_INDEX: &str = "_$sSl8endIndex0B0QzvgTj";
pub(super) const FORM_INDEX_AFTER: &str = "_$sSl9formIndex5aftery0B0Qzz_tFTj";
pub(super) const SUBSCRIPT_READ: &str = "_$sSly7ElementQz5IndexQzcirTj";
/// The continuation the read coroutine returns: nothing to clean up.
pub(super) const SUBSCRIPT_READ_END: &str = "$ycode_collection_read_end";
/// The continuation of a Dictionary read: frees the element it laid out,
/// whose address is in the coroutine's frame buffer.
pub(super) const DICTIONARY_READ_END: &str = "$ycode_dictionary_read_end";
pub(super) const EXPECT_END: &str = "_$ss10_expectEnd2of2isyx_5IndexQztSlRzlF";

pub(super) const CONTIGUOUS_DESCRIPTOR: &str = "_$ss15ContiguousArrayVMn";
pub(super) const CONTIGUOUS_ACCESSOR: &str = "_$ss15ContiguousArrayVMa";
pub(super) const CONTIGUOUS_INIT: &str = "_$ss15ContiguousArrayVAByxGycfC";
pub(super) const CONTIGUOUS_RESERVE: &str = "_$ss15ContiguousArrayV15reserveCapacityyySiF";
pub(super) const CONTIGUOUS_APPEND: &str = "_$ss15ContiguousArrayV6appendyyxnF";
const CONTIGUOUS_SEQUENCE_CONFORMANCE: &str = "_$ss15ContiguousArrayVyxGSTsMc";
/// `Array._allocateUninitialized(_:)`, the static form of
/// `_allocateUninitializedArray(_:)`.
pub(super) const ARRAY_ALLOCATE_UNINITIALIZED: &str =
    "_$sSa22_allocateUninitializedySayxG_SpyxGtSiFZ";

pub(super) const NAMES: [&str; 13] = [
    GET_ASSOCIATED_TYPE,
    DICTIONARY_READ_END,
    COUNT,
    START_INDEX,
    END_INDEX,
    FORM_INDEX_AFTER,
    SUBSCRIPT_READ,
    SUBSCRIPT_READ_END,
    EXPECT_END,
    CONTIGUOUS_ACCESSOR,
    CONTIGUOUS_INIT,
    CONTIGUOUS_RESERVE,
    CONTIGUOUS_APPEND,
];

/// Lays out the ContiguousArray descriptor and its Sequence conformance, and
/// the descriptors clients pass to `swift_getAssociatedTypeWitness`.
pub(super) fn install(data: &mut SwiftData, module: u64, sequence: u64) -> (u64, u64) {
    for name in [SEQUENCE_REQUIREMENTS_BASE, COLLECTION_REQUIREMENTS_BASE, ELEMENT, INDEX] {
        data.symbol(name, 8);
    }
    let descriptor = collection_struct_descriptor(
        data,
        module,
        CONTIGUOUS_DESCRIPTOR,
        b"ContiguousArray",
        CONTIGUOUS_ACCESSOR,
        1,
    );
    let table = data.anonymous(8 * (1 + SEQUENCE_WITNESS_SLOTS as usize));
    let unsupported = data.stub(ARRAY_SEQUENCE_WITNESS);
    for slot in 1..=SEQUENCE_WITNESS_SLOTS {
        data.set_u64(table + 8 * slot, unsupported);
    }
    let conformance = conformance(data, CONTIGUOUS_SEQUENCE_CONFORMANCE, sequence, descriptor, table);
    data.stub(SUBSCRIPT_READ_END);
    data.stub(DICTIONARY_READ_END);
    (descriptor, conformance)
}

/// Whether `table` is Array's `Collection` witness table.
fn is_array_collection(state: &SwiftState, host: &dyn SwiftHost, table: u64) -> Result<bool, String> {
    let layout = &state.collections.layout;
    Ok(table == layout.collection_table || host.read_u64(table)? == layout.collection_conformance)
}

/// Whether `table` is Dictionary's `Collection` (or `Sequence`) conformance.
fn is_dictionary(state: &SwiftState, host: &dyn SwiftHost, table: u64) -> Result<bool, String> {
    if is_array_collection(state, host, table)? {
        return Ok(false);
    }
    super::super::hashed::is_collection(state, host, table)
}

/// The native buffer of the Array at `self_address`, after checking that the
/// table is Array's `Collection` conformance and `metadata` an Array.
fn array_buffer(
    state: &SwiftState,
    host: &dyn SwiftHost,
    metadata: u64,
    table: u64,
    self_address: u64,
    what: &str,
) -> Result<u64, String> {
    if !is_array_collection(state, host, table)? {
        return Err(format!("Collection.{what} is only supported for Array."));
    }
    array_element(&state.collections.layout, host, metadata)?;
    native_buffer(host.read_u64(self_address)?)
}

fn array_count(host: &dyn SwiftHost, buffer: u64) -> Result<u64, String> {
    host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)
}

/// ContiguousArray<Element> metadata, like [`array_metadata`].
fn contiguous_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    element: u64,
) -> Result<u64, String> {
    if element == 0 {
        return Err("ContiguousArray metadata requested for a null element type.".into());
    }
    if let Some(&metadata) = state.collections.contiguous_metadata.get(&element) {
        return Ok(metadata);
    }
    let layout = state.collections.layout;
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, layout.array_vwt)?;
    host.write_u64(metadata, STRUCT_METADATA_KIND)?;
    host.write_u64(metadata + 8, layout.contiguous_descriptor)?;
    host.write_u64(metadata + 16, element)?;
    host.write(metadata + 24, &0_u32.to_le_bytes())?;
    state.collections.contiguous_metadata.insert(element, metadata);
    Ok(metadata)
}

pub(super) fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    match call.name {
        // (request, table, conforming type, requirements base, associated type).
        GET_ASSOCIATED_TYPE => {
            let [table, conforming, associated] = [call.x[1], call.x[2], call.x[4]];
            let layout = state.collections.layout;
            let conformance = call.host.read_u64(table)?;
            if is_dictionary(state, call.host, table)? {
                let values = super::super::hashed::is_values(state, table);
                let metadata = if values && Some(associated) == state.data_symbol(ELEMENT) {
                    super::super::hashed::values_element(call.host, conforming)?
                } else if Some(associated) == state.data_symbol(ELEMENT) {
                    super::super::hashed::element_metadata(state, call.host, conforming)?
                } else if Some(associated) == state.data_symbol(INDEX) {
                    state.data_symbol(INT_METADATA).ok_or("Missing Int metadata.")?
                } else {
                    return Err(format!(
                        "Unsupported Dictionary associated type descriptor {associated:#x}."
                    ));
                };
                [call.x[0], call.x[1]] = [metadata, 0];
                return Ok(Outcome::Return);
            }
            let known = is_array_collection(state, call.host, table)?
                || conformance == layout.sequence_conformance
                || conformance == layout.contiguous_conformance;
            if !known {
                return super::super::casts::associated_type(state, call);
            }
            let metadata = if Some(associated) == state.data_symbol(ELEMENT) {
                array_element(&layout, call.host, conforming)?
            } else if Some(associated) == state.data_symbol(INDEX) {
                state.data_symbol(INT_METADATA).ok_or("Missing Int metadata.")?
            } else {
                return Err(format!("Unsupported associated type descriptor {associated:#x}."));
            };
            [call.x[0], call.x[1]] = [metadata, 0];
            Ok(Outcome::Return)
        }
        // x0 Self, x1 Self: Collection, x20 self by address.
        COUNT if is_dictionary(state, call.host, call.x[1])? => {
            let storage = call.host.read_u64(call.x[20])?;
            call.x[0] = super::super::hashed::collection_count(call.host, storage)?;
            Ok(Outcome::Return)
        }
        COUNT => {
            let buffer = array_buffer(state, call.host, call.x[0], call.x[1], call.x[20], "count")?;
            call.x[0] = array_count(call.host, buffer)?;
            Ok(Outcome::Return)
        }
        // The same, with the index into x8.
        START_INDEX | END_INDEX if is_dictionary(state, call.host, call.x[1])? => {
            let storage = call.host.read_u64(call.x[20])?;
            let index = if call.name == START_INDEX {
                super::super::hashed::occupied_from(call.host, storage, 0)?
            } else {
                super::super::hashed::end_index(call.host, storage)?
            };
            call.host.write_u64(call.x[8], index)?;
            Ok(Outcome::Return)
        }
        START_INDEX | END_INDEX => {
            let buffer = array_buffer(state, call.host, call.x[0], call.x[1], call.x[20], "startIndex")?;
            let index = if call.name == START_INDEX {
                0
            } else {
                array_count(call.host, buffer)?
            };
            call.host.write_u64(call.x[8], index)?;
            Ok(Outcome::Return)
        }
        // x0 the index (inout), x1 Self, x2 Self: Collection, x20 self.
        FORM_INDEX_AFTER if is_dictionary(state, call.host, call.x[2])? => {
            let storage = call.host.read_u64(call.x[20])?;
            let index = call.host.read_u64(call.x[0])?;
            let next = super::super::hashed::occupied_from(call.host, storage, index.saturating_add(1))?;
            call.host.write_u64(call.x[0], next)?;
            Ok(Outcome::Return)
        }
        FORM_INDEX_AFTER => {
            array_buffer(state, call.host, call.x[1], call.x[2], call.x[20], "formIndex(after:)")?;
            let index = call.host.read_u64(call.x[0])?;
            call.host.write_u64(call.x[0], index.wrapping_add(1))?;
            Ok(Outcome::Return)
        }
        // A read coroutine: x0 its frame buffer, x1 the index by address, x2 Self,
        // x3 Self: Collection, x20 self. Returns the continuation in x0 and the
        // element's address in x1; the caller copies the element out.
        SUBSCRIPT_READ if super::super::hashed::is_values(state, call.x[3]) => {
            let storage = call.host.read_u64(call.x[20])?;
            let bucket = call.host.read_u64(call.x[1])?;
            call.x[1] =
                super::super::hashed::value_address(call.host, call.x[2], storage, bucket)?;
            call.x[0] = state
                .stub_address(SUBSCRIPT_READ_END)
                .ok_or("Missing the Collection read continuation.")?;
            Ok(Outcome::Return)
        }
        SUBSCRIPT_READ if is_dictionary(state, call.host, call.x[3])? => {
            let [frame, metadata, self_address] = [call.x[0], call.x[2], call.x[20]];
            let storage = call.host.read_u64(self_address)?;
            let bucket = call.host.read_u64(call.x[1])?;
            let element =
                super::super::hashed::borrow_element(state, call.host, metadata, storage, bucket)?;
            call.host.write_u64(frame, element)?;
            call.x[0] = state
                .stub_address(DICTIONARY_READ_END)
                .ok_or("Missing the Dictionary read continuation.")?;
            call.x[1] = element;
            Ok(Outcome::Return)
        }
        // x0 the frame buffer.
        DICTIONARY_READ_END => {
            let element = call.host.read_u64(call.x[0])?;
            call.host.free(element)?;
            Ok(Outcome::Return)
        }
        SUBSCRIPT_READ => {
            let [metadata, table, self_address] = [call.x[2], call.x[3], call.x[20]];
            let buffer = array_buffer(state, call.host, metadata, table, self_address, "subscript")?;
            let index = call.host.read_u64(call.x[1])? as i64;
            let count = array_count(call.host, buffer)? as i64;
            if !(0..count).contains(&index) {
                return Err(format!(
                    "Fatal error: Index out of range (Array subscript index {index}, count {count})."
                ));
            }
            let element = array_element(&state.collections.layout, call.host, metadata)?;
            let layout = TypeLayout::read(call.host, element)?;
            let end = state
                .stub_address(SUBSCRIPT_READ_END)
                .ok_or("Missing the Collection read continuation.")?;
            call.x[0] = end;
            call.x[1] = buffer + elements_offset(&layout) + index as u64 * layout.stride;
            Ok(Outcome::Return)
        }
        SUBSCRIPT_READ_END => Ok(Outcome::Return),
        // x0 the collection and x1 the index by address, x2 Self, x3 Self:
        // Collection: the index must be the end after a traversal.
        EXPECT_END if is_dictionary(state, call.host, call.x[3])? => {
            let storage = call.host.read_u64(call.x[0])?;
            let index = call.host.read_u64(call.x[1])?;
            if index != super::super::hashed::end_index(call.host, storage)? {
                return Err(
                    "Fatal error: invalid Collection: count differed in successive traversals".into(),
                );
            }
            Ok(Outcome::Return)
        }
        EXPECT_END => {
            let buffer = array_buffer(state, call.host, call.x[2], call.x[3], call.x[0], "_expectEnd")?;
            let index = call.host.read_u64(call.x[1])?;
            let count = array_count(call.host, buffer)?;
            if index != count {
                return Err(
                    "Fatal error: invalid Collection: count differed in successive traversals".into(),
                );
            }
            Ok(Outcome::Return)
        }
        // x0 the metadata request, x1 Element.
        CONTIGUOUS_ACCESSOR => {
            let metadata = contiguous_metadata(state, call.host, call.x[1])?;
            [call.x[0], call.x[1]] = [metadata, 0];
            Ok(Outcome::Return)
        }
        // x0 Element: an empty array.
        CONTIGUOUS_INIT => {
            call.x[0] = state.collections.layout.empty_storage;
            Ok(Outcome::Return)
        }
        // x0 the minimum capacity, x1 Self, x20 self (inout).
        CONTIGUOUS_RESERVE => growth::reserve_capacity(state, call),
        CONTIGUOUS_APPEND => growth::append(state, call),
        _ => Err(format!("{} is not a generic collection function.", call.name)),
    }
}

/// `Array.init<S: Sequence>(_:)` from a ContiguousArray, which shares its
/// buffer: x0 the source (owned, by address), x1 Element, x2 S. Returns `None`
/// for other sources.
pub(in crate::simulator_swift) fn array_from_contiguous(
    state: &SwiftState,
    call: &mut SwiftCall<'_>,
) -> Option<Result<Outcome, String>> {
    let [source, source_type] = [call.x[0], call.x[2]];
    let descriptor = call.host.read_u64(source_type + 8).ok()?;
    // An Array's buffer moves into the new Array as a ContiguousArray's does.
    let layout = &state.collections.layout;
    if descriptor != layout.contiguous_descriptor && descriptor != layout.array_descriptor {
        return None;
    }
    Some(call.host.read_u64(source).map(|buffer| {
        call.x[0] = buffer;
        Outcome::Return
    }))
}
