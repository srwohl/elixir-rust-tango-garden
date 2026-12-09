//! The commuting-square proof for the canonical projection layer (docs/13).
//!
//! A projection must be *transparent on the wire* — round-tripping a value
//! through `decode → lift → project → encode` must reproduce the input bytes —
//! and its lossy edges must be *explicit and typed*, never silently defaulted.
//!
//! `Attribute` covers the whole ladder: `_4`/`_5` map with pure direct/absent
//! edges (their lone delta `data_type` is the marquee `Option`); `_3` joins via
//! the `value` `any↔AttrValUnion` transform; and base `AttributeValue` via a
//! whole-carrier custom transform (flat dim ↔ r_dim/w_dim). Each carrier's square
//! closes, and every up-cast a version can't supply is a typed `Err`.

use tango_cdr::{Cdr, CdrReader, CdrWriter};
use tango_types::canonical::{
    lift_AttributeValue, lift_AttributeValue_3, lift_AttributeValue_4, lift_AttributeValue_5,
    project_AttributeValue, project_AttributeValue_3, project_AttributeValue_4,
    project_AttributeValue_5, Attribute, ProjectError,
};
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, AttributeValue, AttributeValue_3,
    AttributeValue_4, AttributeValue_5, DevError, ErrSeverity, TangoAny, TimeVal,
};
use tango_types::transforms::{attr_value_lift, attr_value_project};

const DEV_DOUBLE: i32 = 5;

// Lay out the _4/_5 fields using only CDR primitives, independently of the
// generated carrier codecs. Only _5 has the data_type field before TimeVal.
fn modern_attribute_bytes(data_type: Option<i32>) -> Vec<u8> {
    let mut w = CdrWriter::new();
    w.u32(5); // AttrValUnion::ATT_DOUBLE discriminator
    w.u32(2); // sequence length
    w.f64(1.25);
    w.f64(-2.5);
    w.u32(4); // ATTR_WARNING
    w.u32(1); // SPECTRUM
    if let Some(data_type) = data_type {
        w.i32(data_type);
    }
    w.i32(42); // tv_sec
    w.i32(123); // tv_usec
    w.i32(456); // tv_nsec
    w.string("signal");
    w.i32(2); // read dim_x
    w.i32(0); // read dim_y
    w.i32(1); // write dim_x
    w.i32(0); // write dim_y
    w.u32(1); // error count
    w.string("Range"); // reason
    w.u32(0); // WARN
    w.string("near the limit"); // desc
    w.string("test"); // origin
    w.into_bytes()
}

fn expected_modern_attribute(data_type: Option<i32>) -> Attribute {
    Attribute {
        value: AttrValUnion::ATT_DOUBLE(vec![1.25, -2.5]),
        quality: AttrQuality::ATTR_WARNING,
        time: TimeVal {
            tv_sec: 42,
            tv_usec: 123,
            tv_nsec: 456,
        },
        name: "signal".to_string(),
        r_dim: AttributeDim { dim_x: 2, dim_y: 0 },
        w_dim: AttributeDim { dim_x: 1, dim_y: 0 },
        err_list: vec![DevError {
            reason: "Range".to_string(),
            severity: ErrSeverity::WARN,
            desc: "near the limit".to_string(),
            origin: "test".to_string(),
        }],
        data_format: Some(AttrDataFormat::SPECTRUM),
        data_type,
    }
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
    let bytes = modern_attribute_bytes(Some(DEV_DOUBLE));
    let canonical = lift_AttributeValue_5(&decode::<AttributeValue_5>(&bytes));
    assert_eq!(canonical, expected_modern_attribute(Some(DEV_DOUBLE)));
    let carrier = project_AttributeValue_5(&canonical).expect("a _5-lifted value projects to _5");
    assert_eq!(encode(&carrier), bytes);
}

#[test]
fn transparent_attribute_value_4() {
    let bytes = modern_attribute_bytes(None);
    let canonical = lift_AttributeValue_4(&decode::<AttributeValue_4>(&bytes));
    assert_eq!(canonical, expected_modern_attribute(None));
    let carrier = project_AttributeValue_4(&canonical).expect("a _4-lifted value projects to _4");
    assert_eq!(encode(&carrier), bytes);
}

// ---- lossy up-cast: _4 cannot supply data_type, so _4 -> canonical -> _5 fails

#[test]
fn upcast_4_to_5_is_explicitly_unresolved() {
    let canonical =
        lift_AttributeValue_4(&decode::<AttributeValue_4>(&modern_attribute_bytes(None)));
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
    let bytes = modern_attribute_bytes(Some(DEV_DOUBLE));
    let from_5 = lift_AttributeValue_5(&decode::<AttributeValue_5>(&bytes));
    assert_eq!(from_5.data_type, Some(DEV_DOUBLE));

    let av4 = project_AttributeValue_4(&from_5).expect("_5 always projects down to _4");
    // re-lifting the projected _4 yields the same canonical with data_type cleared:
    // every other field survived the round trip, only the _5-only field is gone.
    let mut expected = from_5.clone();
    expected.data_type = None;
    assert_eq!(lift_AttributeValue_4(&av4), expected);
}
