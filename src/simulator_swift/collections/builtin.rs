//! Builtin integer value witnesses and `UInt32`.
//!
//! Client code builds metadata for imported C structs such as `qos_class_t` with
//! the `Builtin.Int*` value witness tables, and compares their raw values through
//! `UInt32: Equatable`, as `qos_class_self() == QOS_CLASS_UTILITY` does. The tables
//! use the plain-data witnesses of [`super::ranges`].

use super::*;

/// `Builtin.Int8` through `Builtin.Int64` value witness tables and their sizes.
const BUILTIN_TABLES: [(&str, u64); 4] = [
    ("_$sBi8_WV", 1),
    ("_$sBi16_WV", 2),
    ("_$sBi32_WV", 4),
    ("_$sBi64_WV", 8),
];
pub(super) const UINT32_ACCESSOR: &str = "_$ss6UInt32VMa";
const UINT32_METADATA: &str = "_$ss6UInt32VN";
const UINT32_DESCRIPTOR: &str = "_$ss6UInt32VMn";
pub(super) const UINT32_EQUALS: &str = "_$ss6UInt32VSQsSQ2eeoiySbx_xtFZTW";

pub(super) fn install(data: &mut SwiftData, module: u64, equatable: u64) -> u64 {
    let mut uint32_vwt = 0;
    for (symbol, size) in BUILTIN_TABLES {
        let vwt = data.symbol(symbol, VWT_SIZE);
        for (index, name) in ranges::POD_WITNESSES.into_iter().enumerate() {
            let stub = data.stub(name);
            data.set_u64(vwt + 8 * index as u64, stub);
        }
        data.set_u64(vwt + 64, size);
        data.set_u64(vwt + 72, size);
        data.set_u32(vwt + 80, (size - 1) as u32);
        data.set_u32(vwt + 84, 0);
        if size == 4 {
            uint32_vwt = vwt;
        }
    }
    let descriptor = data.symbol(UINT32_DESCRIPTOR, 28);
    data.set_u32(descriptor, 0x51); // struct, unique
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(b"UInt32");
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(UINT32_ACCESSOR);
    data.set_relative(descriptor + 12, accessor);
    data.set_u32(descriptor + 20, 1);
    data.set_u32(descriptor + 24, 2);
    let prefix = data.anonymous(16);
    let metadata = data.symbol(UINT32_METADATA, 24);
    assert_eq!(
        metadata,
        prefix + 16,
        "UInt32 metadata prefix is not adjacent."
    );
    data.set_u64(metadata - 8, uint32_vwt);
    data.set_u64(metadata, STRUCT_METADATA_KIND);
    data.set_u64(metadata + 8, descriptor);
    let table = data.symbol("_$ss6UInt32VSQsWP", 16);
    let equals = data.stub(UINT32_EQUALS);
    data.set_u64(table + 8, equals);
    conformance(data, "_$ss6UInt32VSQsMc", equatable, descriptor, table);
    metadata
}

/// `UInt32 ==`: both operands by address.
pub(super) fn equals(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let read = |address: u64| {
        call.host
            .read(address, 4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
            .ok_or_else(|| format!("Swift UInt32 outside mapped memory at {address:#x}."))
    };
    let equal = read(call.x[0])? == read(call.x[1])?;
    call.x[0] = u64::from(equal);
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::super::test_support::*;
    use super::*;

    #[test]
    fn builtin_tables_copy_their_size_and_uint32_compares() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let vwt = state.data_symbol("_$sBi32_WV").unwrap();
        assert_eq!(host.read_u64(vwt + 64).unwrap(), 4);
        let metadata = state.data_symbol(UINT32_METADATA).unwrap();
        assert_eq!(host.read_u64(metadata - 8).unwrap(), vwt);
        let values = host.alloc(16).unwrap();
        host.write(values, &[0x11, 0, 0, 0, 0x11, 0, 0, 0]).unwrap();
        let mut x = [0; 32];
        [x[0], x[1]] = [values, values + 4];
        run_guest(
            &mut state,
            &mut host,
            UINT32_EQUALS,
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(x[0], 1);
        let copy = host.alloc(16).unwrap();
        let mut x = [0; 32];
        [x[0], x[1], x[2]] = [copy, values, metadata];
        run_guest(
            &mut state,
            &mut host,
            ranges::POD_WITNESSES[2],
            &mut x,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(host.read(copy, 8).unwrap(), [0x11, 0, 0, 0, 0, 0, 0, 0]);
    }
}
