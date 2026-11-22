//! Lookup in the Mach-O export trie without loading any host libraries.

pub fn lookup(trie: &[u8], mut name: &[u8]) -> Result<Option<u64>, String> {
    if trie.is_empty() {
        return Ok(None);
    }
    let mut offset = 0;
    loop {
        let mut node = trie
            .get(offset..)
            .ok_or("Invalid Mach-O export node offset.")?;
        let terminal_size = usize::try_from(uleb(&mut node)?)
            .map_err(|_| "Mach-O export terminal is too large.")?;
        let (mut terminal, mut children) = node
            .split_at_checked(terminal_size)
            .ok_or("Truncated Mach-O export terminal.")?;
        if name.is_empty() && !terminal.is_empty() {
            let flags = uleb(&mut terminal)?;
            // Regular symbol, optionally a weak definition. Reexports, TLV,
            // absolute exports, and resolver stubs need additional loader support.
            if flags & !4 != 0 {
                return Err(format!("Unsupported Mach-O export flags {flags:#x}."));
            }
            return Ok(Some(uleb(&mut terminal)?));
        }
        let (count, next) = children
            .split_first()
            .ok_or("Missing Mach-O export child count.")?;
        children = next;
        let mut matched = None;
        for _ in 0..*count {
            let end = children
                .iter()
                .position(|byte| *byte == 0)
                .ok_or("Unterminated Mach-O export edge.")?;
            let edge = &children[..end];
            children = &children[end + 1..];
            let child_offset = uleb(&mut children)?;
            if edge.is_empty() {
                return Err("Empty Mach-O export edge.".into());
            }
            if let Some(rest) = name.strip_prefix(edge) {
                if matched.is_some() {
                    return Err("Ambiguous Mach-O export edge.".into());
                }
                matched = Some((rest, child_offset));
            }
        }
        let Some((rest, child_offset)) = matched else {
            return Ok(None);
        };
        name = rest;
        // Every edge consumes name bytes, even if an offset points to an earlier node.
        offset = usize::try_from(child_offset).map_err(|_| "Mach-O export offset is too large.")?;
    }
}

pub(crate) fn uleb(input: &mut &[u8]) -> Result<u64, String> {
    let mut result = 0_u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input
            .split_first()
            .ok_or("Truncated Mach-O export integer.")?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return Err("Mach-O export integer overflow.".into());
        }
        result |= u64::from(byte & 127) << shift;
        if byte & 128 == 0 {
            return Ok(result);
        }
    }
    Err("Mach-O export integer overflow.".into())
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn resolves_prefixed_exports_and_reports_missing_symbols() {
        let trie = [0, 1, b'_', 0, 5, 0, 1, b'f', 0, 10, 3, 0, 0x80, 1, 0];
        assert_eq!(lookup(&trie, b"_f").unwrap(), Some(128));
        assert_eq!(lookup(&trie, b"_g").unwrap(), None);
        assert_eq!(lookup(&trie, b"_").unwrap(), None);
    }

    #[test]
    fn rejects_truncation_and_reexports() {
        let mut trie = [0, 1, b'f', 0, 5, 2, 0, 42, 0];
        assert!(lookup(&trie[..7], b"f").is_err());
        trie[6] = 8;
        assert!(lookup(&trie, b"f").unwrap_err().contains("export flags"));
    }
}
