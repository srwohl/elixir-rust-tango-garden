//! IOR round-trips, an independently laid-out CORBA IOR, and corbaloc parsing.

use tango_iiop::ior::{self, IiopProfile, Ior, IorError};

fn sample_profile(version: (u8, u8)) -> IiopProfile {
    IiopProfile {
        version,
        host: "tango-host.example.com".to_string(),
        port: 10000,
        object_key: b"sys/tg_test/1".to_vec(),
    }
}

#[test]
fn build_encode_parse_round_trips() {
    let ior = Ior::build_versioned(
        "IDL:Tango/Device_5:1.0",
        "tango-host.example.com",
        10000,
        b"sys/tg_test/1".to_vec(),
        (1, 1),
    );

    let encoded = ior.encode();
    assert!(encoded.starts_with("IOR:"));

    let parsed = ior::parse(&encoded).expect("parse own encoding");
    assert_eq!(parsed, ior);
    assert_eq!(parsed.endpoint(), Some(&sample_profile((1, 1))));
}

#[test]
fn iiop_1_0_profile_matches_the_corba_cdr_layout() {
    // Two little-endian encapsulations, with alignment relative to each one.
    let expected = concat!(
        "IOR:01000000", // outer byte order + padding
        "1700000049444c3a54616e676f2f4465766963655f343a312e300000", // type ID + padding
        "01000000000000001b000000", // one profile, tag 0, 27 bytes
        "010100000a0000006e6f64652e74657374003412", // IIOP 1.0, node.test, port
        "03000000aa00ff", // three opaque object-key bytes
    );
    let parsed = ior::parse(expected).unwrap();
    assert_eq!(parsed.type_id, "IDL:Tango/Device_4:1.0");
    assert_eq!(parsed.idl_version(), Some(4));
    assert_eq!(
        parsed.profiles,
        [IiopProfile {
            version: (1, 0),
            host: "node.test".into(),
            port: 0x1234,
            object_key: vec![0xaa, 0, 0xff],
        }]
    );
    assert_eq!(parsed.encode(), expected);
}

#[test]
fn parse_rejects_missing_prefix_and_bad_hex() {
    assert_eq!(ior::parse("nonsense"), Err(IorError::MissingPrefix));
    assert!(matches!(ior::parse("IOR:zz"), Err(IorError::BadHex)));
}

// ---- corbaloc -------------------------------------------------------------

#[test]
fn corbaloc_defaults_to_iiop_1_0_when_no_version_prefix() {
    let profile = ior::parse_corbaloc("corbaloc:iiop:localhost:10000/database").unwrap();
    assert_eq!(
        profile,
        IiopProfile {
            version: (1, 0),
            host: "localhost".to_string(),
            port: 10000,
            object_key: b"database".to_vec(),
        }
    );
}

#[test]
fn corbaloc_honours_an_explicit_version_prefix() {
    let profile = ior::parse_corbaloc("corbaloc:iiop:1.1@localhost:10000/sys/tg_test/1").unwrap();
    assert_eq!(
        profile,
        IiopProfile {
            version: (1, 1),
            host: "localhost".to_string(),
            port: 10000,
            object_key: b"sys/tg_test/1".to_vec(),
        }
    );
}

#[test]
fn corbaloc_rejects_malformed_addresses() {
    for bad in [
        "corbaloc:iiop:localhost",              // no port/key
        "corbaloc:iiop::10000/database",        // empty host
        "corbaloc:iiop:localhost:abc/database", // non-numeric port
        "not-a-corbaloc",
    ] {
        assert!(
            ior::parse_corbaloc(bad).is_err(),
            "expected error for {bad:?}"
        );
    }
}

// ---- idl_version ------------------------------------------------------------

#[test]
fn idl_version_table() {
    let cases = [
        ("IDL:Tango/Device:1.0", Some(1)),
        ("IDL:Tango/Device_2:1.0", Some(2)),
        ("IDL:Tango/Device_3:1.0", Some(3)),
        ("IDL:Tango/Device_4:1.0", Some(4)),
        ("IDL:Tango/Device_5:1.0", Some(5)),
        ("IDL:Tango/Device_6:1.0", Some(6)),
        ("IDL:Tango/Device_7:1.0", Some(7)),
        ("IDL:omg.org/CORBA/Object:1.0", None),
    ];
    for (type_id, expected) in cases {
        let ior = Ior::build(type_id, "h", 1, Vec::new());
        assert_eq!(ior.idl_version(), expected, "type_id {type_id:?}");
    }
}
