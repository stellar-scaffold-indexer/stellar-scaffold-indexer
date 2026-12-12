//! Conversion of Soroban `ScVal`s to plain JSON.
//!
//! The JSON shape is meant for application code, not for round-tripping:
//! numbers wider than 32 bits become decimal strings (JavaScript numbers
//! cannot hold them), bytes become hex, addresses become strkeys, and maps
//! whose keys are all symbols or strings become objects.

use num_bigint::{BigInt, BigUint};
use serde_json::{Map, Value, json};
use stellar_xdr::{
    Int128Parts, Int256Parts, Limits, ScError, ScMap, ScSpecTypeDef, ScVal, UInt128Parts,
    UInt256Parts,
};

/// How deeply nested XDR from the network or from a contract may be. The
/// values and spec types are decoded and printed recursively, so unbounded
/// nesting from a hostile node or contract would overflow the stack and kill
/// the process. Soroban itself uses this depth.
const MAX_XDR_DEPTH: u32 = 500;

/// Limits for decoding `len` bytes of untrusted XDR: bounded depth, and a
/// length limit equal to the input's own size.
pub fn limits(len: usize) -> Limits {
    Limits {
        depth: MAX_XDR_DEPTH,
        len,
    }
}

pub fn to_json(v: &ScVal) -> Value {
    match v {
        ScVal::Bool(b) => Value::Bool(*b),
        ScVal::Void => Value::Null,
        ScVal::Error(e) => error_json(e),
        ScVal::U32(n) => json!(n),
        ScVal::I32(n) => json!(n),
        ScVal::U64(n) => Value::String(n.to_string()),
        ScVal::I64(n) => Value::String(n.to_string()),
        ScVal::Timepoint(t) => Value::String(t.0.to_string()),
        ScVal::Duration(d) => Value::String(d.0.to_string()),
        ScVal::U128(p) => Value::String(u128_of(p).to_string()),
        ScVal::I128(p) => Value::String(i128_of(p).to_string()),
        ScVal::U256(p) => Value::String(u256_string(p)),
        ScVal::I256(p) => Value::String(i256_string(p)),
        ScVal::Bytes(b) => Value::String(hex::encode(b.as_slice())),
        ScVal::String(s) => Value::String(s.0.to_utf8_string_lossy()),
        ScVal::Symbol(s) => Value::String(s.0.to_utf8_string_lossy()),
        ScVal::Vec(v) => Value::Array(
            v.as_ref()
                .map(|v| v.0.iter().map(to_json).collect())
                .unwrap_or_default(),
        ),
        ScVal::Map(m) => map_to_json(m.as_ref()),
        ScVal::Address(a) => Value::String(a.to_string()),
        ScVal::ContractInstance(_) => json!({ "unsupported": "contract_instance" }),
        ScVal::LedgerKeyContractInstance => {
            json!({ "unsupported": "ledger_key_contract_instance" })
        }
        ScVal::LedgerKeyNonce(_) => json!({ "unsupported": "ledger_key_nonce" }),
        ScVal::ExecutableTag(s) => json!({ "executable_tag": s.0.to_utf8_string_lossy() }),
    }
}

/// An error value. A contract's own error (`#[contracterror]`) also gets its
/// numeric `code`, which is what the contract's error enum is keyed by.
fn error_json(e: &ScError) -> Value {
    match e {
        ScError::Contract(code) => json!({ "error": format!("{e:?}"), "code": code }),
        _ => json!({ "error": format!("{e:?}") }),
    }
}

/// The text of a symbol or string value, if it is one.
pub fn text_of(v: &ScVal) -> Option<String> {
    match v {
        ScVal::Symbol(s) => Some(s.0.to_utf8_string_lossy()),
        ScVal::String(s) => Some(s.0.to_utf8_string_lossy()),
        _ => None,
    }
}

fn map_to_json(m: Option<&ScMap>) -> Value {
    let Some(m) = m else {
        return Value::Object(Map::new());
    };
    if m.0.iter().all(|e| text_of(&e.key).is_some()) {
        let mut out = Map::new();
        for e in m.0.iter() {
            out.insert(text_of(&e.key).unwrap_or_default(), to_json(&e.val));
        }
        Value::Object(out)
    } else {
        Value::Array(
            m.0.iter()
                .map(|e| Value::Array(vec![to_json(&e.key), to_json(&e.val)]))
                .collect(),
        )
    }
}

/// Converts `v` to JSON, checking that it has the type the contract spec
/// declares. A mismatch means the event does not fit that declaration.
pub fn typed_json(v: &ScVal, ty: &ScSpecTypeDef) -> Result<Value, String> {
    use ScSpecTypeDef as T;
    let ok = match (ty, v) {
        (T::Val, _) | (T::Udt(_), _) | (T::Result(_), _) | (T::Error, ScVal::Error(_)) => true,
        (T::Bool, ScVal::Bool(_)) | (T::Void, ScVal::Void) => true,
        (T::U32, ScVal::U32(_)) | (T::I32, ScVal::I32(_)) => true,
        (T::U64, ScVal::U64(_)) | (T::I64, ScVal::I64(_)) => true,
        (T::Timepoint, ScVal::Timepoint(_)) | (T::Duration, ScVal::Duration(_)) => true,
        (T::U128, ScVal::U128(_)) | (T::I128, ScVal::I128(_)) => true,
        (T::U256, ScVal::U256(_)) | (T::I256, ScVal::I256(_)) => true,
        (T::Bytes, ScVal::Bytes(_)) | (T::String, ScVal::String(_)) => true,
        (T::Symbol, ScVal::Symbol(_)) => true,
        (T::BytesN(n), ScVal::Bytes(b)) => b.len() == n.n as usize,
        (T::Address | T::MuxedAddress, ScVal::Address(_)) => true,
        (T::Option(o), _) => {
            return if matches!(v, ScVal::Void) {
                Ok(Value::Null)
            } else {
                typed_json(v, &o.value_type)
            };
        }
        (T::Vec(t), ScVal::Vec(items)) => {
            let items = items.as_ref().map(|i| i.0.as_slice()).unwrap_or_default();
            return items
                .iter()
                .map(|i| typed_json(i, &t.element_type))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array);
        }
        (T::Tuple(t), ScVal::Vec(items)) => {
            let items = items.as_ref().map(|i| i.0.as_slice()).unwrap_or_default();
            if items.len() != t.value_types.len() {
                return Err(format!(
                    "tuple of {} values, expected {}",
                    items.len(),
                    t.value_types.len()
                ));
            }
            return items
                .iter()
                .zip(t.value_types.iter())
                .map(|(i, t)| typed_json(i, t))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array);
        }
        (T::Map(t), ScVal::Map(m)) => {
            if let Some(m) = m {
                for e in m.0.iter() {
                    typed_json(&e.key, &t.key_type)?;
                    typed_json(&e.val, &t.value_type)?;
                }
            }
            true
        }
        _ => false,
    };
    if ok {
        Ok(to_json(v))
    } else {
        Err(format!(
            "value {} does not fit type {}",
            val_kind(v),
            type_name(ty)
        ))
    }
}

fn val_kind(v: &ScVal) -> &'static str {
    v.discriminant().name()
}

fn type_name(t: &ScSpecTypeDef) -> &'static str {
    t.discriminant().name()
}

fn u128_of(p: &UInt128Parts) -> u128 {
    (u128::from(p.hi) << 64) | u128::from(p.lo)
}

fn i128_of(p: &Int128Parts) -> i128 {
    (i128::from(p.hi) << 64) | i128::from(p.lo)
}

fn u256_string(p: &UInt256Parts) -> String {
    let n: BigUint = (BigUint::from(p.hi_hi) << 192usize)
        + (BigUint::from(p.hi_lo) << 128usize)
        + (BigUint::from(p.lo_hi) << 64usize)
        + BigUint::from(p.lo_lo);
    n.to_string()
}

fn i256_string(p: &Int256Parts) -> String {
    let n: BigInt = (BigInt::from(p.hi_hi) << 192usize)
        + (BigInt::from(p.hi_lo) << 128usize)
        + (BigInt::from(p.lo_hi) << 64usize)
        + BigInt::from(p.lo_lo);
    n.to_string()
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use stellar_xdr::{ReadXdr, ScVec, WriteXdr};

    fn nested(levels: usize) -> ScVal {
        let mut v = ScVal::U32(1);
        for _ in 0..levels {
            v = ScVal::Vec(Some(ScVec(vec![v].try_into().unwrap())));
        }
        v
    }

    #[test]
    fn untrusted_xdr_that_is_nested_too_deeply_is_an_error_not_a_crash() {
        // Building and encoding the deep value recurses too: use a big stack so
        // that only the decoder's limit is under test.
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| {
                let ok = nested(20).to_xdr(Limits::none()).unwrap();
                assert!(ScVal::from_xdr(&ok, limits(ok.len())).is_ok());

                let deep = nested(400).to_xdr(Limits::none()).unwrap();
                assert!(ScVal::from_xdr(&deep, limits(deep.len())).is_err());
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_xdr::{ScMapEntry, ScSymbol, ScVec};

    fn sym(s: &str) -> ScVal {
        ScVal::Symbol(ScSymbol(s.try_into().unwrap()))
    }

    #[test]
    fn wide_numbers_become_decimal_strings() {
        let neg = ScVal::I128(Int128Parts {
            hi: -1,
            lo: u64::MAX - 4,
        });
        assert_eq!(to_json(&neg), json!("-5"));
        let big = ScVal::U128(UInt128Parts { hi: 1, lo: 0 });
        assert_eq!(to_json(&big), json!("18446744073709551616"));
        let i256 = ScVal::I256(Int256Parts {
            hi_hi: -1,
            hi_lo: u64::MAX,
            lo_hi: u64::MAX,
            lo_lo: u64::MAX,
        });
        assert_eq!(to_json(&i256), json!("-1"));
        assert_eq!(
            to_json(&ScVal::U64(u64::MAX)),
            json!("18446744073709551615")
        );
        assert_eq!(to_json(&ScVal::U32(7)), json!(7));
    }

    #[test]
    fn symbol_keyed_maps_become_objects() {
        let m = ScVal::Map(Some(ScMap(
            vec![ScMapEntry {
                key: sym("amount"),
                val: ScVal::U32(3),
            }]
            .try_into()
            .unwrap(),
        )));
        assert_eq!(to_json(&m), json!({ "amount": 3 }));
        let m = ScVal::Map(Some(ScMap(
            vec![ScMapEntry {
                key: ScVal::U32(1),
                val: ScVal::Bool(true),
            }]
            .try_into()
            .unwrap(),
        )));
        assert_eq!(to_json(&m), json!([[1, true]]));
    }

    #[test]
    fn typed_conversion_rejects_wrong_types() {
        assert!(typed_json(&ScVal::U32(1), &ScSpecTypeDef::I128).is_err());
        assert_eq!(
            typed_json(
                &ScVal::Void,
                &ScSpecTypeDef::Option(Box::new(stellar_xdr::ScSpecTypeOption {
                    value_type: Box::new(ScSpecTypeDef::U32)
                }))
            )
            .unwrap(),
            Value::Null
        );
        let v = ScVal::Vec(Some(ScVec(
            vec![ScVal::U32(1), ScVal::U32(2)].try_into().unwrap(),
        )));
        let ty = ScSpecTypeDef::Vec(Box::new(stellar_xdr::ScSpecTypeVec {
            element_type: Box::new(ScSpecTypeDef::U32),
        }));
        assert_eq!(typed_json(&v, &ty).unwrap(), json!([1, 2]));
    }
}
