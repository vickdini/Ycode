//! CryptoKit type metadata, without the cryptography.
//!
//! Plugins such as `flutter_secure_storage_darwin` keep `SymmetricKey`,
//! `SymmetricKeySize`, `AES.GCM.Nonce`, and `AES.GCM.SealedBox` values in their
//! encryption paths. Unoptimized code asks for the metadata of every local of a
//! resilient type when a function starts, to size its stack slots, even when the
//! path that uses them never runs. The host supplies that metadata with the real
//! sizes (a key reference, a bit count, a `Data`, and a `Data` with a nonce
//! length) and plain-data value witnesses. Creating keys, sealing, and opening
//! report that AES-GCM is not emulated.

use super::{Outcome, SwiftCall, SwiftData, SwiftState};

const KIND_STRUCT: u64 = 0x200;
const CONTEXT_MODULE: u32 = 0;
const CONTEXT_ENUM: u32 = 0x52;
const CONTEXT_STRUCT: u32 = 0x51;

/// (accessor, descriptor symbol, parent index, name, size): parents index into
/// this list's enum contexts, or `usize::MAX` for the module.
const TYPES: [(&str, &str, &[u8], u64); 4] = [
    (
        "_$s9CryptoKit12SymmetricKeyVMa",
        "_$s9CryptoKit12SymmetricKeyVMn",
        b"SymmetricKey",
        8,
    ),
    (
        "_$s9CryptoKit16SymmetricKeySizeVMa",
        "_$s9CryptoKit16SymmetricKeySizeVMn",
        b"SymmetricKeySize",
        8,
    ),
    (
        "_$s9CryptoKit3AESO3GCMO5NonceVMa",
        "_$s9CryptoKit3AESO3GCMO5NonceVMn",
        b"Nonce",
        16,
    ),
    (
        "_$s9CryptoKit3AESO3GCMO9SealedBoxVMa",
        "_$s9CryptoKit3AESO3GCMO9SealedBoxVMn",
        b"SealedBox",
        24,
    ),
];
const BITS_256: &str = "_$s9CryptoKit16SymmetricKeySizeV7bits256ACvgZ";
/// Conformances the plugin names, with tables of unsupported witnesses.
const CONFORMANCES: [&str; 2] = [
    "_$s9CryptoKit3AESO3GCMO5NonceV10Foundation15ContiguousBytesAAMc",
    "_$s9CryptoKit3AESO3GCMO5NonceVSTAAMc",
];
const UNSUPPORTED_WITNESS: &str = "$ycode_cryptokit_unsupported_witness";
/// Operations that would need AES-GCM.
const OPERATIONS: [&str; 9] = [
    "_$s9CryptoKit12SymmetricKeyV15withUnsafeBytesyxxSWKXEKlF",
    "_$s9CryptoKit12SymmetricKeyV4dataACx_tc10Foundation15ContiguousBytesRzlufC",
    "_$s9CryptoKit12SymmetricKeyV4sizeAcA0cD4SizeV_tcfC",
    "_$s9CryptoKit3AESO3GCMO4open_5using10Foundation4DataVAE9SealedBoxV_AA12SymmetricKeyVtKFZ",
    "_$s9CryptoKit3AESO3GCMO4seal_5using5nonceAE9SealedBoxVx_AA12SymmetricKeyVAE5NonceVSgtK10Foundation12DataProtocolRzlFZ",
    "_$s9CryptoKit3AESO3GCMO5NonceV4dataAGx_tKc10Foundation12DataProtocolRzlufC",
    "_$s9CryptoKit3AESO3GCMO5NonceVAGycfC",
    "_$s9CryptoKit3AESO3GCMO9SealedBoxV10ciphertext10Foundation4DataVvg",
    "_$s9CryptoKit3AESO3GCMO9SealedBoxV3tag10Foundation4DataVvg",
];

#[derive(Default)]
pub struct State {
    /// Accessor name → metadata.
    metadata: Vec<(&'static str, u64)>,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let module = data.anonymous(12);
    data.set_u32(module, CONTEXT_MODULE);
    let name = data.c_string(b"CryptoKit");
    data.set_relative(module + 8, name);
    let aes = context(data, None, CONTEXT_ENUM, module, b"AES", None);
    let gcm = context(data, None, CONTEXT_ENUM, aes, b"GCM", None);
    for (index, (accessor, descriptor, name, size)) in TYPES.into_iter().enumerate() {
        let parent = if index >= 2 { gcm } else { module };
        let descriptor = context(
            data,
            Some(descriptor),
            CONTEXT_STRUCT,
            parent,
            name,
            Some(accessor),
        );
        let vwt = data.anonymous(88);
        for (slot, witness) in super::collections::POD_WITNESSES.into_iter().enumerate() {
            let stub = data.stub(witness);
            data.set_u64(vwt + 8 * slot as u64, stub);
        }
        data.set_u64(vwt + 64, size);
        data.set_u64(vwt + 72, size);
        data.set_u32(vwt + 80, 7);
        let full = data.anonymous(24);
        data.set_u64(full, vwt);
        data.set_u64(full + 8, KIND_STRUCT);
        data.set_u64(full + 16, descriptor);
        state.cryptokit.metadata.push((accessor, full + 8));
    }
    let nonce = data.existing(TYPES[2].1).unwrap_or(0);
    let unsupported = data.stub(UNSUPPORTED_WITNESS);
    for symbol in CONFORMANCES {
        let table = data.anonymous(8 * 16);
        for slot in 1..16 {
            data.set_u64(table + 8 * slot, unsupported);
        }
        let conformance = data.symbol(symbol, 16);
        data.set_relative(conformance + 4, nonce);
        data.set_relative(conformance + 8, table);
        data.set_u64(table, conformance);
    }
    data.stub(BITS_256);
    for name in OPERATIONS {
        data.stub(name);
    }
}

/// A context descriptor: flags, parent, name, and for types the accessor.
fn context(
    data: &mut SwiftData,
    symbol: Option<&'static str>,
    flags: u32,
    parent: u64,
    name: &[u8],
    accessor: Option<&'static str>,
) -> u64 {
    let descriptor = match symbol {
        Some(symbol) => data.symbol(symbol, 28),
        None => data.anonymous(28),
    };
    data.set_u32(descriptor, flags);
    data.set_relative(descriptor + 4, parent);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    if let Some(accessor) = accessor {
        let stub = data.stub(accessor);
        data.set_relative(descriptor + 12, stub);
    }
    descriptor
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(&(_, metadata)) = state
        .cryptokit
        .metadata
        .iter()
        .find(|(accessor, _)| *accessor == call.name)
    {
        [call.x[0], call.x[1]] = [metadata, 0];
        return Some(Ok(Outcome::Return));
    }
    Some(match call.name {
        // A SymmetricKeySize is its bit count, returned through x8.
        BITS_256 => call
            .host
            .write_u64(call.x[8], 256)
            .map(|()| Outcome::Return),
        UNSUPPORTED_WITNESS => Err("CryptoKit protocol witnesses are not emulated.".into()),
        name if OPERATIONS.contains(&name) => Err(format!(
            "CryptoKit keys and AES-GCM are not emulated ({name})."
        )),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::SwiftHost;
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn cryptokit_types_have_metadata_and_operations_report_the_gap() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let mut x = [0; 32];
        run_guest(&mut state, &mut host, TYPES[2].0, &mut x, &mut |_, _, _| {}).unwrap();
        let vwt = host.read_u64(x[0] - 8).unwrap();
        assert_eq!(host.read_u64(vwt + 64).unwrap(), 16);
        let result = run_guest(
            &mut state,
            &mut host,
            OPERATIONS[4],
            &mut [0; 32],
            &mut |_, _, _| {},
        );
        assert!(result.unwrap_err().contains("AES-GCM"));
    }
}
