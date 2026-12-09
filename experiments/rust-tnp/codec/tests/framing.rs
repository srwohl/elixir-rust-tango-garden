use tango_tnp::{decode_frame, frame_size, Frame, FrameError, Kind};

const OPEN: &[u8] = b"\x00\x00\x00\x1d\x03\0\0\0\0\0\0\x01\0\x01\0\x11device=sys/quic/1";
const PONG: &[u8] = b"\0\0\0\x08\x06\0\0\0\0\0\0\x02";

#[test]
fn split_and_coalesced_reads_preserve_frame_boundaries() {
    for split in 0..OPEN.len() {
        assert!(
            decode_frame(&OPEN[..split]).unwrap().is_none(),
            "split at {split}"
        );
    }

    let bytes = [OPEN, PONG].concat();
    let (open, rest) = decode_frame(&bytes).unwrap().unwrap();
    assert_eq!(
        (open.kind(), open.id(), open.payload()),
        (Kind::Open, 1, &OPEN[12..])
    );
    assert_eq!(rest, PONG);
    let (pong, rest) = decode_frame(rest).unwrap().unwrap();
    assert_eq!(
        (pong.kind(), pong.id(), pong.payload().len()),
        (Kind::Reply, 2, 0)
    );
    assert!(rest.is_empty());
}

#[test]
fn length_bounds_exclude_the_four_byte_prefix() {
    assert_eq!(frame_size(8_u32.to_be_bytes()), Ok(12));
    assert_eq!(frame_size(65_536_u32.to_be_bytes()), Ok(65_540));
    for length in [7_u32, 65_537, u32::MAX] {
        assert_eq!(
            decode_frame(&length.to_be_bytes()),
            Err(FrameError::InvalidLength)
        );
    }

    let payload = vec![b'x'; 65_528];
    let full = Frame::new(Kind::Reply, 2, payload.as_slice())
        .unwrap()
        .encode();
    assert_eq!(&full[..4], &[0, 1, 0, 0]);
    assert_eq!(full.len(), 65_540);
    assert!(decode_frame(&full[..65_539]).unwrap().is_none());
    let (decoded, rest) = decode_frame(&full).unwrap().unwrap();
    assert_eq!(decoded.payload(), payload);
    assert!(rest.is_empty());
    assert_eq!(
        Frame::new(Kind::Reply, 2, vec![0; 65_529]),
        Err(FrameError::InvalidLength)
    );
}

#[test]
fn bad_headers_fail_even_with_a_valid_frame_after_them() {
    for (offset, value) in [(4, 8), (5, 1), (6, 1), (7, 1), (11, 0)] {
        let mut bytes = [PONG, OPEN].concat();
        bytes[offset] = value;
        assert_eq!(
            decode_frame(&bytes),
            Err(FrameError::InvalidHeader),
            "offset {offset}"
        );
    }
    for (kind, id) in [(1, 1), (2, 1), (3, 0), (4, 0), (5, 0)] {
        let header = [0, 0, 0, 8, kind, 0, 0, 0, 0, 0, 0, id];
        assert_eq!(
            decode_frame(&header),
            Err(FrameError::InvalidHeader),
            "kind {kind}"
        );
    }
}
