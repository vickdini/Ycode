//! String literals, counting, appending, interpolation, and String and Int metadata and conformances.

use super::{Outcome, SwiftCall, SwiftData, SwiftState, abi};

#[derive(Default)]
pub struct State {}

pub fn install(_state: &mut SwiftState, _data: &mut SwiftData) {}

pub fn call(_state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    Some(match call.name {
        // String(_builtinStringLiteral:utf8CodeUnitCount:isASCII:)
        "_$sSS21_builtinStringLiteral17utf8CodeUnitCount7isASCIISSBp_BwBi1_tcfC" => {
            string_literal(call)
        }
        _ => return None,
    })
}

fn string_literal(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [address, count] = [call.x[0], call.x[1]];
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= 1 << 24)
        .ok_or("Swift string literal exceeds the size budget.")?;
    let bytes = call
        .host
        .read(address, count)
        .ok_or_else(|| format!("Swift string literal outside mapped memory at {address:#x}."))?;
    [call.x[0], call.x[1]] = abi::literal_string(&bytes, address);
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    const LITERAL: &str = "_$sSS21_builtinStringLiteral17utf8CodeUnitCount7isASCIISSBp_BwBi1_tcfC";

    #[test]
    fn literals_become_small_or_immortal_strings() {
        for text in [
            &b"dev.flutter"[..],
            b"dev.flutter.pigeon.PathProviderApi.getDirectoryPath",
        ] {
            let (result, x, _, host) =
                run(LITERAL, &[0x9000_0000, text.len() as u64, 1], |_, host| {
                    host.map(0x9000_0000, text);
                });
            assert_eq!(result.unwrap(), 0x1234);
            assert_eq!(abi::read_string(&host, [x[0], x[1]]).unwrap(), text);
            if text.len() > 15 {
                // Long literals keep pointing at the guest's constant bytes.
                assert_eq!(x[1] & ((1 << 60) - 1), 0x9000_0000 - 32);
            }
        }
    }
}
