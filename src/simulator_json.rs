use crate::simulator_darwin::{FoundationState, SyntheticObjectKind};
use serde_json::Value;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 4096;
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

pub fn encode(
    foundation: &FoundationState,
    address: u64,
    options: u64,
    read_string: impl Fn(u64) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let mut budget = (MAX_NODES, MAX_MESSAGE_BYTES);
    let value = guest_value(foundation, address, &read_string, 0, &mut budget)?;
    if options & 4 == 0 && !matches!(value, Value::Array(_) | Value::Object(_)) {
        return Err("JSON fragments require NSJSONWritingFragmentsAllowed.".into());
    }
    let bytes = if options & 1 != 0 {
        serde_json::to_vec_pretty(&value)
    } else {
        serde_json::to_vec(&value)
    }
    .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err("Guest JSON output exceeds the message budget.".into());
    }
    Ok(bytes)
}

fn guest_value(
    foundation: &FoundationState,
    address: u64,
    read_string: &impl Fn(u64) -> Result<Vec<u8>, String>,
    depth: usize,
    budget: &mut (usize, usize),
) -> Result<Value, String> {
    if depth >= MAX_DEPTH || budget.0 == 0 {
        return Err("Guest JSON object graph exceeds the complexity budget.".into());
    }
    budget.0 -= 1;
    let kind = foundation.objects.get(&address).map(|object| &object.kind);
    Ok(match kind {
        Some(SyntheticObjectKind::Null) => Value::Null,
        Some(SyntheticObjectKind::NumberBool(value)) => Value::Bool(*value),
        Some(SyntheticObjectKind::NumberInt(value)) => Value::Number((*value).into()),
        Some(SyntheticObjectKind::NumberFloat(value)) => Value::Number(
            serde_json::Number::from_f64(*value).ok_or("Guest JSON number is not finite.")?,
        ),
        Some(SyntheticObjectKind::Array { items }) => Value::Array(
            items
                .iter()
                .map(|&item| guest_value(foundation, item, read_string, depth + 1, budget))
                .collect::<Result<_, _>>()?,
        ),
        Some(SyntheticObjectKind::MutableDictionary { entries }) => Value::Object(
            entries
                .iter()
                .map(|(key, &value)| {
                    let key = budget_string(key, &mut budget.1)?;
                    let value = guest_value(foundation, value, read_string, depth + 1, budget)?;
                    Ok((key, value))
                })
                .collect::<Result<_, String>>()?,
        ),
        None => Value::String(budget_string(&read_string(address)?, &mut budget.1)?),
        _ => return Err(format!("Unsupported guest JSON object at {address:#x}.")),
    })
}

fn budget_string(bytes: &[u8], remaining: &mut usize) -> Result<String, String> {
    *remaining = remaining
        .checked_sub(bytes.len())
        .ok_or("Guest JSON strings exceed the message budget.")?;
    String::from_utf8(bytes.to_vec()).map_err(|_| "Guest JSON string is not valid UTF-8.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_nested_guest_channel_message_and_escapes_text() {
        let mut foundation = FoundationState::new(0x1000);
        let boolean = foundation
            .alloc(SyntheticObjectKind::NumberBool(true), false)
            .unwrap();
        let arguments = foundation
            .alloc(
                SyntheticObjectKind::Array {
                    items: vec![0x2000, boolean],
                },
                false,
            )
            .unwrap();
        let object = foundation
            .alloc(
                SyntheticObjectKind::MutableDictionary {
                    entries: [(b"args".to_vec(), arguments)].into(),
                },
                false,
            )
            .unwrap();
        let read_string = |address| {
            assert_eq!(address, 0x2000);
            Ok(b"en\n\"US\"".to_vec())
        };
        let bytes = encode(&foundation, object, 0, read_string).unwrap();
        assert_eq!(bytes, br#"{"args":["en\n\"US\"",true]}"#);
        assert!(encode(&foundation, boolean, 0, read_string).is_err());
        assert_eq!(
            encode(&foundation, boolean, 4, read_string).unwrap(),
            b"true"
        );
    }
}
