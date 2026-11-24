//! Protocol conformance lookup and existentials of Swift protocols.
//!
//! Each image lists its conformances in `__TEXT,__swift5_proto` as 32-bit relative
//! pointers to `ProtocolConformanceDescriptor`s, and its protocols in
//! `__TEXT,__swift5_protos` as relative indirectable pointers to protocol
//! descriptors (`include/swift/ABI/Metadata.h`, `ProtocolConformance.cpp`). A
//! conformance names its protocol, its type (a nominal type descriptor, directly
//! or through a pointer slot, or an Objective-C class by name or reference), its
//! witness table pattern, and flags. Lookups walk a class's superclasses, so a
//! subclass inherits its ancestors' conformances, and are cached per type and
//! protocol.
//!
//! A conditional conformance, such as `Array: P where Element: P`, lists generic
//! requirements on the conforming type's parameters. A lookup checks each one
//! against the type's generic arguments and keeps the conformances it found, whose
//! witness tables `swift_getWitnessTable` stores before the instantiated table, as
//! the conformance's witnesses expect. The standard library's conformances are host
//! records (see [`super::stdlib`]) searched after the images' own.
//!
//! Opaque existentials of Swift protocols are `Any` with one witness table per
//! protocol after the type metadata, so they share `Any`'s value witnesses. Values
//! that do not fit the three-word buffer live in a box from `swift_allocBox`.

use super::*;

/// `ConformanceFlags` type reference kinds.
const TYPE_REFERENCE_SHIFT: u32 = 3;
const TYPE_REFERENCE_MASK: u32 = 7;
const DIRECT_TYPE_DESCRIPTOR: u32 = 0;
const INDIRECT_TYPE_DESCRIPTOR: u32 = 1;
const DIRECT_OBJC_CLASS_NAME: u32 = 2;
const INDIRECT_OBJC_CLASS: u32 = 3;
/// Records beyond this many per section mean a corrupt section.
const MAX_RECORDS: u64 = 1 << 20;
/// `GenericRequirementFlags`: the kind, and whether the requirement passes a key
/// argument (a witness table for a protocol requirement).
const REQUIREMENT_KIND: u32 = 0x1f;
const REQUIREMENT_PROTOCOL: u32 = 0;
const REQUIREMENT_HAS_KEY_ARGUMENT: u32 = 0x80;
/// Generic arguments of struct and enum metadata start after the kind and the
/// descriptor.
const VALUE_GENERIC_ARGUMENTS: u64 = 16;

pub(super) const CONFORMS_TO_PROTOCOL: [&str; 3] = [
    "_swift_conformsToProtocol",
    "_swift_conformsToProtocol2",
    "_swift_conformsToProtocolCommon",
];
pub(super) const GET_EXISTENTIAL_METADATA: &str = "_swift_getExistentialTypeMetadata";
pub(super) const ALLOC_BOX: &str = "_swift_allocBox";

/// The loaded images' conformance and protocol records.
#[derive(Default)]
pub struct Records {
    /// Conformance descriptor addresses.
    conformances: Vec<u64>,
    /// Protocol descriptor addresses.
    protocols: Vec<u64>,
}

/// A conformance that a lookup found, the type its witness table is for, and the
/// conformances that satisfy its conditional requirements, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Conformance {
    pub descriptor: u64,
    pub metadata: u64,
    pub conditions: Vec<Conformance>,
}

fn load_records(host: &dyn SwiftHost, standard: &[u64]) -> Result<Records, String> {
    let mut records = Records::default();
    for (start, size) in host.swift_sections(b"__swift5_proto") {
        if size / 4 > MAX_RECORDS {
            return Err(format!(
                "Swift conformance section at {start:#x} is too large."
            ));
        }
        for slot in (start..start + size).step_by(4) {
            let descriptor = relative(host, slot)?;
            if descriptor != 0 {
                records.conformances.push(descriptor);
            }
        }
    }
    // The standard library's conformances come after the app's, as a library loaded
    // later than the app would.
    records.conformances.extend_from_slice(standard);
    for (start, size) in host.swift_sections(b"__swift5_protos") {
        if size / 4 > MAX_RECORDS {
            return Err(format!(
                "Swift protocol section at {start:#x} is too large."
            ));
        }
        for slot in (start..start + size).step_by(4) {
            // A RelativeContextPointerIntPair: bit 0 marks an indirect pointer and
            // bit 1 is a reserved flag.
            let raw = read_u32(host, slot)? as i32;
            if raw == 0 {
                continue;
            }
            let target = slot.wrapping_add_signed(i64::from(raw & !3));
            let descriptor = if raw & 1 != 0 {
                host.read_u64(target)?
            } else {
                target
            };
            if descriptor != 0 {
                records.protocols.push(descriptor);
            }
        }
    }
    Ok(records)
}

fn records<'a>(casts: &'a mut State, host: &dyn SwiftHost) -> Result<&'a Records, String> {
    if casts.records.is_none() {
        casts.records = Some(load_records(host, &casts.standard_conformances)?);
    }
    Ok(casts.records.as_ref().unwrap())
}

/// A Swift protocol declared in `module` with the name `name`, from the images'
/// protocol records.
pub(super) fn protocol_named(
    casts: &mut State,
    host: &dyn SwiftHost,
    module: &[u8],
    name: &[u8],
) -> Result<Option<u64>, String> {
    let protocols = records(casts, host)?.protocols.clone();
    for protocol in protocols {
        if read_u32(host, protocol)? & 0x1f != CONTEXT_PROTOCOL
            || context_name(host, protocol)?.as_bytes() != name
        {
            continue;
        }
        let parent = indirectable(host, protocol + 4)?;
        if parent != 0
            && read_u32(host, parent)? & 0x1f == CONTEXT_MODULE
            && context_name(host, parent)?.as_bytes() == module
        {
            return Ok(Some(protocol));
        }
    }
    Ok(None)
}

/// One type in a conformance search: its nominal type descriptor and, for classes,
/// the class object, with the metadata a witness table for it is instantiated with.
struct Candidate {
    metadata: u64,
    descriptor: Option<u64>,
    class: Option<u64>,
}

fn candidates(host: &dyn SwiftHost, metadata: u64) -> Result<Vec<Candidate>, String> {
    let mut class = match kind(host, metadata)? {
        Kind::Class => metadata,
        Kind::ObjcWrapper => host.read_u64(metadata + 8)?,
        _ => {
            return Ok(vec![Candidate {
                metadata,
                descriptor: descriptor(host, metadata)?,
                class: None,
            }]);
        }
    };
    let mut chain = Vec::new();
    while class != 0 {
        if chain.len() >= 1024 {
            return Err(format!(
                "Objective-C superclass chain at {metadata:#x} does not end."
            ));
        }
        let swift = host.class_is_swift(class)?;
        let descriptor = if swift {
            Some(host.read_u64(class + 64)?).filter(|descriptor| *descriptor != 0)
        } else {
            None
        };
        chain.push(Candidate {
            // A Swift ancestor's witness table is instantiated for that ancestor.
            metadata: if swift { class } else { metadata },
            descriptor,
            class: Some(class),
        });
        class = host.class_superclass(class)?;
    }
    Ok(chain)
}

/// Whether the conformance at `record` is for `candidate`'s type.
fn matches_type(host: &dyn SwiftHost, record: u64, candidate: &Candidate) -> Result<bool, String> {
    let flags = read_u32(host, record + 12)?;
    let reference = relative(host, record + 4)?;
    if reference == 0 {
        return Ok(false);
    }
    Ok(
        match (flags >> TYPE_REFERENCE_SHIFT) & TYPE_REFERENCE_MASK {
            DIRECT_TYPE_DESCRIPTOR => candidate.descriptor == Some(reference),
            INDIRECT_TYPE_DESCRIPTOR => {
                candidate.descriptor.is_some()
                    && candidate.descriptor == Some(host.read_u64(reference)?)
            }
            DIRECT_OBJC_CLASS_NAME => match candidate.class {
                Some(class) => host.class_name(class)? == host.read_c_string(reference)?,
                None => false,
            },
            INDIRECT_OBJC_CLASS => match candidate.class {
                Some(class) => {
                    let named = host.read_u64(reference)?;
                    named == class
                        || (named != 0 && host.class_name(named)? == host.class_name(class)?)
                }
                None => false,
            },
            _ => false,
        },
    )
}

/// `swift_conformsToProtocol`'s search: the conformance of `metadata`, or of its
/// nearest ancestor class, to the Swift protocol descriptor `protocol`.
pub(super) fn find_conformance(
    casts: &mut State,
    host: &dyn SwiftHost,
    metadata: u64,
    protocol: u64,
) -> Result<Option<Conformance>, String> {
    if let Some(found) = casts.conformances.get(&(metadata, protocol)) {
        return Ok(found.clone());
    }
    let conformances: Vec<u64> = records(casts, host)?
        .conformances
        .iter()
        .copied()
        .filter(|&record| indirectable(host, record).ok() == Some(protocol))
        .collect();
    let mut found = None;
    if !conformances.is_empty() {
        'search: for candidate in candidates(host, metadata)? {
            for &record in &conformances {
                if !matches_type(host, record, &candidate)? {
                    continue;
                }
                // A type has at most one conformance to a protocol, so one whose
                // conditions fail means the type does not conform.
                found = conditions(casts, host, record, candidate.metadata)?.map(|conditions| {
                    Conformance {
                        descriptor: record,
                        metadata: candidate.metadata,
                        conditions,
                    }
                });
                break 'search;
            }
        }
    }
    casts.conformances.insert((metadata, protocol), found.clone());
    Ok(found)
}

/// Checks the conditional requirements of the conformance at `record` for
/// `metadata`: the conformances that pass witness tables, or `None` when one is not
/// met.
fn conditions(
    casts: &mut State,
    host: &dyn SwiftHost,
    record: u64,
    metadata: u64,
) -> Result<Option<Vec<Conformance>>, String> {
    let flags = read_u32(host, record + 12)?;
    let count = u64::from((flags >> 8) & 0xff);
    let mut start = record + 16;
    if flags & CONFORMANCE_RETROACTIVE != 0 {
        start += 4;
    }
    let mut found = Vec::new();
    for index in 0..count {
        let requirement = start + GENERIC_REQUIREMENT_BYTES * index;
        let requirement_flags = read_u32(host, requirement)?;
        if requirement_flags & REQUIREMENT_KIND != REQUIREMENT_PROTOCOL {
            return Err(format!(
                "The conformance of '{}' has a conditional requirement of kind {}, which is unsupported.",
                describe(casts, host, metadata),
                requirement_flags & REQUIREMENT_KIND
            ));
        }
        let parameter = generic_parameter(casts, host, relative(host, requirement + 4)?, metadata)?;
        // A RelativeIndirectablePointerIntPair: bit 0 marks an indirect pointer and
        // bit 1 an Objective-C protocol.
        let raw = read_u32(host, requirement + 8)? as i32;
        if raw & 2 != 0 {
            return Err(format!(
                "The conformance of '{}' requires an Objective-C protocol, which is unsupported.",
                describe(casts, host, metadata)
            ));
        }
        let target = (requirement + 8).wrapping_add_signed(i64::from(raw & !3));
        let protocol = if raw & 1 != 0 {
            host.read_u64(target)?
        } else {
            target
        };
        match find_conformance(casts, host, parameter, protocol)? {
            Some(conformance) if requirement_flags & REQUIREMENT_HAS_KEY_ARGUMENT != 0 => {
                found.push(conformance);
            }
            Some(_) => {}
            None => return Ok(None),
        }
    }
    Ok(Some(found))
}

/// The metadata a requirement's subject names: a generic parameter of the
/// conforming type at depth 0 (`x`, `q_`, `q0_`, …), read from its generic
/// arguments.
fn generic_parameter(
    casts: &State,
    host: &dyn SwiftHost,
    name: u64,
    metadata: u64,
) -> Result<u64, String> {
    let mut bytes = Vec::new();
    while bytes.len() < 16 {
        match host.read(name + bytes.len() as u64, 1) {
            Some(byte) if byte[0] != 0 => bytes.push(byte[0]),
            _ => break,
        }
    }
    let index = match bytes.as_slice() {
        b"x" => 0,
        [b'q', b'_'] => 1,
        [b'q', digits @ .., b'_'] if digits.iter().all(u8::is_ascii_digit) => {
            std::str::from_utf8(digits)
                .ok()
                .and_then(|digits| digits.parse::<u64>().ok())
                .map(|index| index + 2)
                .ok_or("Swift generic parameter index overflow.")?
        }
        other => {
            return Err(format!(
                "The conformance of '{}' has a conditional requirement on '{}', which is unsupported.",
                describe(casts, host, metadata),
                other.escape_ascii()
            ));
        }
    };
    if !matches!(kind(host, metadata)?, Kind::Struct | Kind::Enum | Kind::Optional) {
        return Err(format!(
            "Conditional conformances of '{}' are only supported for structs and enums.",
            describe(casts, host, metadata)
        ));
    }
    host.read_u64(metadata + VALUE_GENERIC_ARGUMENTS + 8 * index)
}

/// Stores the witness table of `conformance` at `slot`: its pattern, or for a
/// generic table a `swift_getWitnessTable` call that runs with the cast's steps,
/// after the tables of its conditional requirements.
pub(super) fn store_witness_table(
    casts: &State,
    host: &mut dyn SwiftHost,
    conformance: &Conformance,
    slot: u64,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    let flags = read_u32(host, conformance.descriptor + 12)?;
    if flags & CONFORMANCE_GENERIC_TABLE == 0 {
        let pattern = relative(host, conformance.descriptor + 8)?;
        return host.write_u64(slot, pattern);
    }
    let mut arguments = 0;
    if !conformance.conditions.is_empty() {
        // Instantiated tables are cached, so this array lives as long as they do.
        arguments = host.alloc(8 * conformance.conditions.len())?;
        for (index, condition) in conformance.conditions.iter().enumerate() {
            store_witness_table(casts, host, condition, arguments + 8 * index as u64, steps)?;
        }
    }
    steps.push(Step::Call {
        target: casts.stub(GET_WITNESS_TABLE)?,
        args: vec![conformance.descriptor, conformance.metadata, arguments],
        into: slot,
        store: 1,
    });
    Ok(())
}

/// The protocols of an existential type, after its superclass when it has one.
pub(super) fn existential_protocols(
    host: &dyn SwiftHost,
    target: u64,
    info: &ExistentialInfo,
) -> Result<Vec<u64>, String> {
    let start = target + 16 + 8 * u64::from(info.superclass);
    (0..u64::from(info.protocols))
        .map(|index| host.read_u64(start + 8 * index))
        .collect()
}

/// The conformance of `metadata` to each Swift protocol in `protocols`, in order, or
/// `None` when one is missing. Objective-C protocols (low bit set) are skipped.
pub(super) fn swift_conformances(
    casts: &mut State,
    host: &dyn SwiftHost,
    metadata: u64,
    protocols: &[u64],
) -> Result<Option<Vec<Conformance>>, String> {
    let mut found = Vec::new();
    for &protocol in protocols {
        if protocol & 1 != 0 {
            continue;
        }
        match find_conformance(casts, host, metadata, protocol)? {
            Some(conformance) => found.push(conformance),
            None => return Ok(None),
        }
    }
    Ok(Some(found))
}

/// Initializes the opaque existential at `dest` with the value of type `metadata`
/// at `src`: the type after the buffer, and the value inline or in a new box.
pub(super) fn store_opaque_value(
    casts: &State,
    host: &mut dyn SwiftHost,
    dest: u64,
    src: u64,
    metadata: u64,
    take: bool,
    steps: &mut Vec<Step>,
) -> Result<(), String> {
    host.write_u64(dest + BUFFER_BYTES, metadata)?;
    let witnesses = Witnesses::of(host, metadata)?;
    if witnesses.inline() {
        return transfer(host, dest, src, metadata, take, steps);
    }
    steps.push(Step::Call {
        target: casts.stub(ALLOC_BOX)?,
        args: vec![metadata],
        into: dest,
        store: 1,
    });
    steps.push(Step::IntoBox {
        slot: dest,
        offset: witnesses.box_offset(),
        src,
        metadata,
        take,
    });
    Ok(())
}

/// Value witnesses of an opaque existential with `witness_tables` tables: `Any`'s,
/// sized for the extra words.
pub(super) fn opaque_existential_vwt(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    witness_tables: usize,
) -> Result<u64, String> {
    if let Some(&table) = casts.opaque_existential_vwts.get(&witness_tables) {
        return Ok(table);
    }
    if witness_tables > 16 {
        return Err("Swift existentials with more than 16 witness tables are unsupported.".into());
    }
    let table = host.alloc(VWT_BYTES)?;
    for (index, name) in ANY_WITNESSES.iter().enumerate() {
        host.write_u64(table + 8 * index as u64, casts.stub(name)?)?;
    }
    let size = BUFFER_BYTES + 8 * (1 + witness_tables as u64);
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, size)?;
    host.write(
        table + VWT_FLAGS,
        &(7 | VW_NON_POD | VW_NON_INLINE).to_le_bytes(),
    )?;
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &POINTER_EXTRA_INHABITANTS.to_le_bytes(),
    )?;
    casts.opaque_existential_vwts.insert(witness_tables, table);
    Ok(table)
}

/// `swift_conformsToProtocol(type, protocol)`: the witness table of the type's
/// conformance, or null.
pub(super) fn conforms_to_protocol(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [metadata, protocol] = [call.x[0], call.x[1]];
    let Some(conformance) = find_conformance(casts, &*call.host, metadata, protocol)? else {
        call.x[0] = 0;
        return Ok(Outcome::Return);
    };
    witness_table_of(casts, call, &conformance)
}

/// Returns the witness table of a conformance in x0, instantiating it and the
/// tables of its conditional requirements as needed.
pub(super) fn witness_table_of(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
    conformance: &Conformance,
) -> Result<Outcome, String> {
    let mut steps = Vec::new();
    let slot = call.host.alloc(8)?;
    store_witness_table(casts, call.host, conformance, slot, &mut steps)?;
    run(casts, call, steps, Finish::Load(slot))
}

/// `swift_getExistentialTypeMetadata(classConstraint, superclass, count, protocols)`.
/// A class constraint of 0 is `Class` and 1 is `Any`.
pub(super) fn get_existential_metadata(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let [constraint, superclass, count, list] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    if count > 16 {
        return Err("Swift existentials of more than 16 protocols are unsupported.".into());
    }
    let protocols = (0..count)
        .map(|index| call.host.read_u64(list + 8 * index))
        .collect::<Result<Vec<_>, _>>()?;
    let superclass = (superclass != 0).then_some(superclass);
    call.x[0] = existential_metadata(casts, call.host, &protocols, superclass, constraint == 0)?;
    Ok(Outcome::Return)
}
