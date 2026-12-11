//! Array allocation and access, Sequence and Collection conformances, and Hashable,
//! Equatable, and RawRepresentable support.
//!
//! Layouts follow the arm64 Swift 5 ABI (include/swift/ABI/Metadata.h):
//!
//! - `Array<Element>` is one pointer to a native `_ContiguousArrayStorage` buffer:
//!   heap header (16 bytes), count at +16, `capacity << 1 | bridgedVerbatim` at +24,
//!   elements at +32 rounded up to the element alignment. Empty arrays point to
//!   `__swiftEmptyArrayStorage`.
//! - `Array<Element>` metadata (from `$sSaMa` or [`array_metadata`]) is generic struct
//!   metadata: VWT at -8, kind 0x200 at +0, `$sSaMn` at +8, Element metadata at +16
//!   and a one-entry `u32` field offset vector at +24.
//! - `$sSayxGSlsMc` and `$sSayxGs23CustomStringConvertiblesMc` are protocol
//!   conformance descriptors with flags 0: a direct type descriptor reference to
//!   `$sSaMn`, no conditional requirements, no resilient witnesses and no generic
//!   witness table. Their witness table pattern is the complete table shared by every
//!   element type, so `swift_getWitnessTable` returns the pattern unchanged, as the
//!   Swift runtime does for conformances without a generic witness table.
//! - Protocol descriptors list their requirements in witness table order; method,
//!   base conformance, and associated type descriptor symbols point into those lists.

use std::collections::HashMap;

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

mod algorithms;
mod builtin;
mod generic;
mod growth;
mod ranges;
pub(super) use ranges::POD_WITNESSES;

const ALLOCATE_UNINITIALIZED: &str = "_$ss27_allocateUninitializedArrayySayxG_BptBwlF";
const ARRAY_ACCESSOR: &str = "_$sSaMa";
const ARRAY_SUBSCRIPT: &str = "_$sSayxSicig";
const COLLECTION_FIRST: &str = "_$sSlsE5first7ElementQzSgvg";
const COLLECTION_IS_EMPTY: &str = "_$sSlsE7isEmptySbvg";
const MAKE_INDEXING_ITERATOR: &str = "_$sSlss16IndexingIteratorVyxG0B0RtzrlE04makeB0ACyF";
const INDEXING_ITERATOR_NEXT: &str = "_$ss16IndexingIteratorV4next7ElementQzSgyF";
const INDEXING_ITERATOR_ACCESSOR: &str = "_$ss16IndexingIteratorVMa";
const INDEXING_ITERATOR_DESCRIPTOR: &str = "_$ss16IndexingIteratorVMn";
const INDEXING_ITERATOR_SIZE: usize = 16;
const ITERATOR_WITNESSES: [&str; 8] = [
    "_ycode$ss16IndexingIteratorVWV.initializeBufferWithCopyOfBuffer",
    "_ycode$ss16IndexingIteratorVWV.destroy",
    "_ycode$ss16IndexingIteratorVWV.initializeWithCopy",
    "_ycode$ss16IndexingIteratorVWV.assignWithCopy",
    "_ycode$ss16IndexingIteratorVWV.initializeWithTake",
    "_ycode$ss16IndexingIteratorVWV.assignWithTake",
    "_ycode$ss16IndexingIteratorVWV.getEnumTagSinglePayload",
    "_ycode$ss16IndexingIteratorVWV.storeEnumTagSinglePayload",
];

const ALL_SATISFY: &str = "_$sSTsE10allSatisfyyS2b7ElementQzKXEKF";
const RAW_HASH_VALUE: &str = "_$sSYsSHRzSH8RawValueSYRpzrlE04hashB0Sivg";
const RAW_RAW_HASH: &str = "_$sSYsSHRzSH8RawValueSYRpzrlE08_rawHashB04seedS2i_tF";
const RAW_HASH_INTO: &str = "_$sSYsSHRzSH8RawValueSYRpzrlE4hash4intoys6HasherVz_tF";
const RAW_EQUALS: &str = "_$ss2eeoiySbx_xtSYRzSQ8RawValueRpzlF";
/// `Hashable._rawHashValue(seed:)` default implementation.
const HASHABLE_RAW_HASH: &str = "_$sSHsE13_rawHashValue4seedS2i_tF";
/// `[A]: CustomStringConvertible` witness for `description`.
const ARRAY_DESCRIPTION: &str = "_$sSayxGs23CustomStringConvertiblessADP11descriptionSSvgTW";
const ARRAY_COLLECTION_WITNESS: &str = "_ycode$sSayxGSlsWP.unsupported";
const STORAGE_DEINIT: &str = "_$ss23_ContiguousArrayStorageCfD";
/// `_ContiguousArrayStorage<Element>`'s nominal type descriptor and metadata
/// accessor, for code that allocates array buffers itself (Swift 5.9 inlines
/// `_allocateUninitializedArray`, looking the class up by mangled name).
const STORAGE_DESCRIPTOR: &str = "_$ss23_ContiguousArrayStorageCMn";
const STORAGE_ACCESSOR: &str = "_$ss23_ContiguousArrayStorageCMa";

const VWT_INIT_BUFFER: &str = "_ycode$sSaWV.initializeBufferWithCopyOfBuffer";
const VWT_DESTROY: &str = "_ycode$sSaWV.destroy";
const VWT_INIT_COPY: &str = "_ycode$sSaWV.initializeWithCopy";
const VWT_ASSIGN_COPY: &str = "_ycode$sSaWV.assignWithCopy";
const VWT_INIT_TAKE: &str = "_ycode$sSaWV.initializeWithTake";
const VWT_ASSIGN_TAKE: &str = "_ycode$sSaWV.assignWithTake";
const VWT_GET_TAG: &str = "_ycode$sSaWV.getEnumTagSinglePayload";
const VWT_STORE_TAG: &str = "_ycode$sSaWV.storeEnumTagSinglePayload";

pub(super) const EMPTY_ARRAY_STORAGE: &str = "__swiftEmptyArrayStorage";
pub(super) const ARRAY_DESCRIPTOR: &str = "_$sSaMn";
const COLLECTION_CONFORMANCE: &str = "_$sSayxGSlsMc";
const SEQUENCE_CONFORMANCE: &str = "_$sSayxGSTsMc";
const SEQUENCE_PROTOCOL: &str = "_$sSTMp";
const ARRAY_SEQUENCE_WITNESS: &str = "_ycode$sSayxGSTsWP.unsupported";
const DESCRIPTION_CONFORMANCE: &str = "_$sSayxGs23CustomStringConvertiblesMc";
const SWIFT_MODULE: &str = "_$ssMXM";
const CSC_PROTOCOL: &str = "_$ss23CustomStringConvertibleMp";
const CSC_DESCRIPTION: &str = "_$ss23CustomStringConvertibleP11descriptionSSvgTq";

/// Witness table slots (requirement index + 1 for the conformance descriptor).
const HASHABLE_HASH_INTO_SLOT: u64 = 3;
const EQUATABLE_EQUALS_SLOT: u64 = 1;
const RAW_VALUE_TYPE_SLOT: u64 = 1;
const RAW_VALUE_GETTER_SLOT: u64 = 3;

/// Value witness table indices and flags.
const VW_DESTROY: usize = 1;
const VW_INIT_WITH_COPY: usize = 2;
const VW_STORE_TAG: usize = 7;
const VWT_SIZE: usize = 88;
const VW_ALIGNMENT_MASK: u32 = 0xff;
const VW_IS_NON_POD: u32 = 0x1_0000;
const VW_IS_NON_BITWISE_TAKABLE: u32 = 0x10_0000;

const STRUCT_METADATA_KIND: u64 = 0x200;
/// Swift heap pointers below this value are extra inhabitants. Darwin arm64 reserves
/// 4 GiB, but the simulator heap lives lower, so only the null page is used here.
const LEAST_VALID_POINTER: u64 = 0x1000;
const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;
/// `InlineRefCounts` of an immortal object: strong extra count 2, the immortal mask,
/// and UseSlowRC.
const IMMORTAL_REFCOUNT: u64 = (2 << 33) | 0xffff_ffff | (1 << 63);
const STRONG_EXTRA_REFCOUNT_ONE: u64 = 1 << 33;
/// `_BridgeStorage` bits that mark a non-native (Objective-C) array buffer.
const NON_NATIVE_ARRAY_BITS: u64 = 0xc000_0000_0000_0000;

/// Context descriptor flags.
const PROTOCOL_FLAGS: u32 = 0x43 | (1 << 16) | (1 << 17); // unique, non-class, resilient
const GENERIC_STRUCT_FLAGS: u32 = 0x11 | 0x40 | 0x80; // struct, unique, generic
/// Protocol requirement flags.
const REQ_BASE_PROTOCOL: u32 = 0x00;
const REQ_METHOD: u32 = 0x01;
const REQ_INIT: u32 = 0x02;
const REQ_INSTANCE_GETTER: u32 = 0x13;
const REQ_INSTANCE_METHOD: u32 = 0x11;
const REQ_ASSOCIATED_TYPE: u32 = 0x07;
/// Generic requirement: protocol conformance with a key argument.
const GENERIC_REQ_PROTOCOL_KEY: u32 = 0x80;

/// Collection witness table slots after the conformance descriptor. Guest code only
/// hands the table to host functions such as `first`, so the entries report a gap.
pub(super) const COLLECTION_WITNESS_SLOTS: u64 = 40;
/// Slots in Array's Sequence witness table, which only host functions use.
pub(super) const SEQUENCE_WITNESS_SLOTS: u64 = 16;

#[derive(Default)]
pub struct State {
    /// `Array<Element>` metadata per element metadata.
    metadata: HashMap<u64, u64>,
    /// `ContiguousArray<Element>` metadata per element metadata.
    contiguous_metadata: HashMap<u64, u64>,
    indexing_iterators: HashMap<u64, u64>,
    /// `Range<Bound>` metadata per Bound metadata.
    ranges: HashMap<u64, u64>,
    layout: Layout,
    /// `allSatisfy` calls waiting for their predicate, by job id.
    predicates: HashMap<u64, Predicate>,
    next_job: u64,
}

/// An `allSatisfy` over an array: the closure and the elements left to test.
struct Predicate {
    function: u64,
    context: u64,
    elements: u64,
    stride: u64,
    count: u64,
    next: u64,
    /// The caller's x20, restored on return.
    saved_self: u64,
}

/// Addresses laid out by [`install`].
#[derive(Default, Clone, Copy)]
struct Layout {
    empty_storage: u64,
    storage_metadata: u64,
    array_vwt: u64,
    array_descriptor: u64,
    indexing_iterator_descriptor: u64,
    indexing_iterator_vwt: u64,
    release: u64,
    collection_conformance: u64,
    collection_table: u64,
    sequence_conformance: u64,
    contiguous_descriptor: u64,
    contiguous_conformance: u64,
    range_descriptor: u64,
    range_vwt: u64,
    range_iterator_vwt: u64,
    range_conformance: u64,
    uint32_metadata: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = swift_module(data);

    // Equatable: [==]
    let equatable = protocol(
        data,
        "_$sSQMp",
        module,
        b"Equatable",
        None,
        &[],
        &[(REQ_METHOD, 0)],
    );
    data.alias("_$sSQ2eeoiySbx_xtFZTq", requirement(equatable, 0, 0));

    // Hashable: [base Equatable, hashValue, hash(into:), _rawHashValue(seed:)]
    let raw_hash_default = data.stub(HASHABLE_RAW_HASH);
    let hashable = protocol(
        data,
        "_$sSHMp",
        module,
        b"Hashable",
        None,
        &[equatable],
        &[
            (REQ_BASE_PROTOCOL, 0),
            (REQ_INSTANCE_GETTER, 0),
            (REQ_INSTANCE_METHOD, 0),
            (REQ_INSTANCE_METHOD, raw_hash_default),
        ],
    );
    // Strings installs Int's conformances first, before these protocols exist.
    for (conformance, protocol) in [
        ("_$sSiSQsMc", equatable),
        ("_$sSiSHsMc", hashable),
        ("_$sSSSQsMc", equatable),
        ("_$sSSSHsMc", hashable),
        ("_$sSbSQsMc", equatable),
        ("_$sSbSHsMc", hashable),
        ("_$sSdSQsMc", equatable),
        ("_$sSdSHsMc", hashable),
    ] {
        if let Some(conformance) = data.existing(conformance) {
            data.set_relative(conformance, protocol);
        }
    }
    data.alias("_$sSHSQTb", requirement(hashable, 1, 0));
    data.alias("_$sSH9hashValueSivgTq", requirement(hashable, 1, 1));
    data.alias(
        "_$sSH4hash4intoys6HasherVz_tFTq",
        requirement(hashable, 1, 2),
    );
    data.alias(
        "_$sSH13_rawHashValue4seedS2i_tFTq",
        requirement(hashable, 1, 3),
    );

    // RawRepresentable: [associated type RawValue, init(rawValue:), rawValue getter]
    let raw_representable = protocol(
        data,
        "_$sSYMp",
        module,
        b"RawRepresentable",
        Some(b"RawValue"),
        &[],
        &[
            (REQ_ASSOCIATED_TYPE, 0),
            (REQ_INIT, 0),
            (REQ_INSTANCE_GETTER, 0),
        ],
    );
    data.alias("_$s8RawValueSYTl", requirement(raw_representable, 0, 0));
    // The requirements base descriptor, one requirement before the first.
    data.alias("_$sSYTL", requirement(raw_representable, 0, 0) - 8);
    data.alias(
        "_$sSY8rawValuexSg03RawB0Qz_tcfCTq",
        requirement(raw_representable, 0, 1),
    );
    data.alias(
        "_$sSY8rawValue03RawB0QzvgTq",
        requirement(raw_representable, 0, 2),
    );

    // The protocols of the conformances the Clang importer synthesizes for
    // imported option sets and newtypes, whose requirements their resilient
    // witnesses name. Ycode answers their dispatch thunks and defaults
    // itself (option_sets.rs); these give the witness tables their shape.
    let array_literal = protocol(
        data,
        "_$ss25ExpressibleByArrayLiteralMp",
        module,
        b"ExpressibleByArrayLiteral",
        Some(b"ArrayLiteralElement"),
        &[],
        &[(REQ_ASSOCIATED_TYPE, 0), (REQ_INIT, 0)],
    );
    data.alias("_$s19ArrayLiteralElements013ExpressibleByaB0PTl", requirement(array_literal, 0, 0));
    data.alias("_$ss25ExpressibleByArrayLiteralTL", requirement(array_literal, 0, 0) - 8);
    data.alias("_$ss25ExpressibleByArrayLiteralP05arrayD0x05ArrayD7ElementQzd_tcfCTq", requirement(array_literal, 0, 1));
    const SET_ALGEBRA_MEMBERS: [&str; 18] = [
        "_$ss10SetAlgebraPxycfCTq",
        "_$ss10SetAlgebraP8containsySb7ElementQzFTq",
        "_$ss10SetAlgebraP5unionyxxnFTq",
        "_$ss10SetAlgebraP12intersectionyxxFTq",
        "_$ss10SetAlgebraP19symmetricDifferenceyxxnFTq",
        "_$ss10SetAlgebraP6insertySb8inserted_7ElementQz17memberAfterInserttAFnFTq",
        "_$ss10SetAlgebraP6removey7ElementQzSgAEFTq",
        "_$ss10SetAlgebraP6update4with7ElementQzSgAFn_tFTq",
        "_$ss10SetAlgebraP9formUnionyyxnFTq",
        "_$ss10SetAlgebraP16formIntersectionyyxFTq",
        "_$ss10SetAlgebraP23formSymmetricDifferenceyyxnFTq",
        "_$ss10SetAlgebraP11subtractingyxxFTq",
        "_$ss10SetAlgebraP8isSubset2ofSbx_tFTq",
        "_$ss10SetAlgebraP10isDisjoint4withSbx_tFTq",
        "_$ss10SetAlgebraP10isSuperset2ofSbx_tFTq",
        "_$ss10SetAlgebraP7isEmptySbvgTq",
        "_$ss10SetAlgebraPyxqd__ncSTRd__7ElementQyd__ACRtzlufCTq",
        "_$ss10SetAlgebraP8subtractyyxFTq",
    ];
    let mut set_algebra_requirements = vec![
        (REQ_BASE_PROTOCOL, 0),
        (REQ_BASE_PROTOCOL, 0),
        (REQ_ASSOCIATED_TYPE, 0),
    ];
    set_algebra_requirements.extend(SET_ALGEBRA_MEMBERS.iter().map(|_| (REQ_METHOD, 0)));
    let set_algebra = protocol(
        data,
        "_$ss10SetAlgebraMp",
        module,
        b"SetAlgebra",
        Some(b"Element"),
        &[equatable, array_literal],
        &set_algebra_requirements,
    );
    data.alias("_$ss10SetAlgebraPSQTb", requirement(set_algebra, 2, 0));
    data.alias("_$ss10SetAlgebraPs25ExpressibleByArrayLiteralTb", requirement(set_algebra, 2, 1));
    data.alias("_$s7Elements10SetAlgebraPTl", requirement(set_algebra, 2, 2));
    data.alias("_$ss10SetAlgebraTL", requirement(set_algebra, 2, 0) - 8);
    for (index, name) in SET_ALGEBRA_MEMBERS.into_iter().enumerate() {
        data.alias(name, requirement(set_algebra, 2, 3 + index));
    }
    let option_set = protocol(
        data,
        "_$ss9OptionSetMp",
        module,
        b"OptionSet",
        Some(b"Element"),
        // Base protocols in the requirement signature's order, by name.
        &[raw_representable, set_algebra],
        &[
            (REQ_BASE_PROTOCOL, 0),
            (REQ_BASE_PROTOCOL, 0),
            (REQ_ASSOCIATED_TYPE, 0),
            (REQ_INIT, 0),
        ],
    );
    data.alias("_$ss9OptionSetPSYTb", requirement(option_set, 2, 0));
    data.alias("_$ss9OptionSetPs0B7AlgebraTb", requirement(option_set, 2, 1));
    data.alias("_$s7Elements9OptionSetPTl", requirement(option_set, 2, 2));
    data.alias("_$ss9OptionSetP8rawValuex03RawD0Qz_tcfCTq", requirement(option_set, 2, 3));
    data.alias("_$ss9OptionSetTL", requirement(option_set, 2, 0) - 8);
    let custom_hashable = protocol(
        data,
        "_$ss35_HasCustomAnyHashableRepresentationMp",
        module,
        b"_HasCustomAnyHashableRepresentation",
        None,
        &[],
        &[(REQ_INSTANCE_METHOD, 0)],
    );
    data.alias(
        "_$ss35_HasCustomAnyHashableRepresentationP08_toCustomAB0s0aB0VSgyFTq",
        requirement(custom_hashable, 0, 0),
    );
    let newtype = protocol(
        data,
        "_$ss20_SwiftNewtypeWrapperMp",
        module,
        b"_SwiftNewtypeWrapper",
        None,
        &[raw_representable, custom_hashable],
        &[(REQ_BASE_PROTOCOL, 0), (REQ_BASE_PROTOCOL, 0)],
    );
    data.alias("_$ss20_SwiftNewtypeWrapperPSYTb", requirement(newtype, 2, 0));
    data.alias(
        "_$ss20_SwiftNewtypeWrapperPs35_HasCustomAnyHashableRepresentationTb",
        requirement(newtype, 2, 1),
    );
    data.alias("_$ss20_SwiftNewtypeWrapperTL", requirement(newtype, 2, 0) - 8);
    let bridgeable = protocol(
        data,
        "_$ss21_ObjectiveCBridgeableMp",
        module,
        b"_ObjectiveCBridgeable",
        Some(b"_ObjectiveCType"),
        &[],
        &[
            (REQ_ASSOCIATED_TYPE, 0),
            (REQ_INSTANCE_METHOD, 0),
            (REQ_METHOD, 0),
            (REQ_METHOD, 0),
            (REQ_METHOD, 0),
        ],
    );
    data.alias("_$s15_ObjectiveCTypes01_A11CBridgeablePTl", requirement(bridgeable, 0, 0));
    data.alias("_$ss21_ObjectiveCBridgeableTL", requirement(bridgeable, 0, 0) - 8);

    let collection = protocol(data, "_$sSlMp", module, b"Collection", None, &[], &[]);
    let sequence = protocol(data, SEQUENCE_PROTOCOL, module, b"Sequence", None, &[], &[]);
    let custom_string_convertible = data.existing(CSC_PROTOCOL).unwrap_or_else(|| {
        let address = protocol(
            data,
            CSC_PROTOCOL,
            module,
            b"CustomStringConvertible",
            None,
            &[],
            &[(REQ_INSTANCE_GETTER, 0)],
        );
        data.alias(CSC_DESCRIPTION, requirement(address, 0, 0));
        address
    });

    let storage_metadata = storage_metadata(data);
    storage_descriptor(data, module);
    let empty_storage = data.symbol(EMPTY_ARRAY_STORAGE, 32);
    data.set_u64(empty_storage, storage_metadata);
    data.set_u64(empty_storage + 8, IMMORTAL_REFCOUNT);

    let array_vwt = array_value_witnesses(data);
    let array_descriptor =
        collection_struct_descriptor(data, module, ARRAY_DESCRIPTOR, b"Array", ARRAY_ACCESSOR, 1);
    let indexing_iterator_descriptor = collection_struct_descriptor(
        data,
        module,
        INDEXING_ITERATOR_DESCRIPTOR,
        b"IndexingIterator",
        INDEXING_ITERATOR_ACCESSOR,
        2,
    );
    let indexing_iterator_vwt = data.anonymous(VWT_SIZE);
    for (index, name) in ITERATOR_WITNESSES.into_iter().enumerate() {
        let stub = data.stub(name);
        data.set_u64(indexing_iterator_vwt + 8 * index as u64, stub);
    }
    data.set_u64(indexing_iterator_vwt + 64, INDEXING_ITERATOR_SIZE as u64);
    data.set_u64(indexing_iterator_vwt + 72, INDEXING_ITERATOR_SIZE as u64);
    data.set_u32(indexing_iterator_vwt + 80, 7 | VW_IS_NON_POD);
    data.set_u32(indexing_iterator_vwt + 84, POINTER_EXTRA_INHABITANTS);

    let collection_table = data.anonymous(8 * (1 + COLLECTION_WITNESS_SLOTS as usize));
    let unsupported = data.stub(ARRAY_COLLECTION_WITNESS);
    for slot in 1..=COLLECTION_WITNESS_SLOTS {
        data.set_u64(collection_table + 8 * slot, unsupported);
    }
    let collection_conformance = conformance(
        data,
        COLLECTION_CONFORMANCE,
        collection,
        array_descriptor,
        collection_table,
    );

    let sequence_table = data.anonymous(8 * (1 + SEQUENCE_WITNESS_SLOTS as usize));
    let unsupported = data.stub(ARRAY_SEQUENCE_WITNESS);
    for slot in 1..=SEQUENCE_WITNESS_SLOTS {
        data.set_u64(sequence_table + 8 * slot, unsupported);
    }
    let sequence_conformance = conformance(
        data,
        SEQUENCE_CONFORMANCE,
        sequence,
        array_descriptor,
        sequence_table,
    );
    // Collection's first requirement is its base conformance to Sequence, which
    // generic code loads from the table to reach `Element`.
    data.set_u64(collection_table + 8, sequence_table);

    let bidirectional = protocol(
        data,
        growth::BIDIRECTIONAL_PROTOCOL,
        module,
        b"BidirectionalCollection",
        None,
        &[],
        &[],
    );
    let bidirectional_table = data.anonymous(8 * (1 + COLLECTION_WITNESS_SLOTS as usize));
    let unsupported = data.stub(growth::ARRAY_BIDIRECTIONAL_WITNESS);
    for slot in 1..=COLLECTION_WITNESS_SLOTS {
        data.set_u64(bidirectional_table + 8 * slot, unsupported);
    }
    conformance(
        data,
        growth::BIDIRECTIONAL_CONFORMANCE,
        bidirectional,
        array_descriptor,
        bidirectional_table,
    );
    algorithms::install(data, module, array_descriptor, bidirectional_table);
    let (contiguous_descriptor, contiguous_conformance) = generic::install(data, module, sequence);
    let (range_descriptor, range_vwt, range_iterator_vwt, range_conformance) =
        ranges::install(data, module, collection);
    let uint32_metadata = builtin::install(data, module, equatable);

    let description_table = data.anonymous(16);
    let description = data.stub(ARRAY_DESCRIPTION);
    data.set_u64(description_table + 8, description);
    conformance(
        data,
        DESCRIPTION_CONFORMANCE,
        custom_string_convertible,
        array_descriptor,
        description_table,
    );

    state.collections.layout = Layout {
        empty_storage,
        storage_metadata,
        array_vwt,
        array_descriptor,
        indexing_iterator_descriptor,
        indexing_iterator_vwt,
        release: data.stub("_swift_release"),
        collection_conformance,
        collection_table,
        sequence_conformance,
        contiguous_descriptor,
        contiguous_conformance,
        range_descriptor,
        range_vwt,
        range_iterator_vwt,
        range_conformance,
        uint32_metadata,
    };
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    Some(match call.name {
        ALLOCATE_UNINITIALIZED => allocate_uninitialized(state, call),
        ARRAY_ACCESSOR => metadata_accessor(state, call),
        "_swift_arrayInitWithCopy"
        | "_swift_arrayInitWithTakeFrontToBack"
        | "_swift_arrayInitWithTakeBackToFront"
        | "_swift_arrayInitWithTakeNoAlias"
        | "_swift_arrayAssignWithCopyFrontToBack"
        | "_swift_arrayAssignWithCopyBackToFront"
        | "_swift_arrayAssignWithCopyNoAlias"
        | "_swift_arrayDestroy" => array_witness_loop(state, call),
        // Every element type shares the placeholder storage class.
        STORAGE_ACCESSOR => {
            call.x[0] = state.collections.layout.storage_metadata;
            call.x[1] = 0;
            Ok(Outcome::Return)
        }
        ARRAY_SUBSCRIPT => subscript(state, call),
        COLLECTION_FIRST => first(state, call),
        COLLECTION_IS_EMPTY => is_empty(state, call),
        name if generic::NAMES.contains(&name) => generic::call(state, call),
        generic::ARRAY_ALLOCATE_UNINITIALIZED => allocate_uninitialized(state, call),
        MAKE_INDEXING_ITERATOR => make_indexing_iterator(state, call),
        INDEXING_ITERATOR_NEXT => indexing_iterator_next(state, call),
        INDEXING_ITERATOR_ACCESSOR => indexing_iterator_accessor(state, call),
        name if ITERATOR_WITNESSES.contains(&name) => indexing_iterator_witness(state, call),
        ARRAY_DESCRIPTION => description(state, call),
        name if algorithms::NAMES.contains(&name) => algorithms::call(state, call),
        growth::APPEND => growth::append(state, call),
        growth::COUNT => growth::count(call),
        growth::ALLOCATE_BUFFER => growth::allocate_buffer_uninitialized(state, call),
        growth::JOINED => growth::joined(state, call),
        ranges::RANGE_ACCESSOR => ranges::accessor(state, call),
        builtin::UINT32_EQUALS => builtin::equals(call),
        builtin::UINT32_ACCESSOR => {
            [call.x[0], call.x[1]] = [state.collections.layout.uint32_metadata, 0];
            Ok(Outcome::Return)
        }
        name if ranges::POD_WITNESSES.contains(&name) => ranges::pod_witness(call),
        name if name == growth::ARRAY_BIDIRECTIONAL_WITNESS
            || ranges::unsupported_witnesses().contains(&name) =>
        {
            Err(format!(
                "The standard library witness {name} is only available through host functions."
            ))
        }
        ARRAY_COLLECTION_WITNESS | ARRAY_SEQUENCE_WITNESS => Err(
            "Array's Collection and Sequence witnesses are only available through host functions."
                .into(),
        ),
        ALL_SATISFY => all_satisfy(state, call),
        // The heap destroyer frees the buffer. Storage metadata is shared by every
        // element type, so the elements are not destroyed: they leak.
        STORAGE_DEINIT => super::runtime::dealloc_host_object(state, call.host, call.x[20])
            .map(|()| Outcome::Return),
        VWT_DESTROY => Ok(Outcome::Return),
        VWT_INIT_BUFFER | VWT_INIT_COPY | VWT_ASSIGN_COPY => copy_array_reference(call, true),
        VWT_INIT_TAKE | VWT_ASSIGN_TAKE => copy_array_reference(call, false),
        VWT_GET_TAG => array_enum_tag(call),
        VWT_STORE_TAG => store_array_enum_tag(call),
        // hashValue: x20 self, x0 Self, x1 Self: Hashable.
        RAW_HASH_VALUE => hash_with_self(call, 0, call.x[0], call.x[1]),
        // _rawHashValue(seed:) and the Hashable default: x0 seed, x1 Self, x2 Self: Hashable.
        RAW_RAW_HASH | HASHABLE_RAW_HASH => hash_with_self(call, call.x[0], call.x[1], call.x[2]),
        RAW_HASH_INTO => raw_hash_into(state, call),
        RAW_EQUALS => raw_equals(state, call),
        _ => return None,
    })
}

pub(super) use generic::array_from_contiguous;

pub(super) fn native_storage_metadata(state: &SwiftState) -> u64 {
    state.collections.layout.storage_metadata
}

/// `Array<Element>` metadata, created once per element type. Other groups use this
/// when they resolve `[Element]` by mangled name.
pub fn array_metadata(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    element: u64,
) -> Result<u64, String> {
    if element == 0 {
        return Err("Array metadata requested for a null element type.".into());
    }
    if let Some(&metadata) = state.collections.metadata.get(&element) {
        return Ok(metadata);
    }
    let layout = state.collections.layout;
    let block = host.alloc(40)?;
    let metadata = block + 8;
    host.write_u64(block, layout.array_vwt)?;
    host.write_u64(metadata, STRUCT_METADATA_KIND)?;
    host.write_u64(metadata + 8, layout.array_descriptor)?;
    host.write_u64(metadata + 16, element)?;
    // Field offset vector: `_buffer` at offset 0.
    host.write(metadata + 24, &0_u32.to_le_bytes())?;
    state.collections.metadata.insert(element, metadata);
    Ok(metadata)
}

/// The element addresses of the native Array (or ContiguousArray) `buffer`
/// whose type is `metadata`.
pub(super) fn array_items(
    state: &SwiftState,
    host: &dyn SwiftHost,
    metadata: u64,
    buffer: u64,
) -> Result<Vec<u64>, String> {
    let element = array_element(&state.collections.layout, host, metadata)?;
    let layout = TypeLayout::read(host, element)?;
    let buffer = native_buffer(buffer)?;
    let count = host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    if count > 1 << 24 {
        return Err(format!("Swift array at {buffer:#x} is corrupt."));
    }
    let first = buffer + elements_offset(&layout);
    Ok((0..count).map(|index| first + index * layout.stride).collect())
}

// MARK: - Data layout

pub(super) fn swift_module(data: &mut SwiftData) -> u64 {
    if let Some(address) = data.existing(SWIFT_MODULE) {
        return address;
    }
    // Module context descriptor: flags (kind 0), parent, name.
    let module = data.symbol(SWIFT_MODULE, 16);
    let name = data.c_string(b"Swift");
    data.set_relative(module + 8, name);
    module
}

/// Lays out a protocol descriptor and returns its address. `signature` lists the
/// protocols `Self` inherits; `requirements` are `(flags, default implementation)`.
pub(super) fn protocol(
    data: &mut SwiftData,
    symbol: &'static str,
    module: u64,
    name: &[u8],
    associated_types: Option<&[u8]>,
    signature: &[u64],
    requirements: &[(u32, u64)],
) -> u64 {
    let size = 24 + 12 * signature.len() + 8 * requirements.len();
    let address = data.symbol(symbol, size);
    data.set_u32(address, PROTOCOL_FLAGS);
    data.set_relative(address + 4, module);
    let name = data.c_string(name);
    data.set_relative(address + 8, name);
    data.set_u32(address + 12, signature.len() as u32);
    data.set_u32(address + 16, requirements.len() as u32);
    if let Some(names) = associated_types {
        let names = data.c_string(names);
        data.set_relative(address + 20, names);
    }
    let self_param = data.c_string(b"x");
    for (index, &base) in signature.iter().enumerate() {
        let entry = address + 24 + 12 * index as u64;
        data.set_u32(entry, GENERIC_REQ_PROTOCOL_KEY);
        data.set_relative(entry + 4, self_param);
        data.set_relative(entry + 8, base);
    }
    for (index, &(flags, default)) in requirements.iter().enumerate() {
        let entry = requirement(address, signature.len(), index);
        data.set_u32(entry, flags);
        if default != 0 {
            data.set_relative(entry + 4, default);
        }
    }
    address
}

/// Address of requirement `index` in a protocol descriptor.
pub(super) fn requirement(protocol: u64, signature_len: usize, index: usize) -> u64 {
    protocol + 24 + 12 * signature_len as u64 + 8 * index as u64
}

/// Placeholder `_ContiguousArrayStorage` class metadata shared by all element types.
fn storage_metadata(data: &mut SwiftData) -> u64 {
    let block = data.anonymous(16 + 80);
    let metadata = block + 16;
    let deinit = data.stub(STORAGE_DEINIT);
    data.set_u64(block, deinit);
    if let Some(vwt) = data.existing("_$sBoWV") {
        data.set_u64(block + 8, vwt);
    }
    // Swift class bit in the rodata word, ClassFlags::UsesSwiftRefcounting
    // (so `swift_unknownObjectRelease` counts it natively), then the instance
    // layout.
    // A class's first word is its isa rather than a metadata kind; the
    // placeholder has no metaclass, so it points at itself.
    data.set_u64(metadata, metadata);
    data.set_u64(metadata + 32, 2);
    data.set_u32(metadata + 40, 2);
    data.set_u32(metadata + 44, 0); // instance address point
    data.set_u32(metadata + 48, 32); // instance size
    data.set_bytes(metadata + 52, &15_u16.to_le_bytes()); // instance align mask
    data.set_u32(metadata + 56, 96); // class size
    data.set_u32(metadata + 60, 16); // class address point
    metadata
}

/// `_ContiguousArrayStorage<Element>`'s class descriptor: a generic class
/// with one key parameter whose accessor returns the shared placeholder
/// metadata.
fn storage_descriptor(data: &mut SwiftData, module: u64) -> u64 {
    // Class, unique, generic.
    const GENERIC_CLASS_FLAGS: u32 = 16 | 0x40 | 0x80;
    let descriptor = data.symbol(STORAGE_DESCRIPTOR, 64);
    data.set_u32(descriptor, GENERIC_CLASS_FLAGS);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"_ContiguousArrayStorage");
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(STORAGE_ACCESSOR);
    data.set_relative(descriptor + 12, accessor);
    let cache = data.anonymous(16 * 8);
    data.set_relative(descriptor + 44, cache);
    // NumParams 1, NumRequirements 0, NumKeyArguments 1, Flags 0, then a
    // type parameter that is a key argument.
    data.set_u32(descriptor + 52, 1);
    data.set_u32(descriptor + 56, 1);
    data.set_bytes(descriptor + 60, &[0x80]);
    descriptor
}

/// Value witnesses of a single strong native reference, such as an Array, Dictionary,
/// or Set. Other groups use them for their own reference-sized collections.
pub(super) fn array_value_witnesses(data: &mut SwiftData) -> u64 {
    let vwt = data.anonymous(VWT_SIZE);
    for (index, name) in [
        VWT_INIT_BUFFER,
        VWT_DESTROY,
        VWT_INIT_COPY,
        VWT_ASSIGN_COPY,
        VWT_INIT_TAKE,
        VWT_ASSIGN_TAKE,
        VWT_GET_TAG,
        VWT_STORE_TAG,
    ]
    .into_iter()
    .enumerate()
    {
        let stub = data.stub(name);
        data.set_u64(vwt + 8 * index as u64, stub);
    }
    data.set_u64(vwt + 64, 8); // size
    data.set_u64(vwt + 72, 8); // stride
    data.set_u32(vwt + 80, 7 | VW_IS_NON_POD);
    data.set_u32(vwt + 84, POINTER_EXTRA_INHABITANTS);
    vwt
}

fn collection_struct_descriptor(
    data: &mut SwiftData,
    module: u64,
    symbol: &'static str,
    name: &[u8],
    accessor: &'static str,
    fields: u32,
) -> u64 {
    let descriptor = data.symbol(symbol, 48);
    data.set_u32(descriptor, GENERIC_STRUCT_FLAGS);
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(accessor);
    data.set_relative(descriptor + 12, accessor);
    data.set_u32(descriptor + 20, fields); // NumFields
    data.set_u32(descriptor + 24, 3); // FieldOffsetVectorOffset (words)
    let cache = data.anonymous(16 * 8);
    data.set_relative(descriptor + 28, cache);
    // NumParams 1, NumRequirements 0, NumKeyArguments 1, Flags 0.
    data.set_u32(descriptor + 36, 1);
    data.set_u32(descriptor + 40, 1);
    // Generic parameter: type kind with a key argument.
    data.set_bytes(descriptor + 44, &[0x80]);
    descriptor
}

/// Protocol conformance descriptor with flags 0 (see the module documentation).
pub(super) fn conformance(
    data: &mut SwiftData,
    symbol: &'static str,
    protocol: u64,
    descriptor: u64,
    table: u64,
) -> u64 {
    let address = data.symbol(symbol, 16);
    data.set_relative(address, protocol);
    data.set_relative(address + 4, descriptor);
    data.set_relative(address + 8, table);
    data.set_u64(table, address);
    address
}

// MARK: - Value witnesses of other types

struct TypeLayout {
    witnesses: [u64; 8],
    size: u64,
    stride: u64,
    flags: u32,
    extra_inhabitants: u32,
}

impl TypeLayout {
    fn read(host: &dyn SwiftHost, metadata: u64) -> Result<Self, String> {
        if metadata == 0 {
            return Err("Swift value witnesses requested for null metadata.".into());
        }
        let vwt = host.read_u64(metadata - 8)?;
        let bytes = host
            .read(vwt, VWT_SIZE)
            .ok_or_else(|| format!("Value witness table outside mapped memory at {vwt:#x}."))?;
        let word =
            |index: usize| u64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap());
        let half =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        Ok(Self {
            witnesses: std::array::from_fn(word),
            size: word(8),
            stride: word(9),
            flags: half(80),
            extra_inhabitants: half(84),
        })
    }

    fn is_pod(&self) -> bool {
        self.flags & VW_IS_NON_POD == 0
    }

    fn alignment(&self) -> u64 {
        u64::from(self.flags & VW_ALIGNMENT_MASK) + 1
    }

    fn checked_size(&self) -> Result<usize, String> {
        usize::try_from(self.size)
            .ok()
            .filter(|size| *size <= 1 << 20)
            .ok_or_else(|| "Swift value exceeds the size budget.".into())
    }
}

/// Offset of the first element in a native array buffer.
fn elements_offset(element: &TypeLayout) -> u64 {
    abi::ARRAY_ELEMENTS_OFFSET.next_multiple_of(element.alignment().max(1))
}

fn native_buffer(raw: u64) -> Result<u64, String> {
    if raw & NON_NATIVE_ARRAY_BITS != 0 || raw < LEAST_VALID_POINTER {
        return Err(format!(
            "Unsupported non-native Swift array buffer {raw:#x}."
        ));
    }
    Ok(raw)
}

/// Copies a value with its `initializeWithCopy` witness, then continues with
/// `resume`. Bitwise-copyable values are copied on the host.
fn copy_value(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    (layout, metadata): (&TypeLayout, u64),
    dest: u64,
    src: u64,
    resume: super::Resume,
    data: Vec<u64>,
) -> Result<Outcome, String> {
    if layout.is_pod() {
        let size = layout.checked_size()?;
        let bytes = call
            .host
            .read(src, size)
            .ok_or_else(|| format!("Swift value outside mapped memory at {src:#x}."))?;
        call.host.write(dest, &bytes)?;
        return resume(state, call, &data);
    }
    Ok(Outcome::Call {
        target: layout.witnesses[VW_INIT_WITH_COPY],
        args: vec![dest, src, metadata],
        context: None,
        resume,
        data,
    })
}

fn finish(_: &mut SwiftState, _: &mut SwiftCall<'_>, _: &[u64]) -> Result<Outcome, String> {
    Ok(Outcome::Return)
}

/// Number of extra tag bytes a single-payload enum adds after its payload
/// (`getEnumTagCounts` in the Swift runtime).
fn extra_tag_bytes(payload_size: u64, empty_cases: u32, extra_inhabitants: u32) -> u64 {
    if empty_cases <= extra_inhabitants {
        return 0;
    }
    let empty = u64::from(empty_cases - extra_inhabitants);
    let tags = 1 + if payload_size >= 4 {
        1
    } else {
        let bits = payload_size * 8;
        (empty + (1 << bits) - 1) >> bits
    };
    match tags {
        0..=1 => 0,
        2..=255 => 1,
        256..=65535 => 2,
        _ => 4,
    }
}

fn store_enum_element(
    host: &mut dyn SwiftHost,
    address: u64,
    value: u32,
    size: u64,
) -> Result<(), String> {
    let size = usize::try_from(size).map_err(|_| "Swift enum payload overflow.")?;
    let mut bytes = vec![0; size];
    let used = size.min(4);
    bytes[..used].copy_from_slice(&value.to_le_bytes()[..used]);
    host.write(address, &bytes)
}

/// Stores a single-payload enum case on the host (`storeEnumTagSinglePayloadImpl`).
/// Returns `false` when the case is an extra inhabitant of the payload, which only
/// the payload's own witness can store.
fn store_single_payload_tag(
    host: &mut dyn SwiftHost,
    value: u64,
    which_case: u32,
    empty_cases: u32,
    payload: &TypeLayout,
) -> Result<bool, String> {
    let tag_bytes = extra_tag_bytes(payload.size, empty_cases, payload.extra_inhabitants);
    let tag_address = value + payload.size;
    if which_case <= payload.extra_inhabitants {
        if tag_bytes != 0 {
            store_enum_element(host, tag_address, 0, tag_bytes)?;
        }
        return Ok(which_case == 0);
    }
    let no_payload_index = which_case - 1 - payload.extra_inhabitants;
    let (tag_index, payload_index) = if payload.size >= 4 {
        (1, no_payload_index)
    } else {
        let bits = payload.size * 8;
        (
            1 + (no_payload_index >> bits),
            no_payload_index & ((1_u32 << bits) - 1),
        )
    };
    if payload.size != 0 {
        store_enum_element(host, value, payload_index, payload.size)?;
    }
    if tag_bytes != 0 {
        store_enum_element(host, tag_address, tag_index, tag_bytes)?;
    }
    Ok(true)
}

/// Strong retain on a native Swift object's inline reference count. Releases leak.
fn retain(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    if object < LEAST_VALID_POINTER || object & NON_NATIVE_ARRAY_BITS != 0 {
        return Ok(());
    }
    let refcount = host.read_u64(object + 8)?;
    if refcount & (1 << 63) == 0 {
        host.write_u64(object + 8, refcount + STRONG_EXTRA_REFCOUNT_ONE)?;
    }
    Ok(())
}

// MARK: - Array functions

/// `_allocateUninitializedArray<Element>(_:)`: x0 count, x1 Element metadata.
/// Returns the array in x0 and the first element address in x1.
fn allocate_uninitialized(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let (count, element) = (call.x[0] as i64, call.x[1]);
    let layout = state.collections.layout;
    if count < 0 {
        return Err(format!(
            "Swift array allocated with negative count {count}."
        ));
    }
    if count == 0 {
        call.x[0] = layout.empty_storage;
        call.x[1] = layout.empty_storage + abi::ARRAY_ELEMENTS_OFFSET;
        return Ok(Outcome::Return);
    }
    let element_layout = TypeLayout::read(call.host, element)?;
    let offset = elements_offset(&element_layout);
    let count = count as u64;
    let size = element_layout
        .stride
        .max(1)
        .checked_mul(count)
        .and_then(|bytes| bytes.checked_add(offset))
        .filter(|size| *size <= 1 << 26)
        .ok_or("Swift array exceeds the size budget.")?;
    let buffer = abi::alloc_object(call.host, layout.storage_metadata, size)?;
    call.host
        .write_u64(buffer + abi::ARRAY_COUNT_OFFSET, count)?;
    let verbatim = u64::from(is_class_metadata(call.host, element)?);
    call.host
        .write_u64(buffer + abi::ARRAY_CAPACITY_OFFSET, (count << 1) | verbatim)?;
    call.x[0] = buffer;
    call.x[1] = buffer + offset;
    Ok(Outcome::Return)
}

/// The runtime's element loops over value witnesses: `swift_arrayInitWithCopy`,
/// the take and assign variants as (dest, src, count, Element), and
/// `swift_arrayDestroy` as (begin, count, Element). POD elements copy bitwise.
fn array_witness_loop(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let destroy = call.name == "_swift_arrayDestroy";
    let (dest, src, count, metadata) = if destroy {
        (call.x[0], 0, call.x[1], call.x[2])
    } else {
        (call.x[0], call.x[1], call.x[2], call.x[3])
    };
    if count == 0 {
        return Ok(Outcome::Return);
    }
    let layout = TypeLayout::read(call.host, metadata)?;
    let stride = layout.stride.max(1);
    let len = stride
        .checked_mul(count)
        .filter(|len| *len <= 1 << 26)
        .ok_or("Swift array witness loop exceeds the size budget.")?;
    let take = call.name.contains("Take");
    if layout.is_pod() || (take && layout.flags & VW_IS_NON_BITWISE_TAKABLE == 0) {
        if !destroy {
            let bytes = call
                .host
                .read(src, len as usize)
                .ok_or_else(|| format!("Swift array elements outside mapped memory at {src:#x}."))?;
            call.host.write(dest, &bytes)?;
        }
        return Ok(Outcome::Return);
    }
    // initializeWithCopy 2, assignWithCopy 3, initializeWithTake 4, destroy 1.
    let witness = if destroy {
        layout.witnesses[1]
    } else if take {
        layout.witnesses[4]
    } else if call.name.contains("Assign") {
        layout.witnesses[3]
    } else {
        layout.witnesses[2]
    };
    let mut steps = Vec::new();
    let mut indices: Vec<u64> = (0..count).collect();
    if call.name.ends_with("BackToFront") {
        indices.reverse();
    }
    for index in indices {
        let offset = index * stride;
        steps.push(super::casts::Step::call(
            witness,
            if destroy {
                vec![dest + offset, metadata]
            } else {
                vec![dest + offset, src + offset, metadata]
            },
        ));
    }
    super::casts::run(&mut state.casts, call, steps, super::casts::Finish::Value(0))
}

/// Whether elements of this type bridge to Objective-C verbatim (class instances).
fn is_class_metadata(host: &dyn SwiftHost, metadata: u64) -> Result<bool, String> {
    let kind = host.read_u64(metadata)?;
    // Class metadata stores an isa pointer (or 0) where other metadata stores its
    // kind; 0x203 is a foreign class and 0x305 an Objective-C class wrapper.
    Ok(kind == 0 || kind > 0x7ff || kind == 0x203 || kind == 0x305)
}

/// `Array` metadata accessor: x0 metadata request, x1 Element metadata.
fn metadata_accessor(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let metadata = array_metadata(state, call.host, call.x[1])?;
    call.x[0] = metadata;
    call.x[1] = 0; // MetadataState::Complete
    Ok(Outcome::Return)
}

/// `Array.subscript.getter`: x0 index, x1 array, x2 Element metadata, x8 result.
fn subscript(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (index, raw, element, dest) = (call.x[0] as i64, call.x[1], call.x[2], call.x[8]);
    let buffer = native_buffer(raw)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)? as i64;
    if !(0..count).contains(&index) {
        return Err(format!(
            "Fatal error: Index out of range (Array subscript index {index}, count {count})."
        ));
    }
    let layout = TypeLayout::read(call.host, element)?;
    let src = buffer + elements_offset(&layout) + index as u64 * layout.stride;
    copy_value(
        state,
        call,
        (&layout, element),
        dest,
        src,
        finish,
        Vec::new(),
    )
}

/// `Collection.first`: x0 Self metadata, x1 Self: Collection, x20 self, x8 result
/// `Optional<Element>`. Supports Array.
fn first(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (metadata, table, self_address, dest) = (call.x[0], call.x[1], call.x[20], call.x[8]);
    let layout = state.collections.layout;
    if table != layout.collection_table
        && call.host.read_u64(table)? != layout.collection_conformance
    {
        return Err("Collection.first is only supported for Array.".into());
    }
    let element = array_element(&state.collections.layout, call.host, metadata)?;
    let buffer = native_buffer(call.host.read_u64(self_address)?)?;
    optional_array_element(state, call, buffer, element, 0, dest)
}

/// `Collection.isEmpty` for an Array: x0 Self, x1 Self: Collection, x20 self by
/// address.
fn is_empty(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (metadata, table, self_address) = (call.x[0], call.x[1], call.x[20]);
    let layout = state.collections.layout;
    if state.data_symbol(super::files::DATA_COLLECTION) == Some(call.host.read_u64(table)?) {
        let words = [call.host.read_u64(self_address)?, call.host.read_u64(self_address + 8)?];
        call.x[0] = u64::from(super::foundation::data_bytes(call.host, words)?.is_empty());
        return Ok(Outcome::Return);
    }
    if table != layout.collection_table
        && call.host.read_u64(table)? != layout.collection_conformance
    {
        return Err("Collection.isEmpty is only supported for Array.".into());
    }
    array_element(&layout, call.host, metadata)?;
    let buffer = native_buffer(call.host.read_u64(self_address)?)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    call.x[0] = u64::from(count == 0);
    Ok(Outcome::Return)
}

fn optional_array_element(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    buffer: u64,
    element: u64,
    index: u64,
    dest: u64,
) -> Result<Outcome, String> {
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    let element_layout = TypeLayout::read(call.host, element)?;
    if index >= count {
        if store_single_payload_tag(call.host, dest, 1, 1, &element_layout)? {
            return Ok(Outcome::Return);
        }
        return Ok(Outcome::Call {
            target: element_layout.witnesses[VW_STORE_TAG],
            args: vec![dest, 1, 1, element],
            context: None,
            resume: finish,
            data: Vec::new(),
        });
    }
    let src = buffer + elements_offset(&element_layout) + index * element_layout.stride;
    let data = vec![
        dest,
        element_layout.size,
        u64::from(element_layout.extra_inhabitants),
    ];
    copy_value(
        state,
        call,
        (&element_layout, element),
        dest,
        src,
        first_some,
        data,
    )
}

/// The element metadata of the native Array supported by these collection operations.
fn array_element(layout: &Layout, host: &dyn SwiftHost, metadata: u64) -> Result<u64, String> {
    let descriptor = host.read_u64(metadata + 8)?;
    if host.read_u64(metadata)? != STRUCT_METADATA_KIND
        || (descriptor != layout.array_descriptor && descriptor != layout.contiguous_descriptor)
    {
        return Err(format!(
            "This Swift collection operation only supports Array (metadata {metadata:#x}, kind {:#x}, descriptor {descriptor:#x}).",
            host.read_u64(metadata).unwrap_or(0)
        ));
    }
    host.read_u64(metadata + 16)
}

/// `Collection.makeIterator()` with `Iterator == IndexingIterator<Self>`.
/// x0 Self metadata, x1 collection witness table, x20 the consuming self, x8 result.
fn make_indexing_iterator(state: &SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let layout = &state.collections.layout;
    if ranges::is_range(layout, call.host, call.x[0])? {
        if call.host.read_u64(call.x[1])? != layout.range_conformance {
            return Err("IndexingIterator requires Range's Collection conformance.".into());
        }
        return ranges::make_iterator(call);
    }
    array_element(layout, call.host, call.x[0])?;
    if call.host.read_u64(call.x[1])? != layout.collection_conformance {
        return Err("IndexingIterator requires Array's Collection conformance.".into());
    }
    let buffer = native_buffer(call.host.read_u64(call.x[20])?)?;
    call.host.write_u64(call.x[8], buffer)?;
    call.host.write_u64(call.x[8] + 8, 0)?;
    Ok(Outcome::Return)
}

/// `IndexingIterator<Array<Element>>` holds the owned array storage reference
/// at byte 0 and its current index at byte 8.
fn indexing_iterator_accessor(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let collection = call.x[1];
    let layout = &state.collections.layout;
    let metadata = if let Some(&metadata) = state.collections.indexing_iterators.get(&collection) {
        metadata
    } else if ranges::is_range(layout, call.host, collection)? {
        let metadata = ranges::iterator_metadata(layout, call.host, collection)?;
        state
            .collections
            .indexing_iterators
            .insert(collection, metadata);
        metadata
    } else {
        array_element(layout, call.host, collection)?;
        let block = call.host.alloc(40)?;
        let metadata = block + 8;
        call.host.write_u64(block, layout.indexing_iterator_vwt)?;
        call.host.write_u64(metadata, STRUCT_METADATA_KIND)?;
        call.host
            .write_u64(metadata + 8, layout.indexing_iterator_descriptor)?;
        call.host.write_u64(metadata + 16, collection)?;
        // Field offsets of the collection and current index.
        call.host.write(metadata + 24, &[0, 0, 0, 0, 8, 0, 0, 0])?;
        state
            .collections
            .indexing_iterators
            .insert(collection, metadata);
        metadata
    };
    call.x[0] = metadata;
    call.x[1] = 0;
    Ok(Outcome::Return)
}

fn indexing_iterator_next(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [metadata, dest, iterator] = [call.x[0], call.x[8], call.x[20]];
    let layout = &state.collections.layout;
    if call.host.read_u64(metadata)? != STRUCT_METADATA_KIND
        || call.host.read_u64(metadata + 8)? != layout.indexing_iterator_descriptor
    {
        return Err("Invalid Swift IndexingIterator metadata.".into());
    }
    let collection = call.host.read_u64(metadata + 16)?;
    if ranges::is_range(layout, call.host, collection)? {
        return ranges::next(call);
    }
    let element = array_element(layout, call.host, collection)?;
    let buffer = native_buffer(call.host.read_u64(iterator)?)?;
    let index = call.host.read_u64(iterator + 8)?;
    if index < call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)? {
        call.host.write_u64(iterator + 8, index + 1)?;
    }
    optional_array_element(state, call, buffer, element, index, dest)
}

fn indexing_iterator_witness(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let index = ITERATOR_WITNESSES
        .iter()
        .position(|name| *name == call.name)
        .ok_or("Unknown IndexingIterator witness.")?;
    let [dest, src] = [call.x[0], call.x[1]];
    let release = state.collections.layout.release;
    let old = if matches!(index, 1 | 3 | 5) {
        Some(call.host.read_u64(dest)?)
    } else {
        None
    };
    match index {
        0 | 2..=5 => {
            let bytes = call
                .host
                .read(src, INDEXING_ITERATOR_SIZE)
                .ok_or("Swift IndexingIterator outside mapped memory.")?;
            if index <= 3 {
                let buffer = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                super::runtime::retain(call.host, buffer)?;
            }
            call.host.write(dest, &bytes)?;
        }
        6 => return array_enum_tag(call),
        7 => return store_array_enum_tag(call),
        _ => {}
    }
    if let Some(old) = old {
        return Ok(Outcome::Call {
            target: release,
            args: vec![old],
            context: None,
            resume: finish_with_value,
            data: vec![dest],
        });
    }
    Ok(Outcome::Return)
}

fn finish_with_value(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [value] = data[..] else {
        return Err("Missing Swift iterator witness result.".into());
    };
    call.x[0] = value;
    Ok(Outcome::Return)
}

/// Marks the copied element as the payload case of `Optional<Element>`.
fn first_some(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [dest, size, extra_inhabitants] = data[..] else {
        return Err("Corrupt Collection.first continuation.".into());
    };
    let tag_bytes = extra_tag_bytes(size, 1, extra_inhabitants as u32);
    if tag_bytes != 0 {
        store_enum_element(call.host, dest + size, 0, tag_bytes)?;
    }
    Ok(Outcome::Return)
}

/// `Sequence.allSatisfy(_:)`: x0/x1 the predicate and its context, x2 Self, x3 Self:
/// Sequence, x20 self's address. The predicate takes each element by address and may
/// throw through x21. Supports Array.
fn all_satisfy(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [function, context, metadata, table] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    let layout = state.collections.layout;
    let is_array = call.host.read_u64(metadata)? == STRUCT_METADATA_KIND
        && call.host.read_u64(metadata + 8)? == layout.array_descriptor;
    if !is_array || call.host.read_u64(table)? != layout.sequence_conformance {
        return Err("Sequence.allSatisfy is only supported for Array.".into());
    }
    let element = call.host.read_u64(metadata + 16)?;
    let element_layout = TypeLayout::read(call.host, element)?;
    let buffer = native_buffer(call.host.read_u64(call.x[20])?)?;
    let predicate = Predicate {
        function,
        context,
        elements: buffer + elements_offset(&element_layout),
        stride: element_layout.stride,
        count: call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?,
        next: 0,
        saved_self: call.x[20],
    };
    test_next_element(state, call, predicate)
}

/// Calls the predicate on the next element, or returns true once every element passed.
fn test_next_element(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    mut predicate: Predicate,
) -> Result<Outcome, String> {
    if predicate.next == predicate.count {
        call.x[0] = 1;
        call.x[20] = predicate.saved_self;
        return Ok(Outcome::Return);
    }
    let element = predicate.elements + predicate.next * predicate.stride;
    predicate.next += 1;
    let (target, context) = (predicate.function, predicate.context);
    let collections = &mut state.collections;
    collections.next_job += 1;
    let id = collections.next_job;
    collections.predicates.insert(id, predicate);
    // The caller clears the error register before a throwing call.
    call.x[21] = 0;
    Ok(Outcome::Call {
        target,
        args: vec![element],
        context: Some(context),
        resume: predicate_returned,
        data: vec![id],
    })
}

fn predicate_returned(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let predicate = state
        .collections
        .predicates
        .remove(&data[0])
        .ok_or("Missing allSatisfy continuation.")?;
    if call.x[21] != 0 || call.x[0] & 1 == 0 {
        // A thrown error stays in x21; otherwise the element failed the predicate.
        call.x[0] = 0;
        call.x[20] = predicate.saved_self;
        return Ok(Outcome::Return);
    }
    test_next_element(state, call, predicate)
}

/// Array value witnesses that copy the buffer reference: x0 dest, x1 src.
fn copy_array_reference(call: &mut SwiftCall<'_>, copy: bool) -> Result<Outcome, String> {
    let (dest, src) = (call.x[0], call.x[1]);
    let buffer = call.host.read_u64(src)?;
    if copy {
        retain(call.host, buffer)?;
    }
    call.host.write_u64(dest, buffer)?;
    call.x[0] = dest;
    Ok(Outcome::Return)
}

/// Array `getEnumTagSinglePayload`: x0 value, w1 empty cases. Null-page pointers are
/// extra inhabitants.
fn array_enum_tag(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let value = call.host.read_u64(call.x[0])?;
    call.x[0] = if value < LEAST_VALID_POINTER {
        value + 1
    } else {
        0
    };
    Ok(Outcome::Return)
}

/// Array `storeEnumTagSinglePayload`: x0 value, w1 case.
fn store_array_enum_tag(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let which_case = call.x[1] as u32;
    if which_case > 0 {
        call.host.write_u64(call.x[0], u64::from(which_case - 1))?;
    }
    Ok(Outcome::Return)
}

/// `[A]: CustomStringConvertible` `description` witness: x20 self, x0 Self metadata.
fn description(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let element = call.host.read_u64(call.x[0] + 16)?;
    let buffer = native_buffer(call.host.read_u64(call.x[20])?)?;
    let count = call.host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET)?;
    let string = state.data_symbol("_$sSSN");
    let int = state.data_symbol("_$sSiN");
    let mut text = b"[".to_vec();
    if count > 0 {
        let stride = if Some(element) == string {
            16
        } else if Some(element) == int {
            8
        } else {
            return Err("Array.description supports String and Int elements.".into());
        };
        let elements = abi::read_array(call.host, buffer, stride)?;
        for (index, chunk) in elements.chunks(stride as usize).enumerate() {
            if index > 0 {
                text.extend_from_slice(b", ");
            }
            let word = |i: usize| u64::from_le_bytes(chunk[i * 8..i * 8 + 8].try_into().unwrap());
            if stride == 8 {
                text.extend_from_slice((word(0) as i64).to_string().as_bytes());
            } else {
                let bytes = abi::read_string(call.host, [word(0), word(1)])?;
                debug_quote(&String::from_utf8_lossy(&bytes), &mut text);
            }
        }
    }
    text.push(b']');
    [call.x[0], call.x[1]] = abi::make_string(call.host, &text)?;
    Ok(Outcome::Return)
}

/// `String.debugDescription`.
pub(super) fn debug_quote(text: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for scalar in text.chars() {
        match scalar {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\t' => out.extend_from_slice(b"\\t"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\0' => out.extend_from_slice(b"\\0"),
            c if c.is_ascii_control() => {
                out.extend_from_slice(format!("\\u{{{:x}}}", c as u32).as_bytes());
            }
            c => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out.push(b'"');
}

// MARK: - Hashable and Equatable through RawRepresentable

/// Hashes `self` with a fresh `Hasher(_seed:)` by calling the guest's
/// `Self.hash(into:)` witness, as `_hashValue(for:)` and `_rawHashValue(seed:)` do.
fn hash_with_self(
    call: &mut SwiftCall<'_>,
    seed: u64,
    metadata: u64,
    hashable: u64,
) -> Result<Outcome, String> {
    let hasher = call.host.alloc(Hasher::SIZE)?;
    Hasher::with_seed(seed).write(call.host, hasher)?;
    Ok(Outcome::Call {
        target: call.host.read_u64(hashable + 8 * HASHABLE_HASH_INTO_SLOT)?,
        args: vec![hasher, metadata, hashable],
        context: Some(call.x[20]),
        resume: finish_hash,
        data: vec![hasher],
    })
}

fn finish_hash(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let hasher = data[0];
    let value = Hasher::read(call.host, hasher)?.finalize();
    call.host.free(hasher)?;
    call.x[0] = value;
    Ok(Outcome::Return)
}

/// The RawValue of a conformance: its metadata (0 when the host handles it directly)
/// and size.
struct RawValueType {
    metadata: u64,
    size: u64,
    is_int: bool,
}

impl RawValueType {
    /// `int_table` is Int's witness table for the protocol the RawValue must satisfy;
    /// when the guest passes it, the RawValue is Int and is handled on the host.
    fn resolve(
        state: &SwiftState,
        host: &dyn SwiftHost,
        raw_representable: u64,
        table: u64,
        int_table: &str,
    ) -> Result<Self, String> {
        if state.data_symbol(int_table) == Some(table) {
            return Ok(Self {
                metadata: state.data_symbol("_$sSiN").unwrap_or(0),
                size: 8,
                is_int: true,
            });
        }
        let metadata = associated_raw_value(state, host, raw_representable)?;
        let size = TypeLayout::read(host, metadata)?.size;
        Ok(Self {
            metadata,
            size,
            is_int: false,
        })
    }
}

/// Reads the RawValue associated type witness: metadata, or a mangled name tagged
/// with the low bit as the runtime stores it before resolving.
fn associated_raw_value(
    state: &SwiftState,
    host: &dyn SwiftHost,
    table: u64,
) -> Result<u64, String> {
    let entry = host.read_u64(table + 8 * RAW_VALUE_TYPE_SLOT)?;
    if entry == 0 {
        return Err("RawRepresentable witness table has no RawValue.".into());
    }
    if entry & 1 == 0 {
        return Ok(entry);
    }
    let start = entry & !1;
    let tag = host
        .read(start, 1)
        .ok_or("RawValue mangled name outside mapped memory.")?[0];
    if matches!(tag, 1 | 2) {
        // A symbolic reference to a standard library type's descriptor, directly
        // or through a pointer slot, as for imported C types' raw values.
        let offset = host
            .read(start + 1, 4)
            .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap()))
            .ok_or("RawValue mangled name outside mapped memory.")?;
        let mut descriptor = (start + 1).wrapping_add_signed(offset.into());
        if tag == 2 {
            descriptor = host.read_u64(descriptor)?;
        }
        for (descriptor_symbol, metadata_symbol) in [
            ("_$sSiMn", "_$sSiN"),
            ("_$sSSMn", "_$sSSN"),
            ("_$sSbMn", "_$sSbN"),
            ("_$sSdMn", "_$sSdN"),
            ("_$ss6UInt32VMn", "_$ss6UInt32VN"),
        ] {
            if state.data_symbol(descriptor_symbol) == Some(descriptor) {
                return state
                    .data_symbol(metadata_symbol)
                    .ok_or_else(|| format!("RawValue type metadata {metadata_symbol} is not available."));
            }
        }
        return Err(format!(
            "Unsupported RawValue type with descriptor {descriptor:#x}."
        ));
    }
    let name = host.read_c_string(start)?;
    let symbol = match &name[..] {
        b"Si" => "_$sSiN",
        b"SS" => "_$sSSN",
        b"Sb" => "_$sSbN",
        b"Su" => "_$sSuN",
        b"Sd" => "_$sSdN",
        _ => {
            return Err(format!(
                "Unsupported RawValue type {}.",
                String::from_utf8_lossy(&name)
            ));
        }
    };
    state
        .data_symbol(symbol)
        .ok_or_else(|| format!("RawValue type metadata {symbol} is not available."))
}

/// Calls the guest `rawValue` getter for `self_address` into `buffer`.
fn get_raw_value(
    call: &mut SwiftCall<'_>,
    (metadata, raw_representable): (u64, u64),
    self_address: u64,
    buffer: u64,
    resume: super::Resume,
    data: Vec<u64>,
) -> Result<Outcome, String> {
    call.x[8] = buffer;
    Ok(Outcome::Call {
        target: call
            .host
            .read_u64(raw_representable + 8 * RAW_VALUE_GETTER_SLOT)?,
        args: vec![metadata, raw_representable],
        context: Some(self_address),
        resume,
        data,
    })
}

/// `RawRepresentable.hash(into:)` where RawValue: Hashable: x0 inout Hasher,
/// x1 Self, x2 Self: Hashable, x3 Self: RawRepresentable, x4 RawValue: Hashable,
/// x20 self. Combines `rawValue` into the hasher.
fn raw_hash_into(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [hasher, metadata, _, raw_representable, hashable] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let raw = RawValueType::resolve(state, call.host, raw_representable, hashable, "_$sSiSHsWP")?;
    let buffer = call.host.alloc(raw.size.max(8) as usize)?;
    let data = vec![
        hasher,
        buffer,
        hashable,
        raw.metadata,
        u64::from(raw.is_int),
    ];
    get_raw_value(
        call,
        (metadata, raw_representable),
        call.x[20],
        buffer,
        hash_raw_value,
        data,
    )
}

fn hash_raw_value(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [hasher, buffer, hashable, raw_metadata, is_int] = data[..] else {
        return Err("Corrupt hash(into:) continuation.".into());
    };
    if is_int != 0 {
        // Int.hash(into:) combines the bit pattern as one UInt64.
        let value = call.host.read_u64(buffer)?;
        let mut state = Hasher::read(call.host, hasher)?;
        state.combine(value);
        state.write(call.host, hasher)?;
        call.host.free(buffer)?;
        return Ok(Outcome::Return);
    }
    Ok(Outcome::Call {
        target: call.host.read_u64(hashable + 8 * HASHABLE_HASH_INTO_SLOT)?,
        args: vec![hasher, raw_metadata, hashable],
        context: Some(buffer),
        resume: free_and_return,
        data: vec![buffer],
    })
}

/// Frees a raw value buffer. Non-trivial raw values are leaked, not destroyed.
fn free_and_return(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    call.host.free(data[0])?;
    Ok(Outcome::Return)
}

/// `==` for RawRepresentable where RawValue: Equatable: x0 lhs, x1 rhs, x2 Self,
/// x3 Self: RawRepresentable, x4 RawValue: Equatable.
fn raw_equals(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [lhs, rhs, metadata, raw_representable, equatable] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let raw = RawValueType::resolve(state, call.host, raw_representable, equatable, "_$sSiSQsWP")?;
    let slot = raw.size.max(8).next_multiple_of(16);
    let buffer = call.host.alloc(2 * slot as usize)?;
    let data = vec![
        rhs,
        metadata,
        raw_representable,
        equatable,
        buffer,
        slot,
        raw.metadata,
        u64::from(raw.is_int),
    ];
    get_raw_value(
        call,
        (metadata, raw_representable),
        lhs,
        buffer,
        equals_rhs,
        data,
    )
}

fn equals_rhs(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [rhs, metadata, raw_representable, _, buffer, slot, ..] = data[..] else {
        return Err("Corrupt == continuation.".into());
    };
    get_raw_value(
        call,
        (metadata, raw_representable),
        rhs,
        buffer + slot,
        equals_compare,
        data.to_vec(),
    )
}

fn equals_compare(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [_, _, _, equatable, buffer, slot, raw_metadata, is_int] = data[..] else {
        return Err("Corrupt == continuation.".into());
    };
    if is_int != 0 {
        let equal = call.host.read_u64(buffer)? == call.host.read_u64(buffer + slot)?;
        call.host.free(buffer)?;
        call.x[0] = u64::from(equal);
        return Ok(Outcome::Return);
    }
    Ok(Outcome::Call {
        target: call.host.read_u64(equatable + 8 * EQUATABLE_EQUALS_SLOT)?,
        args: vec![buffer, buffer + slot, raw_metadata, equatable],
        context: Some(raw_metadata),
        resume: equals_finish,
        data: vec![buffer],
    })
}

fn equals_finish(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    call.host.free(data[0])?;
    call.x[0] &= 1;
    Ok(Outcome::Return)
}

// MARK: - Hasher

/// `Swift.Hasher` (72 bytes): `_TailBuffer` (tail bytes with the byte count in the
/// top byte), then SipHash-1-3 state v0–v3 and four reserved words. The execution
/// seed is zero, as with `SWIFT_DETERMINISTIC_HASHING`. Kept private so it can be
/// swapped for a shared helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hasher {
    tail: u64,
    v: [u64; 4],
}

impl Hasher {
    const SIZE: usize = 72;

    /// `Hasher(_seed:)`: the seed is XORed into the first key word.
    fn with_seed(seed: u64) -> Self {
        let (k0, k1) = (seed, 0_u64);
        Self {
            tail: 0,
            v: [
                0x736f_6d65_7073_6575 ^ k0,
                0x646f_7261_6e64_6f6d ^ k1,
                0x6c79_6765_6e65_7261 ^ k0,
                0x7465_6462_7974_6573 ^ k1,
            ],
        }
    }

    fn read(host: &dyn SwiftHost, address: u64) -> Result<Self, String> {
        let word = |index: u64| host.read_u64(address + 8 * index);
        Ok(Self {
            tail: word(0)?,
            v: [word(1)?, word(2)?, word(3)?, word(4)?],
        })
    }

    fn write(&self, host: &mut dyn SwiftHost, address: u64) -> Result<(), String> {
        host.write_u64(address, self.tail)?;
        for (index, value) in self.v.iter().enumerate() {
            host.write_u64(address + 8 + 8 * index as u64, *value)?;
        }
        Ok(())
    }

    fn round(&mut self) {
        let [v0, v1, v2, v3] = &mut self.v;
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13) ^ *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16) ^ *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21) ^ *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17) ^ *v2;
        *v2 = v2.rotate_left(32);
    }

    fn compress(&mut self, message: u64) {
        self.v[3] ^= message;
        self.round();
        self.v[0] ^= message;
    }

    /// `Hasher.combine(_: UInt64)`.
    fn combine(&mut self, value: u64) {
        let count = self.tail >> 56;
        let used = count & 7;
        if used == 0 {
            self.tail = self.tail.wrapping_add(8 << 56);
            self.compress(value);
            return;
        }
        let shift = used * 8;
        let chunk = self.tail | (value << shift);
        self.tail = (((count + 8) & 0xff) << 56) | (value >> (64 - shift));
        self.compress(chunk);
    }

    fn finalize(mut self) -> u64 {
        self.compress(self.tail);
        self.v[2] ^= 0xff;
        for _ in 0..3 {
            self.round();
        }
        self.v.iter().fold(0, |acc, v| acc ^ v)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{SWIFT_CONTINUATION_RETURN, SWIFT_STUB_BASE};
    use super::*;

    const GUEST: u64 = 0x9000_0000;
    const INT_METADATA: u64 = GUEST + 0x100;
    const STRING_METADATA: u64 = GUEST + 0x300;
    const BYTE_METADATA: u64 = GUEST + 0x500;
    const GUEST_COPY: u64 = 0xa000_0000;
    const GUEST_STORE_TAG: u64 = 0xa000_0010;
    /// Scratch memory for results and `self` values.
    const SCRATCH: u64 = 0xb000_0000;
    const RETURN: u64 = 0x1234;

    fn u32_at(host: &TestHost, address: u64) -> u32 {
        u32::from_le_bytes(host.read(address, 4).unwrap().try_into().unwrap())
    }

    fn relative(host: &TestHost, address: u64) -> u64 {
        address.wrapping_add_signed(i64::from(u32_at(host, address) as i32))
    }

    fn vwt(size: u64, flags: u32, extra_inhabitants: u32) -> Vec<u8> {
        let mut bytes = vec![0; VWT_SIZE];
        bytes[16..24].copy_from_slice(&GUEST_COPY.to_le_bytes());
        bytes[56..64].copy_from_slice(&GUEST_STORE_TAG.to_le_bytes());
        bytes[64..72].copy_from_slice(&size.to_le_bytes());
        bytes[72..80].copy_from_slice(&size.max(1).to_le_bytes());
        bytes[80..84].copy_from_slice(&flags.to_le_bytes());
        bytes[84..88].copy_from_slice(&extra_inhabitants.to_le_bytes());
        bytes
    }

    /// Maps guest metadata for Int (POD, no extra inhabitants), a String-like
    /// non-POD type with extra inhabitants, and a 1-byte POD type, plus scratch memory.
    fn map_types(state: &mut SwiftState, host: &mut TestHost) {
        let mut types = vec![0; 0x800];
        for (metadata, layout) in [
            (INT_METADATA, vwt(8, 7, 0)),
            (STRING_METADATA, vwt(16, 7 | VW_IS_NON_POD, 0x7fff_ffff)),
            (BYTE_METADATA, vwt(1, 0, 0)),
        ] {
            let at = (metadata - GUEST) as usize;
            let table = metadata + 0x100;
            types[at - 8..at].copy_from_slice(&table.to_le_bytes());
            types[at..at + 8].copy_from_slice(&0x200_u64.to_le_bytes());
            types[at + 0x100..at + 0x100 + VWT_SIZE].copy_from_slice(&layout);
        }
        host.map(GUEST, &types);
        host.map(SCRATCH, &[0xee; 0x100]);
        state.symbols.insert("_$sSiN", INT_METADATA);
        state.symbols.insert("_$sSSN", STRING_METADATA);
    }

    fn setup() -> (SwiftState, TestHost) {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        map_types(&mut state, &mut host);
        (state, host)
    }

    /// Calls `name` with `x` (x30 set to [`RETURN`]) and returns the next pc.
    fn invoke(
        state: &mut SwiftState,
        host: &mut TestHost,
        name: &str,
        x: &mut [u64; 32],
    ) -> Result<u64, String> {
        x[30] = RETURN;
        let mut v = [[0; 16]; 32];
        let mut call = SwiftCall {
            name,
            x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host,
        };
        state.call(&mut call).unwrap()
    }

    fn registers(args: &[(usize, u64)]) -> [u64; 32] {
        let mut x = [0; 32];
        for &(index, value) in args {
            x[index] = value;
        }
        x
    }

    /// Resumes the pending host frame as if the guest callback returned `x0`.
    fn resume(
        state: &mut SwiftState,
        host: &mut TestHost,
        x: &mut [u64; 32],
        x0: u64,
    ) -> Result<u64, String> {
        x[0] = x0;
        x[30] = SWIFT_CONTINUATION_RETURN;
        let mut v = [[0; 16]; 32];
        state.resume(&mut SwiftCall {
            name: "",
            x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host,
        })
    }

    fn array_of(state: &SwiftState, host: &mut TestHost, stride: u64, elements: &[u8]) -> u64 {
        if elements.is_empty() {
            return state.collections.layout.empty_storage;
        }
        let storage = state.collections.layout.storage_metadata;
        abi::alloc_array(
            host,
            storage,
            stride,
            elements.len() as u64 / stride,
            elements,
        )
        .unwrap()
    }

    fn words(values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn allocates_empty_and_non_empty_arrays() {
        let (result, x, state, host) = run(ALLOCATE_UNINITIALIZED, &[0, INT_METADATA], map_types);
        assert_eq!(result.unwrap(), RETURN);
        let empty = state.data_symbol(EMPTY_ARRAY_STORAGE).unwrap();
        assert_eq!((x[0], x[1]), (empty, empty + 32));
        assert_eq!(host.read_u64(empty + 8).unwrap(), IMMORTAL_REFCOUNT);
        assert_eq!(host.read_u64(empty + 16).unwrap(), 0);
        assert_eq!(host.read_u64(empty + 24).unwrap(), 0);

        let (result, x, state, host) =
            run(ALLOCATE_UNINITIALIZED, &[3, STRING_METADATA], map_types);
        result.unwrap();
        let buffer = x[0];
        assert_eq!(x[1], buffer + 32);
        let storage = state.collections.layout.storage_metadata;
        assert_eq!(host.read_u64(buffer).unwrap(), storage);
        assert_eq!(host.read_u64(buffer + 8).unwrap(), abi::INITIAL_REFCOUNT);
        assert_eq!(host.read_u64(buffer + 16).unwrap(), 3);
        assert_eq!(host.read_u64(buffer + 24).unwrap(), 6);

        let (result, ..) = run(ALLOCATE_UNINITIALIZED, &[u64::MAX, INT_METADATA], map_types);
        assert!(result.unwrap_err().contains("negative"));
    }

    #[test]
    fn indexing_iterator_reads_each_array_element_then_returns_none() {
        let (mut state, mut host) = setup();
        let array = array_metadata(&mut state, &mut host, BYTE_METADATA).unwrap();
        let buffer = array_of(&state, &mut host, 1, &[9, 27]);
        let iterator = SCRATCH + 16;
        let self_address = SCRATCH + 32;
        host.write_u64(self_address, buffer).unwrap();
        let collection_table = state.collections.layout.collection_table;
        let mut x = registers(&[
            (0, array),
            (1, collection_table),
            (8, iterator),
            (20, self_address),
        ]);
        invoke(&mut state, &mut host, MAKE_INDEXING_ITERATOR, &mut x).unwrap();
        assert_eq!(host.read_u64(iterator).unwrap(), buffer);
        assert_eq!(host.read_u64(iterator + 8).unwrap(), 0);

        let mut x = registers(&[(1, array)]);
        invoke(&mut state, &mut host, INDEXING_ITERATOR_ACCESSOR, &mut x).unwrap();
        let metadata = x[0];
        for expected in [[9, 0], [27, 0], [0, 1], [0, 1]] {
            let mut x = registers(&[(0, metadata), (8, SCRATCH), (20, iterator)]);
            invoke(&mut state, &mut host, INDEXING_ITERATOR_NEXT, &mut x).unwrap();
            assert_eq!(host.read(SCRATCH, 2).unwrap(), expected);
        }
        assert_eq!(host.read_u64(iterator + 8).unwrap(), 2);
    }

    #[test]
    fn metadata_accessor_caches_generic_struct_metadata() {
        let (result, x, mut state, mut host) = run(ARRAY_ACCESSOR, &[0, INT_METADATA], map_types);
        assert_eq!(result.unwrap(), RETURN);
        let metadata = x[0];
        assert_eq!(x[1], 0);
        let descriptor = state.data_symbol(ARRAY_DESCRIPTOR).unwrap();
        assert_eq!(host.read_u64(metadata).unwrap(), 0x200);
        assert_eq!(host.read_u64(metadata + 8).unwrap(), descriptor);
        assert_eq!(host.read_u64(metadata + 16).unwrap(), INT_METADATA);
        assert_eq!(
            array_metadata(&mut state, &mut host, INT_METADATA).unwrap(),
            metadata
        );
        assert_ne!(
            array_metadata(&mut state, &mut host, STRING_METADATA).unwrap(),
            metadata
        );

        let layout = TypeLayout::read(&host, metadata).unwrap();
        assert_eq!((layout.size, layout.stride, layout.alignment()), (8, 8, 8));
        assert!(!layout.is_pod());
        assert_eq!(layout.flags & VW_IS_NON_BITWISE_TAKABLE, 0);
        assert_eq!(layout.extra_inhabitants, POINTER_EXTRA_INHABITANTS);
        assert!(layout.witnesses.iter().all(|w| *w >= SWIFT_STUB_BASE));

        // The descriptor names Array in module Swift and points at the accessor.
        assert_eq!(u32_at(&host, descriptor), GENERIC_STRUCT_FLAGS);
        let name = relative(&host, descriptor + 8);
        assert_eq!(host.read_c_string(name).unwrap(), b"Array");
        let module = relative(&host, descriptor + 4);
        assert_eq!(
            host.read_c_string(relative(&host, module + 8)).unwrap(),
            b"Swift"
        );
        let accessor = relative(&host, descriptor + 12);
        assert!(
            state
                .stubs()
                .any(|(a, n)| a == accessor && n == ARRAY_ACCESSOR)
        );
        assert_eq!(u32_at(&host, descriptor + 24), 3);
        assert_eq!(u32_at(&host, descriptor + 36), 1);
        assert_eq!(u32_at(&host, descriptor + 40), 1);
    }

    #[test]
    fn array_value_witnesses_copy_retain_and_tag() {
        let (mut state, mut host) = setup();
        let buffer = array_of(&state, &mut host, 8, &words(&[7]));
        host.write_u64(SCRATCH, buffer).unwrap();
        let mut x = registers(&[(0, SCRATCH + 8), (1, SCRATCH)]);
        invoke(&mut state, &mut host, VWT_INIT_COPY, &mut x).unwrap();
        assert_eq!(x[0], SCRATCH + 8);
        assert_eq!(host.read_u64(SCRATCH + 8).unwrap(), buffer);
        let retained = abi::INITIAL_REFCOUNT + STRONG_EXTRA_REFCOUNT_ONE;
        assert_eq!(host.read_u64(buffer + 8).unwrap(), retained);
        let mut x = registers(&[(0, SCRATCH + 16), (1, SCRATCH)]);
        invoke(&mut state, &mut host, VWT_INIT_TAKE, &mut x).unwrap();
        assert_eq!(host.read_u64(buffer + 8).unwrap(), retained);
        assert_eq!(host.read_u64(SCRATCH + 16).unwrap(), buffer);

        // Optional<[Int]>.none is the null pointer.
        let mut x = registers(&[(0, SCRATCH + 16), (1, 1), (2, 1)]);
        invoke(&mut state, &mut host, VWT_STORE_TAG, &mut x).unwrap();
        assert_eq!(host.read_u64(SCRATCH + 16).unwrap(), 0);
        for (value, tag) in [(0, 1), (buffer, 0)] {
            host.write_u64(SCRATCH + 16, value).unwrap();
            let mut x = registers(&[(0, SCRATCH + 16), (1, 1)]);
            invoke(&mut state, &mut host, VWT_GET_TAG, &mut x).unwrap();
            assert_eq!(x[0], tag);
        }
    }

    #[test]
    fn subscript_copies_pod_elements_and_checks_bounds() {
        let (mut state, mut host) = setup();
        let buffer = array_of(&state, &mut host, 8, &words(&[11, 22, 33]));
        for (index, expected) in [(0, 11), (2, 33)] {
            let mut x = registers(&[(0, index), (1, buffer), (2, INT_METADATA), (8, SCRATCH)]);
            assert_eq!(
                invoke(&mut state, &mut host, ARRAY_SUBSCRIPT, &mut x).unwrap(),
                RETURN
            );
            assert_eq!(host.read_u64(SCRATCH).unwrap(), expected);
        }
        let empty = state.collections.layout.empty_storage;
        for (index, array) in [(3, buffer), (u64::MAX, buffer), (0, empty)] {
            let mut x = registers(&[(0, index), (1, array), (2, INT_METADATA), (8, SCRATCH)]);
            let error = invoke(&mut state, &mut host, ARRAY_SUBSCRIPT, &mut x).unwrap_err();
            assert!(error.contains("Index out of range"), "{error}");
        }
    }

    #[test]
    fn subscript_calls_guest_copy_witness_for_non_pod_elements() {
        let (mut state, mut host) = setup();
        let buffer = array_of(&state, &mut host, 16, &[1; 32]);
        let mut x = registers(&[(0, 1), (1, buffer), (2, STRING_METADATA), (8, SCRATCH)]);
        assert_eq!(
            invoke(&mut state, &mut host, ARRAY_SUBSCRIPT, &mut x).unwrap(),
            GUEST_COPY
        );
        assert_eq!(&x[..3], &[SCRATCH, buffer + 48, STRING_METADATA]);
        assert_eq!(x[30], SWIFT_CONTINUATION_RETURN);
        assert_eq!(
            resume(&mut state, &mut host, &mut x, SCRATCH).unwrap(),
            RETURN
        );
        assert_eq!(x[30], RETURN);
    }

    /// Registers for `first` on an array of `element` stored at `SCRATCH + 0x80`.
    fn first_registers(
        state: &mut SwiftState,
        host: &mut TestHost,
        element: u64,
        stride: u64,
        elements: &[u8],
    ) -> [u64; 32] {
        let metadata = array_metadata(state, host, element).unwrap();
        let buffer = array_of(state, host, stride, elements);
        host.write_u64(SCRATCH + 0x80, buffer).unwrap();
        let table = state.collections.layout.collection_table;
        registers(&[
            (0, metadata),
            (1, table),
            (8, SCRATCH),
            (20, SCRATCH + 0x80),
        ])
    }

    #[test]
    fn generic_collection_code_walks_an_array() {
        let (mut state, mut host) = setup();
        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &words(&[7, 9]));
        let [metadata, table, array] = [x[0], x[1], x[20]];
        invoke(&mut state, &mut host, generic::COUNT, &mut x).unwrap();
        assert_eq!(x[0], 2);

        // Element and Index through the base Sequence table, as `map` asks.
        let sequence = host.read_u64(table + 8).unwrap();
        let base = state.data_symbol("_$sSTTL").unwrap();
        let element = state.data_symbol("_$s7ElementSTTl").unwrap();
        let mut x = registers(&[(0, 0), (1, sequence), (2, metadata), (3, base), (4, element)]);
        invoke(&mut state, &mut host, generic::GET_ASSOCIATED_TYPE, &mut x).unwrap();
        assert_eq!(x[0], INT_METADATA);

        // Read element 1 through the coroutine, then step past the end.
        host.write_u64(SCRATCH + 0x40, 1).unwrap();
        let mut x = registers(&[(0, SCRATCH + 0x100), (1, SCRATCH + 0x40), (2, metadata), (3, table), (20, array)]);
        invoke(&mut state, &mut host, generic::SUBSCRIPT_READ, &mut x).unwrap();
        assert_eq!(x[0], state.stub_address(generic::SUBSCRIPT_READ_END).unwrap());
        assert_eq!(host.read_u64(x[1]).unwrap(), 9);
        let mut x = registers(&[(0, SCRATCH + 0x40), (1, metadata), (2, table), (20, array)]);
        invoke(&mut state, &mut host, generic::FORM_INDEX_AFTER, &mut x).unwrap();
        assert_eq!(host.read_u64(SCRATCH + 0x40).unwrap(), 2);
        let mut x = registers(&[(0, array), (1, SCRATCH + 0x40), (2, metadata), (3, table)]);
        invoke(&mut state, &mut host, generic::EXPECT_END, &mut x).unwrap();
        host.write_u64(SCRATCH + 0x40, 2).unwrap();
        let mut x = registers(&[(0, SCRATCH + 0x100), (1, SCRATCH + 0x40), (2, metadata), (3, table), (20, array)]);
        assert!(invoke(&mut state, &mut host, generic::SUBSCRIPT_READ, &mut x).is_err());
    }

    #[test]
    fn contiguous_arrays_grow_and_become_arrays() {
        let (mut state, mut host) = setup();
        let mut x = registers(&[(0, 0), (1, INT_METADATA)]);
        invoke(&mut state, &mut host, generic::CONTIGUOUS_ACCESSOR, &mut x).unwrap();
        let metadata = x[0];
        let mut x = registers(&[(0, INT_METADATA)]);
        invoke(&mut state, &mut host, generic::CONTIGUOUS_INIT, &mut x).unwrap();
        host.write_u64(SCRATCH + 0x80, x[0]).unwrap();
        let mut x = registers(&[(0, 3), (1, metadata), (20, SCRATCH + 0x80)]);
        invoke(&mut state, &mut host, generic::CONTIGUOUS_RESERVE, &mut x).unwrap();
        let buffer = host.read_u64(SCRATCH + 0x80).unwrap();
        assert_eq!(host.read_u64(buffer + abi::ARRAY_CAPACITY_OFFSET).unwrap() >> 1, 3);
        for value in [5_u64, 6] {
            host.write_u64(SCRATCH + 0x40, value).unwrap();
            let mut x = registers(&[(0, SCRATCH + 0x40), (1, metadata), (20, SCRATCH + 0x80)]);
            invoke(&mut state, &mut host, generic::CONTIGUOUS_APPEND, &mut x).unwrap();
        }
        // Appending within the reserved capacity kept the buffer.
        assert_eq!(host.read_u64(SCRATCH + 0x80).unwrap(), buffer);
        assert_eq!(host.read_u64(buffer + abi::ARRAY_COUNT_OFFSET).unwrap(), 2);
        let mut x = registers(&[(0, SCRATCH + 0x80), (1, INT_METADATA), (2, metadata)]);
        invoke(&mut state, &mut host, "_$sSaySayxGqd__c7ElementQyd__RszSTRd__lufC", &mut x).unwrap();
        assert_eq!(x[0], buffer);
    }

    #[test]
    fn is_empty_counts_the_array() {
        let (mut state, mut host) = setup();
        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &words(&[42]));
        assert_eq!(invoke(&mut state, &mut host, COLLECTION_IS_EMPTY, &mut x).unwrap(), RETURN);
        assert_eq!(x[0], 0);
        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &[]);
        assert_eq!(invoke(&mut state, &mut host, COLLECTION_IS_EMPTY, &mut x).unwrap(), RETURN);
        assert_eq!(x[0], 1);
    }

    #[test]
    fn first_encodes_optional_with_an_extra_tag_byte() {
        let (mut state, mut host) = setup();
        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &words(&[42, 43]));
        assert_eq!(
            invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap(),
            RETURN
        );
        assert_eq!(host.read_u64(SCRATCH).unwrap(), 42);
        assert_eq!(host.read(SCRATCH + 8, 2).unwrap(), [0, 0xee]);

        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &[]);
        invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap();
        assert_eq!(host.read_u64(SCRATCH).unwrap(), 0);
        assert_eq!(host.read(SCRATCH + 8, 2).unwrap(), [1, 0xee]);

        host.write(SCRATCH, &[0xee; 4]).unwrap();
        let mut x = first_registers(&mut state, &mut host, BYTE_METADATA, 1, &[]);
        invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap();
        assert_eq!(host.read(SCRATCH, 3).unwrap(), [0, 1, 0xee]);

        // A witness table instantiated elsewhere is recognized by its descriptor.
        let mut x = first_registers(&mut state, &mut host, BYTE_METADATA, 1, &[9]);
        let conformance = state.data_symbol(COLLECTION_CONFORMANCE).unwrap();
        host.write_u64(SCRATCH + 0x90, conformance).unwrap();
        x[1] = SCRATCH + 0x90;
        invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap();
        assert_eq!(host.read(SCRATCH, 2).unwrap(), [9, 0]);
    }

    #[test]
    fn first_uses_payload_witnesses_for_extra_inhabitants() {
        // Non-empty: copy through the guest witness; no tag byte is written.
        let (mut state, mut host) = setup();
        let mut x = first_registers(&mut state, &mut host, STRING_METADATA, 16, &[5; 16]);
        assert_eq!(
            invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap(),
            GUEST_COPY
        );
        assert_eq!(x[0], SCRATCH);
        assert_eq!(
            resume(&mut state, &mut host, &mut x, SCRATCH).unwrap(),
            RETURN
        );
        assert_eq!(host.read(SCRATCH + 16, 1).unwrap(), [0xee]);

        // Empty: the element's storeEnumTagSinglePayload stores case 1 of 1.
        let mut x = first_registers(&mut state, &mut host, STRING_METADATA, 16, &[]);
        let pc = invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap();
        assert_eq!(pc, GUEST_STORE_TAG);
        assert_eq!(&x[..4], &[SCRATCH, 1, 1, STRING_METADATA]);
        assert_eq!(resume(&mut state, &mut host, &mut x, 0).unwrap(), RETURN);
    }

    #[test]
    fn first_rejects_other_collections() {
        let (mut state, mut host) = setup();
        let mut x = first_registers(&mut state, &mut host, INT_METADATA, 8, &[]);
        x[1] = SCRATCH + 0xa0;
        host.write_u64(SCRATCH + 0xa0, 0).unwrap();
        let error = invoke(&mut state, &mut host, COLLECTION_FIRST, &mut x).unwrap_err();
        assert!(error.contains("only supported for Array"));
    }

    #[test]
    fn single_payload_tags_follow_the_runtime_layout() {
        let (_, mut host) = setup();
        let layout = |size, extra_inhabitants| TypeLayout {
            witnesses: [0; 8],
            size,
            stride: size,
            flags: 0,
            extra_inhabitants,
        };
        // Empty case 299 of a 1-byte payload: payload byte 43, extra tag 2.
        assert_eq!(extra_tag_bytes(1, 300, 0), 1);
        assert!(store_single_payload_tag(&mut host, SCRATCH, 300, 300, &layout(1, 0)).unwrap());
        assert_eq!(host.read(SCRATCH, 2).unwrap(), [43, 2]);
        assert_eq!(extra_tag_bytes(0, 1, 0), 1);
        assert_eq!(extra_tag_bytes(8, 1, 1), 0);
        assert_eq!(extra_tag_bytes(1, 70_000, 0), 2);
        // Extra inhabitant cases belong to the payload's witness.
        assert!(!store_single_payload_tag(&mut host, SCRATCH, 1, 1, &layout(8, 5)).unwrap());
        assert!(store_single_payload_tag(&mut host, SCRATCH, 0, 1, &layout(8, 5)).unwrap());
    }

    #[test]
    fn protocol_descriptors_point_requirements_into_their_lists() {
        let (state, host) = setup();
        let symbol = |name: &str| state.data_symbol(name).unwrap();
        let module = symbol(SWIFT_MODULE);
        let check = |protocol: &str, name: &[u8], signature: u32, requirements: &[(&str, u32)]| {
            let address = symbol(protocol);
            assert_eq!(u32_at(&host, address), PROTOCOL_FLAGS);
            assert_eq!(relative(&host, address + 4), module);
            assert_eq!(
                host.read_c_string(relative(&host, address + 8)).unwrap(),
                name
            );
            assert_eq!(u32_at(&host, address + 12), signature);
            assert_eq!(u32_at(&host, address + 16), requirements.len() as u32);
            let list = address + 24 + 12 * u64::from(signature);
            for (index, (descriptor, flags)) in requirements.iter().enumerate() {
                let entry = list + 8 * index as u64;
                assert_eq!(symbol(descriptor), entry, "{descriptor}");
                assert_eq!(u32_at(&host, entry), *flags, "{descriptor}");
            }
            address
        };
        let equatable = check("_$sSQMp", b"Equatable", 0, &[("_$sSQ2eeoiySbx_xtFZTq", 1)]);
        let hashable = check(
            "_$sSHMp",
            b"Hashable",
            1,
            &[
                ("_$sSHSQTb", 0),
                ("_$sSH9hashValueSivgTq", 0x13),
                ("_$sSH4hash4intoys6HasherVz_tFTq", 0x11),
                ("_$sSH13_rawHashValue4seedS2i_tFTq", 0x11),
            ],
        );
        // Requirement signature: Self: Equatable.
        assert_eq!(u32_at(&host, hashable + 24), GENERIC_REQ_PROTOCOL_KEY);
        assert_eq!(
            host.read_c_string(relative(&host, hashable + 28)).unwrap(),
            b"x"
        );
        assert_eq!(relative(&host, hashable + 32), equatable);
        // _rawHashValue(seed:) has a default implementation.
        let default = relative(&host, symbol("_$sSH13_rawHashValue4seedS2i_tFTq") + 4);
        assert!(
            state
                .stubs()
                .any(|(a, n)| a == default && n == HASHABLE_RAW_HASH)
        );
        assert_eq!(
            u32_at(&host, symbol("_$sSH4hash4intoys6HasherVz_tFTq") + 4),
            0
        );

        let raw = check(
            "_$sSYMp",
            b"RawRepresentable",
            0,
            &[
                ("_$s8RawValueSYTl", 7),
                ("_$sSY8rawValuexSg03RawB0Qz_tcfCTq", 2),
                ("_$sSY8rawValue03RawB0QzvgTq", 0x13),
            ],
        );
        assert_eq!(
            host.read_c_string(relative(&host, raw + 20)).unwrap(),
            b"RawValue"
        );

        // Conformance descriptors: protocol, type descriptor, complete witness table.
        // Collection's first slot is its base Sequence conformance.
        for (conformance, protocol, witness, slot) in [
            (COLLECTION_CONFORMANCE, "_$sSlMp", ARRAY_COLLECTION_WITNESS, 2),
            (DESCRIPTION_CONFORMANCE, CSC_PROTOCOL, ARRAY_DESCRIPTION, 1),
        ] {
            let address = symbol(conformance);
            assert_eq!(relative(&host, address), symbol(protocol));
            assert_eq!(relative(&host, address + 4), symbol(ARRAY_DESCRIPTOR));
            assert_eq!(u32_at(&host, address + 12), 0);
            let table = relative(&host, address + 8);
            assert_eq!(host.read_u64(table).unwrap(), address);
            let entry = host.read_u64(table + 8 * slot).unwrap();
            assert!(state.stubs().any(|(a, n)| a == entry && n == witness));
        }
        let collection_table = relative(&host, symbol(COLLECTION_CONFORMANCE) + 8);
        let sequence_table = host.read_u64(collection_table + 8).unwrap();
        assert_eq!(host.read_u64(sequence_table).unwrap(), symbol(SEQUENCE_CONFORMANCE));
    }

    const SELF_HASHABLE: u64 = 0xd000_0000;
    const SELF_RAW: u64 = 0xd000_0100;
    const RAW_HASHABLE: u64 = 0xd000_0200;
    const INT_HASHABLE: u64 = 0xd000_0300;
    const INT_EQUATABLE: u64 = 0xd000_0400;
    const RAW_EQUATABLE: u64 = 0xd000_0500;
    const SELF_VALUE: u64 = 0xd000_1000;
    const SELF_METADATA: u64 = 0x9999;
    const SELF_HASH_INTO: u64 = 0xe000_0000;
    const RAW_VALUE_GETTER: u64 = 0xe000_0010;
    const RAW_HASH_INTO_WITNESS: u64 = 0xe000_0020;
    const RAW_EQUALS_WITNESS: u64 = 0xe000_0030;

    /// Guest witness tables for an enum whose RawValue is Int.
    fn witness_setup(state: &mut SwiftState, host: &mut TestHost) {
        map_types(state, host);
        host.map(0xd000_0000, &[0; 0x2000]);
        for (address, value) in [
            (SELF_HASHABLE + 8 * 3, SELF_HASH_INTO),
            (SELF_RAW + 8, INT_METADATA),
            (SELF_RAW + 8 * 3, RAW_VALUE_GETTER),
            (RAW_HASHABLE + 8 * 3, RAW_HASH_INTO_WITNESS),
            (RAW_EQUATABLE + 8, RAW_EQUALS_WITNESS),
            (SELF_VALUE, 2),
        ] {
            host.write_u64(address, value).unwrap();
        }
        state.symbols.insert("_$sSiSHsWP", INT_HASHABLE);
        state.symbols.insert("_$sSiSQsWP", INT_EQUATABLE);
    }

    #[test]
    fn hash_value_calls_self_hash_into_and_finalizes() {
        let mut args = [0; 21];
        args[..2].copy_from_slice(&[SELF_METADATA, SELF_HASHABLE]);
        args[20] = SELF_VALUE;
        let (result, mut x, mut state, mut host) = run(RAW_HASH_VALUE, &args, witness_setup);
        assert_eq!(result.unwrap(), SELF_HASH_INTO);
        let hasher = x[0];
        assert_eq!(&x[1..3], &[SELF_METADATA, SELF_HASHABLE]);
        assert_eq!(x[20], SELF_VALUE);
        assert_eq!(Hasher::read(&host, hasher).unwrap(), Hasher::with_seed(0));
        // The guest combines 2 into the hasher, then returns.
        let mut expected = Hasher::with_seed(0);
        expected.combine(2);
        expected.write(&mut host, hasher).unwrap();
        assert_eq!(resume(&mut state, &mut host, &mut x, 0).unwrap(), RETURN);
        assert_eq!(x[0], expected.finalize());

        // _rawHashValue(seed:) and the Hashable default seed the hasher.
        for name in [RAW_RAW_HASH, HASHABLE_RAW_HASH] {
            let mut args = [0; 21];
            args[..3].copy_from_slice(&[77, SELF_METADATA, SELF_HASHABLE]);
            args[20] = SELF_VALUE;
            let (result, x, _, host) = run(name, &args, witness_setup);
            assert_eq!(result.unwrap(), SELF_HASH_INTO);
            assert_eq!(Hasher::read(&host, x[0]).unwrap(), Hasher::with_seed(77));
        }
    }

    #[test]
    fn hash_into_combines_the_raw_value() {
        let (mut state, mut host) = setup();
        witness_setup(&mut state, &mut host);
        let hasher = host.alloc(Hasher::SIZE).unwrap();
        Hasher::with_seed(0).write(&mut host, hasher).unwrap();
        let args = [
            (0, hasher),
            (1, SELF_METADATA),
            (2, SELF_HASHABLE),
            (3, SELF_RAW),
            (4, INT_HASHABLE),
            (20, SELF_VALUE),
        ];

        // Int RawValue: combined on the host.
        let mut x = registers(&args);
        let pc = invoke(&mut state, &mut host, RAW_HASH_INTO, &mut x).unwrap();
        assert_eq!(pc, RAW_VALUE_GETTER);
        assert_eq!(&x[..2], &[SELF_METADATA, SELF_RAW]);
        assert_eq!(x[20], SELF_VALUE);
        // The guest rawValue getter writes 2 to the indirect result.
        host.write_u64(x[8], 2).unwrap();
        assert_eq!(resume(&mut state, &mut host, &mut x, 0).unwrap(), RETURN);
        let mut expected = Hasher::with_seed(0);
        expected.combine(2);
        assert_eq!(Hasher::read(&host, hasher).unwrap(), expected);

        // Another RawValue: Hashable table gets its own hash(into:) call.
        let mut x = registers(&args);
        x[4] = RAW_HASHABLE;
        let pc = invoke(&mut state, &mut host, RAW_HASH_INTO, &mut x).unwrap();
        assert_eq!(pc, RAW_VALUE_GETTER);
        let buffer = x[8];
        let pc = resume(&mut state, &mut host, &mut x, 0).unwrap();
        assert_eq!(pc, RAW_HASH_INTO_WITNESS);
        assert_eq!(&x[..3], &[hasher, INT_METADATA, RAW_HASHABLE]);
        assert_eq!(x[20], buffer);
        assert_eq!(resume(&mut state, &mut host, &mut x, 0).unwrap(), RETURN);
    }

    #[test]
    fn equals_compares_raw_values() {
        let (lhs, rhs) = (SELF_VALUE, SELF_VALUE + 8);
        for (lhs_raw, rhs_raw, expected) in [(4, 4, 1), (4, 5, 0)] {
            let args = [lhs, rhs, SELF_METADATA, SELF_RAW, INT_EQUATABLE];
            let (result, mut x, mut state, mut host) = run(RAW_EQUALS, &args, witness_setup);
            assert_eq!(result.unwrap(), RAW_VALUE_GETTER);
            assert_eq!(x[20], lhs);
            host.write_u64(x[8], lhs_raw).unwrap();
            let pc = resume(&mut state, &mut host, &mut x, 0).unwrap();
            assert_eq!(pc, RAW_VALUE_GETTER);
            assert_eq!(x[20], rhs);
            host.write_u64(x[8], rhs_raw).unwrap();
            assert_eq!(resume(&mut state, &mut host, &mut x, 0).unwrap(), RETURN);
            assert_eq!(x[0], expected);
        }

        // A RawValue whose Equatable table is not Int's calls its == witness.
        let args = [lhs, rhs, SELF_METADATA, SELF_RAW, RAW_EQUATABLE];
        let (result, mut x, mut state, mut host) = run(RAW_EQUALS, &args, witness_setup);
        assert_eq!(result.unwrap(), RAW_VALUE_GETTER);
        let first = x[8];
        assert_eq!(
            resume(&mut state, &mut host, &mut x, 0).unwrap(),
            RAW_VALUE_GETTER
        );
        let second = x[8];
        let pc = resume(&mut state, &mut host, &mut x, 0).unwrap();
        assert_eq!(pc, RAW_EQUALS_WITNESS);
        assert_eq!(&x[..4], &[first, second, INT_METADATA, RAW_EQUATABLE]);
        assert_eq!(x[20], INT_METADATA);
        assert_eq!(
            resume(&mut state, &mut host, &mut x, 0xff01).unwrap(),
            RETURN
        );
        assert_eq!(x[0], 1);
    }

    #[test]
    fn raw_value_mangled_names_resolve() {
        let (state, mut host) = setup();
        host.map(0xd000_0000, &[0; 16]);
        host.map(0xd000_0100, b"Si\0\0");
        host.write_u64(0xd000_0008, 0xd000_0101).unwrap();
        assert_eq!(
            associated_raw_value(&state, &host, 0xd000_0000).unwrap(),
            INT_METADATA
        );
        host.write_u64(0xd000_0008, STRING_METADATA).unwrap();
        assert_eq!(
            associated_raw_value(&state, &host, 0xd000_0000).unwrap(),
            STRING_METADATA
        );
    }

    #[test]
    fn description_formats_strings_and_ints() {
        let (mut state, mut host) = setup();
        let strings: Vec<u8> = [&b"/tmp"[..], b"say \"hi\"\n", b"a much longer path string"]
            .iter()
            .flat_map(|s| abi::make_string(&mut host, s).unwrap())
            .flat_map(u64::to_le_bytes)
            .collect();
        for (element, stride, elements, expected) in [
            (
                INT_METADATA,
                8,
                words(&[1, (-2_i64) as u64]),
                &b"[1, -2]"[..],
            ),
            (INT_METADATA, 8, Vec::new(), b"[]"),
            (
                STRING_METADATA,
                16,
                strings,
                br#"["/tmp", "say \"hi\"\n", "a much longer path string"]"#,
            ),
        ] {
            let mut x = first_registers(&mut state, &mut host, element, stride, &elements);
            invoke(&mut state, &mut host, ARRAY_DESCRIPTION, &mut x).unwrap();
            assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), expected);
        }
    }

    #[test]
    fn hasher_matches_siphash13() {
        // With a zero execution seed, combining UInt64 words then finalizing is
        // SipHash-1-3 of their little-endian bytes under a zero key.
        let mut hasher = Hasher::with_seed(0);
        hasher.combine(0);
        assert_eq!(hasher.finalize(), siphash13(&[0; 8]));
        let mut hasher = Hasher::with_seed(0);
        hasher.combine(0x0706_0504_0302_0100);
        hasher.combine(0x0f0e_0d0c_0b0a_0908);
        assert_eq!(hasher.finalize(), siphash13(&(0..16).collect::<Vec<u8>>()));
        assert_eq!(Hasher::with_seed(0).finalize(), siphash13(&[]));
    }

    /// Independent SipHash-1-3 with a zero key.
    fn siphash13(message: &[u8]) -> u64 {
        let mut v: [u64; 4] = [
            0x736f_6d65_7073_6575,
            0x646f_7261_6e64_6f6d,
            0x6c79_6765_6e65_7261,
            0x7465_6462_7974_6573,
        ];
        let round = |v: &mut [u64; 4]| {
            v[0] = v[0].wrapping_add(v[1]);
            v[1] = v[1].rotate_left(13) ^ v[0];
            v[0] = v[0].rotate_left(32);
            v[2] = v[2].wrapping_add(v[3]);
            v[3] = v[3].rotate_left(16) ^ v[2];
            v[0] = v[0].wrapping_add(v[3]);
            v[3] = v[3].rotate_left(21) ^ v[0];
            v[2] = v[2].wrapping_add(v[1]);
            v[1] = v[1].rotate_left(17) ^ v[2];
            v[2] = v[2].rotate_left(32);
        };
        let mut blocks: Vec<u64> = message
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| u64::from_le_bytes(*chunk))
            .collect();
        let mut last = (message.len() as u64 & 0xff) << 56;
        for (index, byte) in message[message.len() / 8 * 8..].iter().enumerate() {
            last |= u64::from(*byte) << (8 * index);
        }
        blocks.push(last);
        for block in blocks {
            v[3] ^= block;
            round(&mut v);
            v[0] ^= block;
        }
        v[2] ^= 0xff;
        for _ in 0..3 {
            round(&mut v);
        }
        v[0] ^ v[1] ^ v[2] ^ v[3]
    }

    #[test]
    fn all_satisfy_calls_the_predicate_until_an_element_fails() {
        const PREDICATE: u64 = 0xc000_0000;
        const CONTEXT: u64 = 0xc000_1000;
        let (mut state, mut host) = setup();
        let metadata = array_metadata(&mut state, &mut host, INT_METADATA).unwrap();
        let elements: Vec<u8> = [2_u64, 4, 5, 6]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let array = abi::alloc_array(&mut host, 0, 8, 4, &elements).unwrap();
        host.write_u64(SCRATCH, array).unwrap();
        // swift_getWitnessTable returns this pattern for every element type.
        let conformance = state.data_symbol(SEQUENCE_CONFORMANCE).unwrap();
        let table = relative(&host, conformance + 8);
        assert_eq!(host.read_u64(table).unwrap(), conformance);

        let run_with = |state: &mut SwiftState,
                        host: &mut TestHost,
                        limit: u64,
                        throws: bool|
         -> ([u64; 32], Vec<u64>) {
            let mut seen = Vec::new();
            let mut x = [0; 32];
            x[..4].copy_from_slice(&[PREDICATE, CONTEXT, metadata, table]);
            x[20] = SCRATCH;
            let mut predicate = |target: u64, x: &mut [u64; 32], host: &mut TestHost| {
                assert_eq!((target, x[20], x[21]), (PREDICATE, CONTEXT, 0));
                let value = host.read_u64(x[0]).unwrap();
                seen.push(value);
                if throws {
                    x[21] = 0xe770;
                }
                x[0] = u64::from(value < limit);
            };
            run_guest(state, host, ALL_SATISFY, &mut x, &mut predicate).unwrap();
            (x, seen)
        };
        let (x, seen) = run_with(&mut state, &mut host, 10, false);
        assert_eq!((x[0], x[20], x[21]), (1, SCRATCH, 0));
        assert_eq!(seen, [2, 4, 5, 6]);
        let (x, seen) = run_with(&mut state, &mut host, 5, false);
        assert_eq!(x[0], 0);
        assert_eq!(seen, [2, 4, 5]);
        let (x, seen) = run_with(&mut state, &mut host, 10, true);
        assert_eq!((x[20], x[21]), (SCRATCH, 0xe770));
        assert_eq!(seen, [2]);

        // Other sequences are reported rather than misread.
        let mut x = [0; 32];
        x[..4].copy_from_slice(&[PREDICATE, CONTEXT, metadata, SCRATCH + 0x80]);
        host.write_u64(SCRATCH + 0x80, 0).unwrap();
        let error = run_guest(
            &mut state,
            &mut host,
            ALL_SATISFY,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap_err();
        assert!(error.contains("only supported for Array"), "{error}");
    }
}
