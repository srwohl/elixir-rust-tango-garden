//! Regressions for CDR fault tolerance and wire interoperability:
//!
//!   * fault tolerance — hostile / truncated input is a typed `DecodeError`,
//!     never a panic, and an over-large length prefix is rejected before it can
//!     allocate (a DoS guard). Named round-trips also reject trailing bytes;
//!   * `Any` TypeCode robustness — decode discriminates on the repo id, so a
//!     TypeCode that is *not* byte-identical to ours (a foreign encoder's `name`)
//!     still resolves to the right carrier;
//!   * byte order — a big-endian stream round-trips, and its bytes genuinely
//!     differ from the little-endian encoding.

use tango_cdr::{any_repo_id, ByteOrder, Cdr, CdrReader, CdrWriter, DecodeError};
use tango_types::generated::{roundtrip, AttributeDim, TangoAny};

// ---- fault tolerance: no panic on hostile input ---------------------------

#[test]
fn named_roundtrip_requires_full_consumption() {
    // AttributeDim: two little-endian i32s, 0x0102_0304 and -2.
    let bytes = [0x04, 0x03, 0x02, 0x01, 0xfe, 0xff, 0xff, 0xff];
    assert_eq!(roundtrip("AttributeDim", &bytes), Some(Ok(bytes.to_vec())));

    let mut with_trailer = bytes.to_vec();
    with_trailer.push(0);
    assert_eq!(
        roundtrip("AttributeDim", &with_trailer),
        Some(Err(DecodeError::TrailingBytes { unconsumed: 1 }))
    );
}

#[test]
fn truncated_scalar_is_a_typed_error() {
    // three bytes where a `u32` is expected — must be `Truncated`, not a panic.
    let mut r = CdrReader::new(&[0u8, 0, 0]);
    assert!(matches!(
        i32::cdr_decode(&mut r),
        Err(DecodeError::Truncated { .. })
    ));
}

#[test]
fn crafted_sequence_length_is_rejected_before_allocating() {
    // a `sequence<i32>` claiming ~4 billion elements with no body: the guard sees
    // the count exceeds the bytes that remain and errors *before* allocating,
    // instead of `Vec::with_capacity(4e9)` OOM-ing the process.
    let mut w = CdrWriter::new();
    w.u32(u32::MAX);
    let bytes = w.into_bytes();
    let mut r = CdrReader::new(&bytes);
    assert!(matches!(
        <Vec<i32>>::cdr_decode(&mut r),
        Err(DecodeError::LengthTooLarge { .. })
    ));
}

#[test]
fn truncated_string_length_is_rejected() {
    // a string whose declared length runs past the buffer.
    let mut w = CdrWriter::new();
    w.u32(1000); // claims a 1000-byte string
    w.u8(b'x');
    let bytes = w.into_bytes();
    let mut r = CdrReader::new(&bytes);
    assert!(matches!(
        String::cdr_decode(&mut r),
        Err(DecodeError::LengthTooLarge { .. })
    ));
}

// ---- Any TypeCode robustness: match on repo id, not the whole byte string --

// Build a Tango `Any` for a `DevLong` as a `tk_alias` TypeCode, but with a
// *different* TypeCode `name` than the one we emit — the repo id (the identity)
// is unchanged. A whole-byte-string match would reject this; a repo-id match
// resolves it. This stands in for a foreign cppTango/omniORB encoder.
fn foreign_dev_long_any(name: &str, payload: i32) -> Vec<u8> {
    // inner encapsulation: [byte-order flag][repo_id][name][aliased typecode].
    let mut enc = CdrWriter::new();
    enc.u8(1); // little-endian encapsulation flag
    enc.string("IDL:Tango/DevLong:1.0"); // the stable identity
    enc.string(name); // deliberately not "DevLong"
    enc.u32(3); // aliased typecode = tk_long (a simple TypeCode)
    let enc = enc.into_bytes();

    let mut w = CdrWriter::new();
    w.u32(21); // tk_alias
    w.u32(enc.len() as u32); // octet-sequence length
    w.buf.extend_from_slice(&enc); // encapsulation bytes (raw octets)
    payload.cdr_encode(&mut w); // the Any value, aligned in the outer stream
    w.into_bytes()
}

#[test]
fn any_resolves_on_repo_id_despite_a_foreign_name() {
    let bytes = foreign_dev_long_any("SomethingElse", 25);

    // sanity: this is not the byte string our own encoder produces...
    let mut ours = CdrWriter::new();
    TangoAny::DevLong(25).cdr_encode(&mut ours);
    assert_ne!(bytes, ours.into_bytes());

    // ...yet it decodes to the right carrier, because we match the repo id.
    let mut r = CdrReader::new(&bytes);
    assert_eq!(TangoAny::cdr_decode(&mut r).unwrap(), TangoAny::DevLong(25));
    assert!(r.at_end());
}

#[test]
fn any_accepts_direct_primitive_typecode_for_dev_long() {
    let mut w = CdrWriter::new();
    w.u32(3); // tk_long, as returned by some Tango servers for DevLong replies
    42i32.cdr_encode(&mut w);
    let bytes = w.into_bytes();

    let mut r = CdrReader::new(&bytes);
    assert_eq!(TangoAny::cdr_decode(&mut r).unwrap(), TangoAny::DevLong(42));
    assert!(r.at_end());
}

#[test]
fn any_repo_id_reads_the_repo_id_out_of_a_typecode() {
    let bytes = foreign_dev_long_any("whatever", 0);
    // the TypeCode is everything up to the trailing i32 payload; extract its id.
    let mut r = CdrReader::new(&bytes);
    let tc = r.any_typecode().unwrap();
    assert_eq!(
        any_repo_id(tc, ByteOrder::Little).unwrap(),
        Some("IDL:Tango/DevLong:1.0")
    );
}

#[test]
fn unknown_any_typecode_is_an_error_not_a_panic() {
    // a well-formed tk_alias TypeCode with a repo id we don't know.
    let mut enc = CdrWriter::new();
    enc.u8(1);
    enc.string("IDL:Some/Unknown:1.0");
    enc.string("Unknown");
    enc.u32(3);
    let enc = enc.into_bytes();
    let mut w = CdrWriter::new();
    w.u32(21);
    w.u32(enc.len() as u32);
    w.buf.extend_from_slice(&enc);
    let bytes = w.into_bytes();

    let mut r = CdrReader::new(&bytes);
    assert_eq!(
        TangoAny::cdr_decode(&mut r),
        Err(DecodeError::UnknownAnyTypeCode)
    );
}

// ---- byte order: big-endian streams round-trip ----------------------------

#[test]
fn big_endian_roundtrips_and_differs_from_little() {
    let v = AttributeDim {
        dim_x: 0x0102_0304,
        dim_y: -2,
    };

    let mut be = CdrWriter::with_order(ByteOrder::Big);
    v.cdr_encode(&mut be);
    let be = be.into_bytes();

    let mut le = CdrWriter::with_order(ByteOrder::Little);
    v.cdr_encode(&mut le);
    let le = le.into_bytes();

    // the two orders genuinely produce different bytes for multi-byte scalars...
    assert_ne!(be, le);

    // ...and each decodes back to the original under a reader of the same order.
    assert_eq!(
        AttributeDim::cdr_decode(&mut CdrReader::with_order(&be, ByteOrder::Big)).unwrap(),
        v
    );
    assert_eq!(
        AttributeDim::cdr_decode(&mut CdrReader::with_order(&le, ByteOrder::Little)).unwrap(),
        v
    );
}
