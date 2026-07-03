//! The facade payoff (docs/13): a device implements the *canonical* method once,
//! and the generated `Facade<D>` wrapper answers every versioned wire operation by
//! lifting the request in and projecting the reply out. One `MyDev` — canonical —
//! is dispatched across read / write / write_read / command over several Device
//! versions, and each adapts to the right carrier (proven against oracle fixtures).

use std::path::Path;

use serde_json::Value;
use tango_cdr::{Cdr, CdrReader, CdrWriter};
use tango_server_api::facade::{Facade, TangoDevice};
use tango_server_api::server::{dispatch_Device, dispatch_Device_4, dispatch_Device_5, Dispatch};
use tango_types::canonical::{
    lift_AttributeValue_4, lift_AttributeValue_5, project_AttributeValue_4, Attribute,
    AttributeConfig,
};
use tango_types::generated::{
    AttributeValue_4, AttributeValue_5, ClntIdent, DevFailed, DevSource, TangoAny,
};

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
        .unwrap()
        .to_string();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn decode<T: Cdr>(bytes: &[u8]) -> T {
    T::cdr_decode(&mut CdrReader::new(bytes)).expect("decode")
}

fn encode<T: Cdr>(v: &T) -> Vec<u8> {
    let mut w = CdrWriter::new();
    v.cdr_encode(&mut w);
    w.into_bytes()
}

// The device's canned canonical value: a `_5`-lifted attribute (so `data_type` is
// resolved and it projects cleanly both up to _5 and down to _4).
fn canned() -> Attribute {
    lift_AttributeValue_5(&decode::<AttributeValue_5>(&fixture_bytes(
        "AttributeValue_5",
    )))
}

// A canonical device implementing every verb once, in canonical terms only.
struct MyDev;
impl TangoDevice for MyDev {
    fn read_attribute(&mut self, _name: &str) -> Result<Attribute, DevFailed> {
        Ok(canned())
    }
    fn read_attribute_config(&mut self, _name: &str) -> Result<AttributeConfig, DevFailed> {
        unimplemented!("not exercised here")
    }
    fn write_attribute(&mut self, _value: &Attribute) -> Result<(), DevFailed> {
        Ok(())
    }
    fn write_read_attribute(&mut self, value: &Attribute) -> Result<Attribute, DevFailed> {
        // write-then-read-back: echo the written value as the read result.
        Ok(value.clone())
    }
    fn write_attribute_config(&mut self, _value: &AttributeConfig) -> Result<(), DevFailed> {
        Ok(())
    }
    fn command_inout(&mut self, _command: &str, argin: TangoAny) -> Result<TangoAny, DevFailed> {
        Ok(match argin {
            TangoAny::DevLong(n) => TangoAny::DevLong(n * 2),
            other => other,
        })
    }
}

// read_attributes_{4,5} share the request shape: names, DevSource, ClntIdent.
fn read_request_body() -> Vec<u8> {
    let mut w = CdrWriter::new();
    vec!["x".to_string()].cdr_encode(&mut w);
    DevSource::DEV.cdr_encode(&mut w);
    ClntIdent::CPP(0).cdr_encode(&mut w);
    w.into_bytes()
}

// write_attributes_4 / write_read_attributes_4: seq<AttributeValue_4>, ClntIdent.
fn attr4_request_body(vals: &[AttributeValue_4]) -> Vec<u8> {
    let mut w = CdrWriter::new();
    vals.to_vec().cdr_encode(&mut w);
    ClntIdent::CPP(0).cdr_encode(&mut w);
    w.into_bytes()
}

#[test]
fn one_canonical_impl_answers_both_read_versions() {
    let mut dev = Facade(MyDev);
    let body = read_request_body();

    // Device_5: canonical -> AttributeValue_5 (identity, canned was lifted from _5).
    let av5 = decode::<AttributeValue_5>(&fixture_bytes("AttributeValue_5"));
    assert_eq!(
        dispatch_Device_5(&mut dev, "read_attributes_5", &body),
        Dispatch::Reply(encode(&vec![av5]))
    );

    // Device_4: the SAME device projects canonical -> AttributeValue_4 (drops the
    // _5-only data_type). Implement read_attribute once, both versions answered.
    let av4 = project_AttributeValue_4(&canned()).expect("canned projects down to _4");
    assert_eq!(
        dispatch_Device_4(&mut dev, "read_attributes_4", &body),
        Dispatch::Reply(encode(&vec![av4]))
    );
}

#[test]
fn write_lifts_the_carrier_into_the_canonical_method() {
    let mut dev = Facade(MyDev);
    let av4 = decode::<AttributeValue_4>(&fixture_bytes("AttributeValue_4"));
    // write_attributes_4 lifts each AttributeValue_4 into `write_attribute` and
    // replies with an empty body (void op).
    assert_eq!(
        dispatch_Device_4(&mut dev, "write_attributes_4", &attr4_request_body(&[av4])),
        Dispatch::Reply(Vec::new())
    );
}

#[test]
fn write_read_lifts_in_and_projects_out() {
    let mut dev = Facade(MyDev);
    let av4 = decode::<AttributeValue_4>(&fixture_bytes("AttributeValue_4"));
    // write_read_attributes_4 lifts the input, `write_read_attribute` echoes it,
    // and it projects back to AttributeValue_4 — a round trip through canonical.
    assert_eq!(
        dispatch_Device_4(
            &mut dev,
            "write_read_attributes_4",
            &attr4_request_body(&[av4.clone()])
        ),
        Dispatch::Reply(encode(&vec![av4]))
    );
}

#[test]
fn command_passes_tango_any_through_the_canonical_method() {
    let mut dev = Facade(MyDev);
    // command_inout(cmd: string, argin: any) -> any, on base Device.
    let mut body = encode(&"double_it".to_string());
    {
        let mut w = CdrWriter::new();
        w.buf = body; // continue the same stream so Any alignment matches the wire
        TangoAny::DevLong(21).cdr_encode(&mut w);
        body = w.into_bytes();
    }
    assert_eq!(
        dispatch_Device(&mut dev, "command_inout", &body),
        Dispatch::Reply(encode(&TangoAny::DevLong(42)))
    );
}

// A device whose canonical value cannot satisfy every version: lifted from a `_4`
// carrier, so `data_type` is unresolved. Served over Device_5 (which requires it),
// the projection fails — and must become a fault, not a panic at the boundary.
struct Dev4Only;
impl TangoDevice for Dev4Only {
    fn read_attribute(&mut self, _name: &str) -> Result<Attribute, DevFailed> {
        Ok(lift_AttributeValue_4(&decode::<AttributeValue_4>(
            &fixture_bytes("AttributeValue_4"),
        )))
    }
    fn read_attribute_config(&mut self, _name: &str) -> Result<AttributeConfig, DevFailed> {
        unimplemented!("not exercised here")
    }
    fn write_attribute(&mut self, _value: &Attribute) -> Result<(), DevFailed> {
        unimplemented!("not exercised here")
    }
    fn write_read_attribute(&mut self, _value: &Attribute) -> Result<Attribute, DevFailed> {
        unimplemented!("not exercised here")
    }
    fn write_attribute_config(&mut self, _value: &AttributeConfig) -> Result<(), DevFailed> {
        unimplemented!("not exercised here")
    }
    fn command_inout(&mut self, _command: &str, _argin: TangoAny) -> Result<TangoAny, DevFailed> {
        unimplemented!("not exercised here")
    }
}

#[test]
fn unresolved_projection_is_a_fault_not_a_panic() {
    let mut dev = Facade(Dev4Only);
    let body = read_request_body();

    // Over Device_5 the unresolved `data_type` makes the projection fail; the
    // facade returns a `DevFailed` reply body instead of `.expect()`-panicking.
    match dispatch_Device_5(&mut dev, "read_attributes_5", &body) {
        Dispatch::Fault(bytes) => assert!(!bytes.is_empty(), "fault carries a DevFailed body"),
        other => panic!("expected Fault from an unresolved projection, got {other:?}"),
    }

    // The SAME device answers Device_4 cleanly — data_type isn't required there.
    assert!(matches!(
        dispatch_Device_4(&mut dev, "read_attributes_4", &body),
        Dispatch::Reply(_)
    ));
}

#[test]
fn malformed_request_body_is_reported_not_panicked() {
    let mut dev = Facade(MyDev);
    // two bytes cannot even hold the name sequence's u32 length prefix: the
    // dispatch surfaces a typed `Malformed`, it does not panic.
    assert!(matches!(
        dispatch_Device_5(&mut dev, "read_attributes_5", &[0u8, 0]),
        Dispatch::Malformed(_)
    ));
}
