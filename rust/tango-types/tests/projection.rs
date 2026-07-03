//! The commuting-square proof for the canonical projection layer (docs/13).
//!
//! A projection must be *transparent on the wire* — round-tripping a value
//! through `decode → lift → project → encode` must reproduce the oracle bytes —
//! and its lossy edges must be *explicit and typed*, never silently defaulted.
//! Both are proven here against the same `fixtures.json` the differential test
//! pins to the omniORB-validated oracle, so the high layer inherits that anchor.
//!
//! `Attribute` covers the whole ladder: `_4`/`_5` map with pure direct/absent
//! edges (their lone delta `data_type` is the marquee `Option`); `_3` joins via
//! the `value` `any↔AttrValUnion` transform; and base `AttributeValue` via a
//! whole-carrier custom transform (flat dim ↔ r_dim/w_dim). Each carrier's square
//! closes, and every up-cast a version can't supply is a typed `Err`.

use std::path::Path;

use serde_json::Value;
use tango_cdr::{Cdr, CdrReader, CdrWriter};
use tango_types::canonical::{
    lift_AttributeValue, lift_AttributeValue_3, lift_AttributeValue_4, lift_AttributeValue_5,
    project_AttributeValue, project_AttributeValue_3, project_AttributeValue_4,
    project_AttributeValue_5, ProjectError,
};
use tango_types::generated::{
    AttrQuality, AttributeDim, AttributeValue, AttributeValue_3, AttributeValue_4,
    AttributeValue_5, TangoAny, TimeVal,
};
use tango_types::transforms::{attr_value_lift, attr_value_project};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/fixtures.json");
    let raw = std::fs::read_to_string(&path).expect("read fixtures.json — run gen_rust.exs first");
    let arr = match serde_json::from_str(&raw).expect("fixtures.json is valid JSON") {
        Value::Array(a) => a,
        _ => panic!("fixtures.json must be a JSON array"),
    };
    let hex = arr
        .iter()
        .find(|f| f["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("fixture {name} not found"))["hex"]
        .as_str()
        .expect("fixture.hex")
        .to_string();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("valid hex"))
        .collect()
}

fn decode<T: Cdr>(bytes: &[u8]) -> T {
    let mut r = CdrReader::new(bytes);
    let v = T::cdr_decode(&mut r).expect("decode");
    assert!(r.at_end(), "decode did not consume the whole buffer");
    v
}

fn encode<T: Cdr>(v: &T) -> Vec<u8> {
    let mut w = CdrWriter::new();
    v.cdr_encode(&mut w);
    w.into_bytes()
}

// ---- transparency: decode |> lift |> project |> encode == bytes -----------

#[test]
fn transparent_attribute_value_5() {
    let bytes = fixture_bytes("AttributeValue_5");
    let canonical = lift_AttributeValue_5(&decode::<AttributeValue_5>(&bytes));
    let carrier = project_AttributeValue_5(&canonical).expect("a _5-lifted value projects to _5");
    assert_eq!(encode(&carrier), bytes);
}

#[test]
fn transparent_attribute_value_4() {
    let bytes = fixture_bytes("AttributeValue_4");
    let canonical = lift_AttributeValue_4(&decode::<AttributeValue_4>(&bytes));
    let carrier = project_AttributeValue_4(&canonical).expect("a _4-lifted value projects to _4");
    assert_eq!(encode(&carrier), bytes);
}

// ---- lossy up-cast: _4 cannot supply data_type, so _4 -> canonical -> _5 fails

#[test]
fn upcast_4_to_5_is_explicitly_unresolved() {
    let canonical = lift_AttributeValue_4(&decode::<AttributeValue_4>(&fixture_bytes(
        "AttributeValue_4",
    )));
    assert_eq!(canonical.data_type, None);
    assert_eq!(
        project_AttributeValue_5(&canonical),
        Err(ProjectError::Unresolved("data_type"))
    );
}

// ---- Iteration 2: the legacy carriers via transforms ----------------------

// Self-constructed array-valued carriers (the realistic attribute shape); the
// `value` conversion only maps array carriers, so we exercise those.
fn make_av3() -> AttributeValue_3 {
    AttributeValue_3 {
        value: TangoAny::DevVarDoubleArray(vec![1.5, 2.5]),
        quality: AttrQuality::ATTR_VALID,
        time: TimeVal {
            tv_sec: 1,
            tv_usec: 2,
            tv_nsec: 3,
        },
        name: "x".to_string(),
        r_dim: AttributeDim { dim_x: 2, dim_y: 0 },
        w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        err_list: vec![],
    }
}

fn make_base() -> AttributeValue {
    AttributeValue {
        value: TangoAny::DevVarLongArray(vec![-1, 2, 3]),
        quality: AttrQuality::ATTR_VALID,
        time: TimeVal {
            tv_sec: 1,
            tv_usec: 2,
            tv_nsec: 3,
        },
        name: "x".to_string(),
        dim_x: 3,
        dim_y: 0,
    }
}

#[test]
fn attr_value_any_union_roundtrips_on_array_carriers() {
    // every array carrier round-trips through the AttrValUnion case and back.
    let cases = vec![
        TangoAny::DevVarBooleanArray(vec![true, false]),
        TangoAny::DevVarLongArray(vec![-1, 2]),
        TangoAny::DevVarDoubleArray(vec![1.5, 2.5]),
        TangoAny::DevVarStringArray(vec!["a".to_string(), "b".to_string()]),
    ];
    for a in cases {
        assert_eq!(
            attr_value_project(&attr_value_lift(&a).unwrap()).unwrap(),
            a
        );
    }
    // a value model with no counterpart is `Unmappable`, not silently coerced.
    assert!(matches!(
        attr_value_lift(&TangoAny::DevLong(3)),
        Err(ProjectError::Unmappable(_))
    ));
}

#[test]
fn transparent_attribute_value_3_via_value_transform() {
    // `_3` differs from `_4`/`_5` only in `value` (raw `any`); the :via transform
    // bridges it and the square still closes.
    let bytes = encode(&make_av3());
    let canonical = lift_AttributeValue_3(&decode::<AttributeValue_3>(&bytes)).unwrap();
    let carrier = project_AttributeValue_3(&canonical).unwrap();
    assert_eq!(encode(&carrier), bytes);
}

#[test]
fn transparent_base_attribute_value_via_custom() {
    // base's flat dim is restructured to r_dim/w_dim on lift and back on project;
    // it never held err_list/data_format/data_type, so dropping them is lossless.
    let bytes = encode(&make_base());
    let canonical = lift_AttributeValue(&decode::<AttributeValue>(&bytes)).unwrap();
    let carrier = project_AttributeValue(&canonical).unwrap();
    assert_eq!(encode(&carrier), bytes);
}

#[test]
fn legacy_upcasts_are_explicitly_unresolved() {
    // base has no data_format -> projecting its lift up to _4 is a typed failure.
    let from_base = lift_AttributeValue(&make_base()).unwrap();
    assert_eq!(
        project_AttributeValue_4(&from_base),
        Err(ProjectError::Unresolved("data_format"))
    );
    // _3 has neither data_format nor data_type -> up to _5 also fails explicitly.
    let from_3 = lift_AttributeValue_3(&make_av3()).unwrap();
    assert!(matches!(
        project_AttributeValue_5(&from_3),
        Err(ProjectError::Unresolved(_))
    ));
}

// ---- safe down-cast: _5 -> canonical -> _4 is lossless but for data_type ---

#[test]
fn downcast_5_to_4_drops_only_data_type() {
    let from_5 = lift_AttributeValue_5(&decode::<AttributeValue_5>(&fixture_bytes(
        "AttributeValue_5",
    )));
    assert!(from_5.data_type.is_some());

    let av4 = project_AttributeValue_4(&from_5).expect("_5 always projects down to _4");
    // re-lifting the projected _4 yields the same canonical with data_type cleared:
    // every other field survived the round trip, only the _5-only field is gone.
    let mut expected = from_5.clone();
    expected.data_type = None;
    assert_eq!(lift_AttributeValue_4(&av4), expected);
}
