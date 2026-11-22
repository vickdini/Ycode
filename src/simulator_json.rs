use crate::simulator_darwin::{FoundationState, SyntheticObjectKind};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 4096;
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

pub fn decode(
    foundation: &mut FoundationState,
    bytes: &[u8],
    options: u64,
    mut intern_string: impl FnMut(&[u8]) -> Result<u64, String>,
) -> Result<u64, String> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err("Guest JSON input exceeds the message budget.".into());
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if options & 4 == 0 && !matches!(value, Value::Array(_) | Value::Object(_)) {
        return Err("JSON fragments require NSJSONReadingFragmentsAllowed.".into());
    }
    let mut remaining_nodes = MAX_NODES;
    materialize_value(foundation, &value, &mut intern_string, 0, &mut remaining_nodes)
}

fn materialize_value(
    foundation: &mut FoundationState,
    value: &Value,
    intern_string: &mut impl FnMut(&[u8]) -> Result<u64, String>,
    depth: usize,
    remaining_nodes: &mut usize,
) -> Result<u64, String> {
    if depth >= MAX_DEPTH || *remaining_nodes == 0 {
        return Err("Guest JSON input exceeds the complexity budget.".into());
    }
    *remaining_nodes -= 1;
    match value {
        Value::Null => foundation.singleton(|s| &mut s.null, SyntheticObjectKind::Null),
        Value::Bool(flag) => foundation.alloc(SyntheticObjectKind::NumberBool(*flag), false),
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                foundation.alloc(SyntheticObjectKind::NumberInt(i), false)
            } else if let Some(u) = num.as_u64() {
                foundation.alloc(SyntheticObjectKind::NumberInt(u as i64), false)
            } else if let Some(f) = num.as_f64() {
                foundation.alloc(SyntheticObjectKind::NumberFloat(f), false)
            } else {
                Err("Unsupported JSON number.".into())
            }
        }
        Value::String(text) => intern_string(text.as_bytes()),
        Value::Array(items) => {
            let mut addresses = Vec::with_capacity(items.len());
            for item in items {
                addresses.push(materialize_value(
                    foundation,
                    item,
                    intern_string,
                    depth + 1,
                    remaining_nodes,
                )?);
            }
            foundation.alloc(SyntheticObjectKind::Array { items: addresses }, false)
        }
        Value::Object(map) => {
            let mut entries = BTreeMap::new();
            for (k, v) in map {
                let addr = materialize_value(
                    foundation,
                    v,
                    intern_string,
                    depth + 1,
                    remaining_nodes,
                )?;
                entries.insert(k.as_bytes().to_vec(), addr);
            }
            foundation.alloc(SyntheticObjectKind::MutableDictionary { entries }, false)
        }
    }
}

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

    #[test]
    fn decodes_nested_json_channel_messages_into_foundation_objects() {
        let mut foundation = FoundationState::new(0x1000);
        let mut strings: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut next_str = 0x5000_u64;
        let payload = br#"{"method":"SystemChrome.setSystemUIOverlayStyle","args":[1,true,null,2.5]}"#;
        let root = decode(&mut foundation, payload, 0, |bytes| {
            let addr = next_str;
            next_str += 0x100;
            strings.insert(addr, bytes.to_vec());
            Ok(addr)
        })
        .unwrap();
        let reencoded = encode(&foundation, root, 0, |addr| {
            strings
                .get(&addr)
                .cloned()
                .ok_or_else(|| format!("missing string {addr:#x}"))
        })
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&reencoded).unwrap(),
            serde_json::from_slice::<Value>(payload).unwrap()
        );
        assert!(decode(&mut foundation, b"true", 0, |_| Ok(0)).is_err());
        let frag = decode(&mut foundation, b"true", 4, |_| Ok(0)).unwrap();
        assert!(matches!(
            foundation.objects.get(&frag).map(|o| &o.kind),
            Some(SyntheticObjectKind::NumberBool(true))
        ));
    }
}
