//! ZMQ wire decoding with multipart frames constructed independently of the supplier.

use tango_cdr::{ByteOrder, Cdr, CdrWriter};
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, AttributeValue_5, DevError,
    ErrSeverity, TimeVal,
};
use tango_zmq_events::wire::{
    decode_payload, parse_event_name, parse_frames, EventKind, EventPayload, Frames,
};

fn call_info(order: ByteOrder, is_exception: bool) -> Vec<u8> {
    let mut w = CdrWriter::with_order(order);
    w.i32(1); // ZmqCallInfo version
    w.u32(0x1020_3040);
    w.string("");
    w.u32(0); // empty OID sequence
    w.u8(u8::from(is_exception));
    w.into_bytes()
}

fn decode_event<T: Cdr>(
    topic: &str,
    order: ByteOrder,
    padding_words: usize,
    body: &T,
    is_exception: bool,
) -> (EventKind, EventPayload) {
    let (endian, filler) = match order {
        ByteOrder::Little => ([1], [0xc0, 0xde, 0xc0, 0xde]),
        ByteOrder::Big => ([0], [0xde, 0xc0, 0xde, 0xc0]),
    };
    let call = call_info(order, is_exception);
    let mut w = CdrWriter::with_order(order);
    body.cdr_encode(&mut w);
    let cdr = w.into_bytes();
    let mut data = filler.repeat(padding_words);
    data.extend_from_slice(&cdr);

    let Frames::Event(msg) = parse_frames(&[topic.as_bytes(), &endian, &call, &data]).unwrap()
    else {
        panic!("expected event frames");
    };
    assert_eq!(msg.order, order);
    assert_eq!(msg.call_info.ctr, 0x1020_3040);
    assert_eq!(msg.call_info.call_is_except, is_exception);
    assert_eq!(msg.body, cdr);
    let name = parse_event_name(msg.topic).unwrap();
    let payload = decode_payload(
        name.kind,
        name.idl_version.unwrap(),
        msg.call_info.call_is_except,
        msg.body,
        msg.order,
    )
    .unwrap();
    (name.kind, payload)
}

fn attribute(name: &str, value: AttrValUnion, data_type: i32, len: i32) -> AttributeValue_5 {
    AttributeValue_5 {
        value,
        quality: AttrQuality::ATTR_VALID,
        data_format: if len == 1 {
            AttrDataFormat::SCALAR
        } else {
            AttrDataFormat::SPECTRUM
        },
        data_type,
        time: TimeVal {
            tv_sec: 1_234,
            tv_usec: 567,
            tv_nsec: 0,
        },
        name: name.into(),
        r_dim: AttributeDim {
            dim_x: len,
            dim_y: 0,
        },
        w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        err_list: Vec::new(),
    }
}

#[test]
fn decodes_three_frame_heartbeat() {
    let topic = "tango://db:10000/dserver/sample/1.heartbeat";
    let call = call_info(ByteOrder::Big, false);
    let Frames::Heartbeat(hb) = parse_frames(&[topic.as_bytes(), &[0], &call]).unwrap() else {
        panic!("expected a heartbeat");
    };
    assert_eq!(hb.topic, topic);
    assert_eq!(hb.call_info.version, 1);
    assert_eq!(hb.call_info.ctr, 0x1020_3040);
    assert!(!hb.call_info.call_is_except);
}

#[test]
fn double_scalar_and_spectrum_survive_both_padding_shapes_and_byte_orders() {
    // The logical offset of the CDR payload is 8 even if only four filler
    // bytes are transmitted. Use doubles to detect incorrect 8-byte alignment.
    for (name, values) in [
        ("scalar", vec![-32_109.875]),
        ("spectrum", vec![-1.25, 0.125, 9.5]),
    ] {
        let len = values.len() as i32;
        let value = attribute(name, AttrValUnion::ATT_DOUBLE(values), 5, len);
        let topic = format!("tango://db:10000/sample/dev/1/{name}.idl5_change");
        for order in [ByteOrder::Little, ByteOrder::Big] {
            for padding_words in [1, 2] {
                let (kind, payload) = decode_event(&topic, order, padding_words, &value, false);
                assert_eq!(kind, EventKind::Change);
                assert_eq!(payload, EventPayload::AttrValue5(value.clone()));
            }
        }
    }
}

#[test]
fn long_scalar_ordinary_path_unaffected() {
    let value = attribute("count", AttrValUnion::ATT_LONG(vec![-123]), 3, 1);
    let (_, payload) = decode_event(
        "tango://db:10000/sample/dev/1/count.idl5_change",
        ByteOrder::Little,
        1,
        &value,
        false,
    );
    assert_eq!(payload, EventPayload::AttrValue5(value));
}

#[test]
fn error_event_decodes_dev_error_list() {
    let errors = vec![DevError {
        reason: "API_AttrNotFound".into(),
        severity: ErrSeverity::ERR,
        desc: "No such attribute".into(),
        origin: "sample/device".into(),
    }];
    let (_, payload) = decode_event(
        "tango://db:10000/sample/dev/1/missing.idl5_change",
        ByteOrder::Big,
        1,
        &errors,
        true,
    );
    assert_eq!(payload, EventPayload::Errors(errors));
}
