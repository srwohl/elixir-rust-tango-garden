use tango_cdr::{Cdr, CdrReader, CdrWriter};
use tango_types::generated::{DevVarDoubleStringArray, DevVarLongStringArray, TangoAny};

// Stock cppTango/omniORB TypeCodes, with CDR padding zeroed. The long form was
// also captured in PyTango 10.3.2's DbImportDevice reply.
const STOCK_LONG_TYPECODE: &str = concat!(
    "0f0000001c010000010000002400000049444c3a54616e676f2f4465765661724c6f6e67",
    "537472696e6741727261793a312e3000160000004465765661724c6f6e67537472696e67",
    "417272617900000002000000070000006c76616c75650000150000005000000001000000",
    "1e00000049444c3a54616e676f2f4465765661724c6f6e6741727261793a312e30000000",
    "100000004465765661724c6f6e67417272617900130000000c0000000100000003000000",
    "00000000070000007376616c756500001500000058000000010000002000000049444c3a",
    "54616e676f2f446576566172537472696e6741727261793a312e30001200000044657656",
    "6172537472696e6741727261790000001300000010000000010000001200000000000000",
    "00000000",
);
const STOCK_DOUBLE_TYPECODE: &str = concat!(
    "0f00000024010000010000002600000049444c3a54616e676f2f446576566172446f7562",
    "6c65537472696e6741727261793a312e3000000018000000446576566172446f75626c65",
    "537472696e6741727261790002000000070000006476616c756500001500000054000000",
    "010000002000000049444c3a54616e676f2f446576566172446f75626c6541727261793a",
    "312e300012000000446576566172446f75626c654172726179000000130000000c000000",
    "010000000700000000000000070000007376616c75650000150000005800000001000000",
    "2000000049444c3a54616e676f2f446576566172537472696e6741727261793a312e3000",
    "12000000446576566172537472696e674172726179000000130000001000000001000000",
    "120000000000000000000000",
);

// Previously emitted TypeCodes described the fields as bare sequences.
const LEGACY_LONG_TYPECODE: &str = concat!(
    "0f00000090000000010000002400000049444c3a54616e676f2f4465765661724c6f6e67",
    "537472696e6741727261793a312e3000160000004465765661724c6f6e67537472696e67",
    "417272617900000002000000070000006c76616c75650000130000000c00000001000000",
    "0300000000000000070000007376616c7565000013000000100000000100000012000000",
    "0000000000000000",
);
const LEGACY_DOUBLE_TYPECODE: &str = concat!(
    "0f00000094000000010000002600000049444c3a54616e676f2f446576566172446f7562",
    "6c65537472696e6741727261793a312e3000000018000000446576566172446f75626c65",
    "537472696e6741727261790002000000070000006476616c75650000130000000c000000",
    "010000000700000000000000070000007376616c75650000130000001000000001000000",
    "120000000000000000000000",
);

fn unhex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn assert_stock_encoding_and_compatible_decoding(
    any: TangoAny,
    stock_typecode: &str,
    legacy_typecode: &str,
    payload: &str,
) {
    let payload = unhex(payload);
    let mut writer = CdrWriter::new();
    any.cdr_encode(&mut writer);
    let mut emitted = CdrReader::new(&writer.buf);
    assert_eq!(emitted.any_typecode().unwrap(), unhex(stock_typecode));
    assert_eq!(&writer.buf[emitted.pos..], payload);

    for typecode in [stock_typecode, legacy_typecode] {
        let mut bytes = unhex(typecode);
        bytes.extend_from_slice(&payload);
        let mut reader = CdrReader::new(&bytes);
        assert_eq!(TangoAny::cdr_decode(&mut reader).unwrap(), any);
        assert!(reader.at_end());
    }
}

#[test]
fn long_string_array_any_matches_stock_and_accepts_legacy() {
    assert_stock_encoding_and_compatible_decoding(
        TangoAny::DevVarLongStringArray(DevVarLongStringArray {
            lvalue: vec![1, -42],
            svalue: vec!["device".into(), "".into()],
        }),
        STOCK_LONG_TYPECODE,
        LEGACY_LONG_TYPECODE,
        "0200000001000000d6ffffff020000000700000064657669636500000100000000",
    );
}

#[test]
fn double_string_array_any_matches_stock_and_accepts_legacy() {
    assert_stock_encoding_and_compatible_decoding(
        TangoAny::DevVarDoubleStringArray(DevVarDoubleStringArray {
            dvalue: vec![1.5, -2.25],
            svalue: vec!["device".into(), "".into()],
        }),
        STOCK_DOUBLE_TYPECODE,
        LEGACY_DOUBLE_TYPECODE,
        "02000000000000000000f83f00000000000002c0020000000700000064657669636500000100000000",
    );
}
