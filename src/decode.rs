//! Matching a raw contract event to an event declaration in the contract's
//! spec, and decoding its params by name.
//!
//! The matching rules follow `parseEvent` in js-stellar-sdk
//! (`src/contract/event_spec.ts`), so an event decodes here the way it decodes
//! in the official JavaScript SDK:
//!
//! - the declaration's prefix topics must equal the event's first topics
//!   (as symbols), and the event must have at least as many further topics as
//!   the declaration has topic params;
//! - the data must have the declared format: one value, a vec with at least
//!   the declared number of values, or a map holding every required param
//!   (a param of type `Option`, `()` or `Val` may be left out);
//! - an exact fit (no extra topics, vec items or map keys) wins over a loose
//!   one; among loose fits, declaration order decides;
//! - a declaration whose values do not decode to the declared types is not a
//!   match, and the next one is tried.

use serde_json::{Map, Value};
use stellar_xdr::{
    ScSpecEntry, ScSpecEventDataFormat, ScSpecEventParamLocationV0, ScSpecEventParamV0,
    ScSpecEventV0, ScSpecTypeDef, ScSpecUdtUnionCaseV0, ScVal,
};

use crate::scval::typed_json;
use crate::tsgen::udt_name;

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// The declaration's name, e.g. `Transfer`.
    pub name: String,
    /// Topic and data params, keyed by param name.
    pub fields: Map<String, Value>,
}

/// A declaration whose topics matched, with its topic params and its data
/// params (each paired with the value found for it, if any).
type Candidate<'a> = (
    &'a ScSpecEventV0,
    Vec<&'a ScSpecEventParamV0>,
    Vec<(&'a ScSpecEventParamV0, Option<&'a ScVal>)>,
);

pub fn decode(decls: &[ScSpecEventV0], topics: &[ScVal], data: &ScVal) -> Option<Decoded> {
    let mut loose: Vec<Candidate> = Vec::new();

    for decl in decls {
        let Some(topic_params) = matches_topics(decl, topics) else {
            continue;
        };
        let data_params: Vec<&ScSpecEventParamV0> = decl
            .params
            .iter()
            .filter(|p| p.location == ScSpecEventParamLocationV0::Data)
            .collect();
        let mut pairs: Vec<(&ScSpecEventParamV0, Option<&ScVal>)> = Vec::new();
        let mut exact = true;
        match decl.data_format {
            ScSpecEventDataFormat::SingleValue => {
                if let Some(p) = data_params.first() {
                    pairs.push((p, Some(data)));
                } else if !matches!(data, ScVal::Void) {
                    exact = false;
                }
            }
            ScSpecEventDataFormat::Vec => {
                let ScVal::Vec(items) = data else { continue };
                let items = items.as_ref().map(|v| v.0.as_slice()).unwrap_or_default();
                if items.len() < data_params.len() {
                    continue;
                }
                exact = items.len() == data_params.len();
                for (p, v) in data_params.iter().zip(items) {
                    pairs.push((p, Some(v)));
                }
            }
            ScSpecEventDataFormat::Map => {
                let ScVal::Map(map) = data else { continue };
                let entries = map.as_ref().map(|m| m.0.as_slice()).unwrap_or_default();
                let mut missing_required = false;
                let mut found = 0usize;
                for p in &data_params {
                    let name = p.name.to_utf8_string_lossy();
                    let entry = entries.iter().find(|e| match &e.key {
                        ScVal::Symbol(s) => s.0.to_utf8_string_lossy() == name,
                        _ => false,
                    });
                    match entry {
                        Some(e) => {
                            found += 1;
                            pairs.push((p, Some(&e.val)));
                        }
                        None if may_be_absent(&p.type_) => pairs.push((p, None)),
                        None => {
                            missing_required = true;
                            break;
                        }
                    }
                }
                if missing_required {
                    continue;
                }
                exact = found == entries.len();
            }
        }
        if topics.len() != decl.prefix_topics.len() + topic_params.len() {
            exact = false;
        }
        if exact {
            if let Some(d) = build(decl, &topic_params, topics, &pairs) {
                return Some(d);
            }
        } else {
            loose.push((decl, topic_params, pairs));
        }
    }

    loose
        .into_iter()
        .find_map(|(decl, tp, pairs)| build(decl, &tp, topics, &pairs))
}

/// Stores every map keyed by something other than a symbol or string as a
/// list of `[key, value]` pairs, which is what the generated types say it is.
/// The value alone cannot tell: an empty map has no keys to look at, so the
/// declared types are followed, into the contract's own types too.
pub fn fit_maps(mut d: Decoded, decls: &[ScSpecEventV0], spec: &[ScSpecEntry]) -> Decoded {
    if let Some(decl) = decls
        .iter()
        .find(|e| e.name.to_utf8_string_lossy() == d.name)
    {
        for p in decl.params.iter() {
            if let Some(v) = d.fields.get_mut(&p.name.to_utf8_string_lossy()) {
                fit(v, &p.type_, spec);
            }
        }
    }
    d
}

fn fit(v: &mut Value, ty: &ScSpecTypeDef, spec: &[ScSpecEntry]) {
    use ScSpecTypeDef as T;
    match ty {
        T::Option(o) => fit(v, &o.value_type, spec),
        T::Vec(t) => {
            if let Value::Array(items) = v {
                items.iter_mut().for_each(|i| fit(i, &t.element_type, spec));
            }
        }
        T::Tuple(t) => {
            if let Value::Array(items) = v {
                for (i, ty) in items.iter_mut().zip(t.value_types.iter()) {
                    fit(i, ty, spec);
                }
            }
        }
        T::Map(t) if matches!(*t.key_type, T::Symbol | T::String) => {
            if let Value::Object(entries) = v {
                for value in entries.values_mut() {
                    fit(value, &t.value_type, spec);
                }
            }
        }
        T::Map(t) => {
            if let Value::Object(entries) = v {
                *v = entries
                    .iter()
                    .map(|(k, value)| Value::Array(vec![k.clone().into(), value.clone()]))
                    .collect();
            }
            if let Value::Array(pairs) = v {
                for pair in pairs {
                    if let Value::Array(kv) = pair
                        && let [key, value] = kv.as_mut_slice()
                    {
                        fit(key, &t.key_type, spec);
                        fit(value, &t.value_type, spec);
                    }
                }
            }
        }
        T::Udt(u) => fit_udt(v, &u.name.to_utf8_string_lossy(), spec),
        _ => {}
    }
}

/// A struct is an object (an array for a tuple struct) and a union is
/// `[caseName, ...values]`.
fn fit_udt(v: &mut Value, name: &str, spec: &[ScSpecEntry]) {
    match spec.iter().find(|e| udt_name(e).as_deref() == Some(name)) {
        Some(ScSpecEntry::UdtStructV0(s)) => match v {
            Value::Object(values) => {
                for f in s.fields.iter() {
                    if let Some(v) = values.get_mut(&f.name.to_utf8_string_lossy()) {
                        fit(v, &f.type_, spec);
                    }
                }
            }
            Value::Array(values) => {
                for (v, f) in values.iter_mut().zip(s.fields.iter()) {
                    fit(v, &f.type_, spec);
                }
            }
            _ => {}
        },
        Some(ScSpecEntry::UdtUnionV0(u)) => {
            let Value::Array(values) = v else { return };
            let Some((case, rest)) = values.split_first_mut() else {
                return;
            };
            let types = u.cases.iter().find_map(|c| match c {
                ScSpecUdtUnionCaseV0::TupleV0(t)
                    if case.as_str() == Some(t.name.to_utf8_string_lossy().as_str()) =>
                {
                    Some(&t.type_)
                }
                _ => None,
            });
            for (v, ty) in rest.iter_mut().zip(types.iter().flat_map(|t| t.iter())) {
                fit(v, ty, spec);
            }
        }
        _ => {}
    }
}

fn may_be_absent(t: &ScSpecTypeDef) -> bool {
    matches!(
        t,
        ScSpecTypeDef::Option(_) | ScSpecTypeDef::Void | ScSpecTypeDef::Val
    )
}

/// Returns the declaration's topic params when the event's topics fit it.
fn matches_topics<'a>(
    decl: &'a ScSpecEventV0,
    topics: &[ScVal],
) -> Option<Vec<&'a ScSpecEventParamV0>> {
    let topic_params: Vec<&ScSpecEventParamV0> = decl
        .params
        .iter()
        .filter(|p| p.location == ScSpecEventParamLocationV0::TopicList)
        .collect();
    let prefix = decl.prefix_topics.len();
    if topics.len() < prefix + topic_params.len() {
        return None;
    }
    for (want, got) in decl.prefix_topics.iter().zip(topics) {
        match got {
            ScVal::Symbol(s) if s.0.as_slice() == want.0.as_slice() => {}
            _ => return None,
        }
    }
    Some(topic_params)
}

fn build(
    decl: &ScSpecEventV0,
    topic_params: &[&ScSpecEventParamV0],
    topics: &[ScVal],
    data_pairs: &[(&ScSpecEventParamV0, Option<&ScVal>)],
) -> Option<Decoded> {
    let mut fields = Map::new();
    let prefix = decl.prefix_topics.len();
    for (i, p) in topic_params.iter().enumerate() {
        let v = typed_json(&topics[prefix + i], &p.type_).ok()?;
        fields.insert(p.name.to_utf8_string_lossy(), v);
    }
    for (p, v) in data_pairs {
        let v = match v {
            Some(v) => typed_json(v, &p.type_).ok()?,
            None => Value::Null,
        };
        fields.insert(p.name.to_utf8_string_lossy(), v);
    }
    Some(Decoded {
        name: decl.name.to_utf8_string_lossy(),
        fields,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use stellar_xdr::{
        AccountId, Int128Parts, PublicKey, ScAddress, ScMap, ScMapEntry, ScSpecTypeOption,
        ScSymbol, ScVec, Uint256,
    };

    pub fn sym(s: &str) -> ScVal {
        ScVal::Symbol(ScSymbol(s.try_into().unwrap()))
    }

    pub fn addr(byte: u8) -> ScVal {
        ScVal::Address(ScAddress::Account(AccountId(
            PublicKey::PublicKeyTypeEd25519(Uint256([byte; 32])),
        )))
    }

    pub fn i128v(n: i64) -> ScVal {
        ScVal::I128(Int128Parts {
            hi: if n < 0 { -1 } else { 0 },
            lo: n as u64,
        })
    }

    pub fn param(name: &str, ty: ScSpecTypeDef, topic: bool) -> ScSpecEventParamV0 {
        ScSpecEventParamV0 {
            doc: "".try_into().unwrap(),
            name: name.try_into().unwrap(),
            type_: ty,
            location: if topic {
                ScSpecEventParamLocationV0::TopicList
            } else {
                ScSpecEventParamLocationV0::Data
            },
        }
    }

    pub fn decl(
        name: &str,
        prefix: &[&str],
        params: Vec<ScSpecEventParamV0>,
        format: ScSpecEventDataFormat,
    ) -> ScSpecEventV0 {
        ScSpecEventV0 {
            doc: "".try_into().unwrap(),
            lib: "".try_into().unwrap(),
            name: name.try_into().unwrap(),
            prefix_topics: prefix
                .iter()
                .map(|p| ScSymbol((*p).try_into().unwrap()))
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
            params: params.try_into().unwrap(),
            data_format: format,
        }
    }

    /// SEP-41 style transfer: topics [transfer, from, to], data = amount.
    pub fn transfer_decl() -> ScSpecEventV0 {
        decl(
            "Transfer",
            &["transfer"],
            vec![
                param("from", ScSpecTypeDef::Address, true),
                param("to", ScSpecTypeDef::Address, true),
                param("amount", ScSpecTypeDef::I128, false),
            ],
            ScSpecEventDataFormat::SingleValue,
        )
    }

    fn map(entries: Vec<(&str, ScVal)>) -> ScVal {
        ScVal::Map(Some(ScMap(
            entries
                .into_iter()
                .map(|(k, v)| ScMapEntry {
                    key: sym(k),
                    val: v,
                })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
        )))
    }

    #[test]
    fn decodes_single_value_event() {
        let d = decode(
            &[transfer_decl()],
            &[sym("transfer"), addr(1), addr(2)],
            &i128v(250),
        )
        .unwrap();
        assert_eq!(d.name, "Transfer");
        assert_eq!(d.fields["amount"], json!("250"));
        assert!(d.fields["from"].as_str().unwrap().starts_with('G'));
    }

    #[test]
    fn wrong_prefix_or_type_does_not_match() {
        assert!(
            decode(
                &[transfer_decl()],
                &[sym("mint"), addr(1), addr(2)],
                &i128v(1)
            )
            .is_none()
        );
        assert!(
            decode(
                &[transfer_decl()],
                &[sym("transfer"), addr(1), addr(2)],
                &ScVal::U32(1)
            )
            .is_none()
        );
        assert!(decode(&[transfer_decl()], &[sym("transfer"), addr(1)], &i128v(1)).is_none());
    }

    #[test]
    fn map_format_allows_absent_optional_params() {
        let d = decl(
            "Deposit",
            &["deposit"],
            vec![
                param("user", ScSpecTypeDef::Address, true),
                param("amount", ScSpecTypeDef::I128, false),
                param(
                    "memo",
                    ScSpecTypeDef::Option(Box::new(ScSpecTypeOption {
                        value_type: Box::new(ScSpecTypeDef::U64),
                    })),
                    false,
                ),
            ],
            ScSpecEventDataFormat::Map,
        );
        let got = decode(
            std::slice::from_ref(&d),
            &[sym("deposit"), addr(3)],
            &map(vec![("amount", i128v(9))]),
        )
        .unwrap();
        assert_eq!(got.fields["amount"], json!("9"));
        assert_eq!(got.fields["memo"], Value::Null);
        // A required param missing is not a match.
        assert!(
            decode(
                &[d],
                &[sym("deposit"), addr(3)],
                &map(vec![("memo", ScVal::U64(1))])
            )
            .is_none()
        );
    }

    #[test]
    fn exact_fit_wins_over_earlier_loose_fit() {
        // Declared first, but fits only loosely: the event has an extra topic.
        let short = decl(
            "Short",
            &["ping"],
            vec![param("n", ScSpecTypeDef::U32, false)],
            ScSpecEventDataFormat::SingleValue,
        );
        let long = decl(
            "Long",
            &["ping"],
            vec![
                param("who", ScSpecTypeDef::Address, true),
                param("n", ScSpecTypeDef::U32, false),
            ],
            ScSpecEventDataFormat::SingleValue,
        );
        let got = decode(
            &[short.clone(), long],
            &[sym("ping"), addr(1)],
            &ScVal::U32(4),
        )
        .unwrap();
        assert_eq!(got.name, "Long");
        // With only the loose one declared, it is still used.
        let got = decode(&[short], &[sym("ping"), addr(1)], &ScVal::U32(4)).unwrap();
        assert_eq!(got.name, "Short");
    }

    #[test]
    fn vec_format_reads_values_in_order() {
        let d = decl(
            "Pair",
            &["pair"],
            vec![
                param("a", ScSpecTypeDef::U32, false),
                param("b", ScSpecTypeDef::Symbol, false),
            ],
            ScSpecEventDataFormat::Vec,
        );
        let data = ScVal::Vec(Some(ScVec(
            vec![ScVal::U32(1), sym("x")].try_into().unwrap(),
        )));
        let got = decode(&[d], &[sym("pair")], &data).unwrap();
        assert_eq!(Value::Object(got.fields), json!({ "a": 1, "b": "x" }));
    }
}
