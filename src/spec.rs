//! Reading a contract's spec (its `contractspecv0` custom section) and the
//! event declarations in it.

use std::io::Cursor;

use stellar_xdr::{Limited, ReadXdr, ScSpecEntry, ScSpecEventV0};

pub const SPEC_SECTION: &str = "contractspecv0";

/// Returns the raw bytes of the contract spec section, or `None` when the
/// Wasm has none.
pub fn spec_section(wasm: &[u8]) -> Result<Option<Vec<u8>>, String> {
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|e| format!("invalid wasm: {e}"))?;
        if let wasmparser::Payload::CustomSection(section) = payload
            && section.name() == SPEC_SECTION
        {
            return Ok(Some(section.data().to_vec()));
        }
    }
    Ok(None)
}

/// Decodes the XDR stream of spec entries in a spec section.
pub fn parse_entries(section: &[u8]) -> Result<Vec<ScSpecEntry>, String> {
    let mut reader = Limited::new(Cursor::new(section), crate::scval::limits(section.len()));
    ScSpecEntry::read_xdr_iter(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("invalid contract spec: {e}"))
}

/// The event declarations among `entries`, in declaration order.
pub fn events(entries: &[ScSpecEntry]) -> Vec<ScSpecEventV0> {
    entries
        .iter()
        .filter_map(|e| match e {
            ScSpecEntry::EventV0(ev) => Some(ev.clone()),
            _ => None,
        })
        .collect()
}

/// Every spec entry from a stored spec section; empty when there is none or
/// it cannot be read.
pub fn entries_from_section(section: Option<&[u8]>) -> Vec<ScSpecEntry> {
    section
        .and_then(|s| parse_entries(s).ok())
        .unwrap_or_default()
}

/// Event declarations from a stored spec section; empty when there is none
/// or it cannot be read (events are then kept undecoded, never dropped).
pub fn events_from_section(section: Option<&[u8]>) -> Vec<ScSpecEventV0> {
    events(&entries_from_section(section))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_xdr::{
        Limits, ScSpecEntry, ScSpecTypeDef, ScSpecTypeVec, ScSpecUdtStructFieldV0,
        ScSpecUdtStructV0, WriteXdr,
    };

    fn struct_with_field_of(ty: ScSpecTypeDef) -> ScSpecEntry {
        ScSpecEntry::UdtStructV0(ScSpecUdtStructV0 {
            doc: "".try_into().unwrap(),
            lib: "".try_into().unwrap(),
            name: "Deep".try_into().unwrap(),
            fields: vec![ScSpecUdtStructFieldV0 {
                doc: "".try_into().unwrap(),
                name: "f".try_into().unwrap(),
                type_: ty,
            }]
            .try_into()
            .unwrap(),
        })
    }

    #[test]
    fn a_spec_type_nested_too_deeply_is_an_error_not_a_crash() {
        // Building and encoding the deep type recurses too: use a big stack so
        // that only the reader's limit is under test.
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| {
                let mut ty = ScSpecTypeDef::U32;
                for _ in 0..400 {
                    ty = ScSpecTypeDef::Vec(Box::new(ScSpecTypeVec {
                        element_type: Box::new(ty),
                    }));
                }
                let ok = struct_with_field_of(ScSpecTypeDef::U32)
                    .to_xdr(Limits::none())
                    .unwrap();
                assert_eq!(parse_entries(&ok).unwrap().len(), 1);

                let deep = struct_with_field_of(ty).to_xdr(Limits::none()).unwrap();
                let err = parse_entries(&deep).unwrap_err();
                assert!(err.contains("invalid contract spec"), "{err}");
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
