defmodule Tango.Codegen.RustGiop do
  @moduledoc """
  Emit the Rust GIOP/IIOP message-framing layer (`rust/tango-codec/src/giop.rs`)
  from the hand-authored GIOP IR (`Tango.IR.Giop` -> `ir/giop/*.ir.json`).

  Mirror image of the Elixir split (docs/15 gap A "GIOP framing in Rust"):

    * the request/reply *headers* are ordinary CDR structs/enums/unions, so they
      are projected from the IR exactly like the Tango data types — one native
      `struct`/`enum`/`enum`(union) + `Cdr` impl each, versions 1.0 / 1.1 / 1.2;
    * the *procedural remainder* that is not a CDR struct — the 12-byte GIOP
      message header (magic, version, flags, type, back-patched size) and the
      GIOP 1.2 rule of 8-aligning the body relative to the message start — is a
      thin hand-shaped runtime, emitted here with the per-version alignment facts
      read off `Tango.IR.Giop.body_alignment/1` so it cannot drift from the IR.

  The framing bottoms out in the same `cdr.rs` primitives as `generated.rs`, and
  bridges the server: `Dispatch::Reply` frames as `NO_EXCEPTION`, `Dispatch::Fault`
  as `USER_EXCEPTION` (docs/15 §F.2).

  Unlike the Tango data unions (all `enum`-discriminated), `TargetAddress` is a
  `short`-discriminated union, so the union emitter here honours the discriminant
  primitive rather than assuming `ulong`.
  """

  alias Tango.Codegen.Rust
  alias Tango.IR.Giop

  # GIOP minor version -> the request/reply header struct names it frames with.
  @versions [{1, 0}, {1, 1}, {1, 2}]

  @doc """
  Generate `giop.rs` from the GIOP IR goldens.

  `nodes` is a list of `{name, ir_map}` (string-keyed IR as decoded from
  `ir/giop/*.ir.json`). Returns `%{source:, covered:}`.
  """
  @spec generate([{String.t(), map()}]) :: %{source: String.t(), covered: [String.t()]}
  def generate(nodes) do
    names = nodes |> Enum.map(&elem(&1, 0)) |> Enum.sort()

    defs =
      nodes
      |> Enum.sort_by(&elem(&1, 0))
      |> Enum.map(fn {_name, ir} -> type_def(ir) end)

    source =
      [preamble(), join_blocks(defs), runtime(), roundtrip(names)]
      |> Enum.join("\n\n")
      |> Kernel.<>("\n")

    %{source: source, covered: names}
  end

  # ---- per-kind type definitions (headers are pure CDR structs) ----------
  defp type_def(%{"kind" => k, "name" => name, "fields" => fields}) when k in ~w(struct exception) do
    decls =
      Enum.map_join(fields, "\n", fn f ->
        "    pub #{Rust.field_ident(f["name"])}: #{Rust.rust_type(f["type"])},"
      end)

    encs =
      Enum.map_join(fields, "\n", fn f ->
        "        self.#{Rust.field_ident(f["name"])}.cdr_encode(w);"
      end)

    decs =
      Enum.map_join(fields, "\n", fn f ->
        "            #{Rust.field_ident(f["name"])}: <#{Rust.rust_type(f["type"])} as Cdr>::cdr_decode(r)?,"
      end)

    """
    #[derive(Debug, Clone, PartialEq)]
    pub struct #{name} {
    #{decls}
    }
    impl Cdr for #{name} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
    #{encs}
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(Self {
    #{decs}
            })
        }
    }\
    """
  end

  defp type_def(%{"kind" => "enum", "name" => name, "members" => members}) do
    variants =
      Enum.map_join(members, "\n", fn m -> "    #{m["name"]} = #{m["value"]}," end)

    arms =
      Enum.map_join(members, "\n", fn m -> "            #{m["value"]} => Self::#{m["name"]}," end)

    """
    #[derive(Debug, Clone, Copy, PartialEq)]
    #[repr(u32)]
    pub enum #{name} {
    #{variants}
    }
    impl Cdr for #{name} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
            w.u32(*self as u32);
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(match r.u32()? {
    #{arms}
                x => return Err(DecodeError::BadEnum { ty: #{inspect(name)}, ordinal: x }),
            })
        }
    }\
    """
  end

  defp type_def(%{"kind" => "union", "name" => name, "discriminant" => disc, "cases" => cases}) do
    {write, read, cast} = disc_io(disc)

    variants =
      Enum.map_join(cases, "\n", fn c ->
        "    #{c["label"]}(#{Rust.rust_type(c["type"])}),"
      end)

    encs =
      Enum.map_join(cases, "\n", fn c ->
        "            Self::#{c["label"]}(x) => { #{write}(#{c["label_value"]}); x.cdr_encode(w); }"
      end)

    decs =
      Enum.map_join(cases, "\n", fn c ->
        "            #{c["label_value"]} => Self::#{c["label"]}(<#{Rust.rust_type(c["type"])} as Cdr>::cdr_decode(r)?),"
      end)

    """
    #[derive(Debug, Clone, PartialEq)]
    pub enum #{name} {
    #{variants}
    }
    impl Cdr for #{name} {
        fn cdr_encode(&self, w: &mut CdrWriter) {
            match self {
    #{encs}
            }
        }
        fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
            Ok(match #{read} {
    #{decs}
                x => return Err(DecodeError::BadUnion { ty: #{inspect(name)}, disc: x#{cast} }),
            })
        }
    }\
    """
  end

  # Discriminant read/write per its primitive: `{write_fn, read_expr, err_cast}`.
  # Tango data unions are `enum` (ulong); GIOP `TargetAddress` is `short`.
  defp disc_io(%{"kind" => "enum"}), do: {"w.u32", "r.u32()?", ""}
  defp disc_io(%{"kind" => "primitive", "name" => "short"}), do: {"w.i16", "r.i16()?", " as u32"}
  defp disc_io(%{"kind" => "primitive", "name" => "ushort"}), do: {"w.u16", "r.u16()?", " as u32"}
  defp disc_io(%{"kind" => "primitive", "name" => "long"}), do: {"w.i32", "r.i32()?", " as u32"}
  defp disc_io(%{"kind" => "primitive", "name" => "ulong"}), do: {"w.u32", "r.u32()?", ""}

  defp disc_io(other),
    do: raise("unsupported GIOP union discriminant: #{inspect(other["kind"])}")

  # ---- roundtrip dispatch (differential fixtures) ------------------------
  defp roundtrip(names) do
    arms = Enum.map_join(names, "\n", fn n -> "        #{inspect(n)} => rt::<#{n}>(bytes)," end)

    """
    /// Decode the named GIOP header golden from `bytes`, then re-encode it — the
    /// differential fixture check (`giop_fixtures.json`), the header analogue of
    /// `generated::roundtrip`.
    pub fn roundtrip(name: &str, bytes: &[u8]) -> Option<Result<Vec<u8>, DecodeError>> {
        fn rt<T: Cdr>(bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
            let mut r = CdrReader::new(bytes);
            let v = T::cdr_decode(&mut r)?;
            if !r.at_end() {
                return Err(DecodeError::TrailingBytes { unconsumed: r.remaining() });
            }
            let mut w = CdrWriter::new();
            v.cdr_encode(&mut w);
            Ok(w.into_bytes())
        }
        Some(match name {
    #{arms}
            _ => return None,
        })
    }\
    """
  end

  # ---- the procedural framing runtime (not a CDR struct) -----------------
  defp runtime do
    align_arms =
      Enum.map_join(@versions, "\n", fn {maj, min} = v ->
        rhs =
          case Giop.body_alignment(v) do
            nil -> "None"
            n -> "Some(#{n})"
          end

        "            (#{maj}, #{min}) => #{rhs},"
      end)

    """
    // ============================================================================
    //  Procedural GIOP message framing — the part that is *not* a CDR struct.
    //
    //  A GIOP message is a 12-byte message header (magic, version, flags, type,
    //  and a size field back-patched once the body length is known) followed by a
    //  request/reply header (the CDR structs above) and the operation body. CDR
    //  alignment in GIOP is relative to the *start of the message*, so everything
    //  is encoded into one stream that already holds the 12-byte header — the
    //  writer's offset then coincides with the true wire offset. GIOP 1.2 adds one
    //  rule: the body is 8-aligned relative to the message start (`body_alignment`).
    // ============================================================================

    pub const MAGIC: [u8; 4] = *b"GIOP";
    pub const MSG_HEADER_SIZE: usize = 12;

    /// GIOP message types (spec §15.4.1). Tango's synchronous path uses Request
    /// and Reply; the rest are named so a transport can classify every frame it
    /// may see from a real omniORB/cppTango peer (Fragment for large payloads,
    /// CloseConnection/MessageError for connection control, Locate* for probes).
    pub const MSG_REQUEST: u8 = 0;
    pub const MSG_REPLY: u8 = 1;
    pub const MSG_CANCEL_REQUEST: u8 = 2;
    pub const MSG_LOCATE_REQUEST: u8 = 3;
    pub const MSG_LOCATE_REPLY: u8 = 4;
    pub const MSG_CLOSE_CONNECTION: u8 = 5;
    pub const MSG_MESSAGE_ERROR: u8 = 6;
    pub const MSG_FRAGMENT: u8 = 7;

    /// GIOP flags octet bits (spec §15.4.1). Bit 0 = byte order (1 = little), bit
    /// 1 = "more fragments follow" (GIOP 1.1+; set on every frame of a fragmented
    /// message except the last).
    pub const BYTE_ORDER_BIT: u8 = 0b0000_0001;
    pub const FRAGMENT_BIT: u8 = 0b0000_0010;

    /// `ReplyStatusType` ordinals shared by 1.0/1.1/1.2 (1.2 adds two more via
    /// `ReplyStatusType_1_2`). Exposed as constants for the `Dispatch` bridge.
    pub const NO_EXCEPTION: u32 = 0;
    pub const USER_EXCEPTION: u32 = 1;
    pub const SYSTEM_EXCEPTION: u32 = 2;
    pub const LOCATION_FORWARD: u32 = 3;

    /// A GIOP protocol version. `body_alignment` records the single procedural
    /// framing fact that is not a CDR struct (derived from `Tango.IR.Giop`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Version {
        pub major: u8,
        pub minor: u8,
    }

    impl Version {
        pub const V1_0: Version = Version { major: 1, minor: 0 };
        pub const V1_1: Version = Version { major: 1, minor: 1 };
        pub const V1_2: Version = Version { major: 1, minor: 2 };

        /// Forced body alignment (bytes) relative to the message start, or `None`
        /// for natural CDR alignment. GIOP 1.2 is the only version that forces 8.
        pub fn body_alignment(&self) -> Option<usize> {
            match (self.major, self.minor) {
    #{align_arms}
                _ => None,
            }
        }
    }

    /// The GIOP flags bit0: 1 = little-endian body, 0 = big-endian.
    fn order_flag(o: ByteOrder) -> u8 {
        match o {
            ByteOrder::Little => 1,
            ByteOrder::Big => 0,
        }
    }

    /// Encode a full GIOP message: the 12-byte message header, then `write_header`
    /// (a versioned request/reply header struct), then `write_body` — all into one
    /// stream so CDR alignment is relative to the message start. The size field is
    /// back-patched to the byte length that follows the 12-byte header.
    pub fn encode_message(
        version: Version,
        order: ByteOrder,
        msg_type: u8,
        write_header: impl FnOnce(&mut CdrWriter),
        write_body: impl FnOnce(&mut CdrWriter),
    ) -> Vec<u8> {
        let mut w = CdrWriter::with_order(order);
        w.buf.extend_from_slice(&MAGIC);
        w.buf.push(version.major);
        w.buf.push(version.minor);
        w.buf.push(order_flag(order));
        w.buf.push(msg_type);
        w.buf.extend_from_slice(&[0, 0, 0, 0]); // size placeholder, back-patched below
        debug_assert_eq!(w.buf.len(), MSG_HEADER_SIZE);

        write_header(&mut w);
        if version.body_alignment() == Some(8) {
            w.align_to(8);
        }
        write_body(&mut w);

        let size = (w.buf.len() - MSG_HEADER_SIZE) as u32;
        let sz = match order {
            ByteOrder::Little => size.to_le_bytes(),
            ByteOrder::Big => size.to_be_bytes(),
        };
        w.buf[8..12].copy_from_slice(&sz);
        w.into_bytes()
    }

    /// Build a two-way GIOP Request for `operation` on `object_key`. `write_args`
    /// appends the CDR-encoded in-params against the same stream, so 8-byte values
    /// align to their true wire position. Only key addressing is modelled (1.2
    /// `TargetAddress::KeyAddr`), the disposition every Tango/omniORB client uses.
    pub fn encode_request(
        version: Version,
        order: ByteOrder,
        request_id: u32,
        object_key: &[u8],
        operation: &str,
        write_args: impl FnOnce(&mut CdrWriter),
    ) -> Vec<u8> {
        encode_message(
            version,
            order,
            MSG_REQUEST,
            |w| match (version.major, version.minor) {
                (1, 2) => RequestHeader_1_2 {
                    request_id,
                    response_flags: 3, // bit1 = response expected (two-way)
                    reserved: [0, 0, 0],
                    target: TargetAddress::KeyAddr(object_key.to_vec()),
                    operation: operation.to_string(),
                    service_context: vec![],
                }
                .cdr_encode(w),
                (1, 1) => RequestHeader_1_1 {
                    service_context: vec![],
                    request_id,
                    response_expected: true,
                    reserved: [0, 0, 0],
                    object_key: object_key.to_vec(),
                    operation: operation.to_string(),
                    requesting_principal: vec![],
                }
                .cdr_encode(w),
                _ => RequestHeader_1_0 {
                    service_context: vec![],
                    request_id,
                    response_expected: true,
                    object_key: object_key.to_vec(),
                    operation: operation.to_string(),
                    requesting_principal: vec![],
                }
                .cdr_encode(w),
            },
            write_args,
        )
    }

    /// Build a GIOP Reply with the given `ReplyStatusType` ordinal. `write_body`
    /// appends the reply body against the same stream. With an empty service
    /// context the reply header is 12 bytes, so the body starts at message offset
    /// 24 (8-congruent) — a body pre-encoded from offset 0 (as `Dispatch` carries)
    /// lands byte-identically; `frame_dispatch` relies on this.
    pub fn encode_reply(
        version: Version,
        order: ByteOrder,
        request_id: u32,
        status: u32,
        write_body: impl FnOnce(&mut CdrWriter),
    ) -> Vec<u8> {
        encode_message(
            version,
            order,
            MSG_REPLY,
            |w| match (version.major, version.minor) {
                (1, 2) => ReplyHeader_1_2 {
                    request_id,
                    reply_status: reply_status_1_2(status),
                    service_context: vec![],
                }
                .cdr_encode(w),
                _ => ReplyHeader_1_0 {
                    service_context: vec![],
                    request_id,
                    reply_status: reply_status(status),
                }
                .cdr_encode(w),
            },
            write_body,
        )
    }

    /// Frame a server `Dispatch` outcome into a GIOP Reply: `Reply` -> NO_EXCEPTION,
    /// `Fault` -> USER_EXCEPTION (docs/15 §F.2). The other outcomes are not reply
    /// bodies (the transport decides those), so they return `None`.
    pub fn frame_dispatch(
        version: Version,
        order: ByteOrder,
        request_id: u32,
        dispatch: &Dispatch,
    ) -> Option<Vec<u8>> {
        let (status, body): (u32, &[u8]) = match dispatch {
            Dispatch::Reply(b) => (NO_EXCEPTION, b),
            Dispatch::Fault(b) => (USER_EXCEPTION, b),
            _ => return None,
        };
        Some(encode_reply(version, order, request_id, status, |w| {
            w.buf.extend_from_slice(body)
        }))
    }

    fn reply_status(code: u32) -> ReplyStatusType {
        match code {
            0 => ReplyStatusType::NO_EXCEPTION,
            1 => ReplyStatusType::USER_EXCEPTION,
            2 => ReplyStatusType::SYSTEM_EXCEPTION,
            _ => ReplyStatusType::LOCATION_FORWARD,
        }
    }

    fn reply_status_1_2(code: u32) -> ReplyStatusType_1_2 {
        match code {
            0 => ReplyStatusType_1_2::NO_EXCEPTION,
            1 => ReplyStatusType_1_2::USER_EXCEPTION,
            2 => ReplyStatusType_1_2::SYSTEM_EXCEPTION,
            3 => ReplyStatusType_1_2::LOCATION_FORWARD,
            4 => ReplyStatusType_1_2::LOCATION_FORWARD_PERM,
            _ => ReplyStatusType_1_2::NEEDS_ADDRESSING_MODE,
        }
    }

    /// A parsed 12-byte GIOP message header.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MessageHeader {
        pub version: Version,
        pub order: ByteOrder,
        /// The raw flags octet (bit 0 byte order, bit 1 more-fragments).
        pub flags: u8,
        pub msg_type: u8,
        pub size: u32,
    }

    impl MessageHeader {
        /// True when the "more fragments follow" bit is set — this message is one
        /// frame of a larger fragmented message (see `fragment`).
        pub fn more_fragments(&self) -> bool {
            self.flags & FRAGMENT_BIT != 0
        }
    }

    /// Parse the 12-byte GIOP message header. The size field is read in the byte
    /// order the flags advertise. Returns `BadGiopMagic` if the magic is wrong and
    /// `Truncated` if fewer than 12 bytes are present.
    pub fn parse_message_header(buf: &[u8]) -> Result<MessageHeader, DecodeError> {
        if buf.len() < MSG_HEADER_SIZE {
            return Err(DecodeError::Truncated {
                needed: MSG_HEADER_SIZE,
                have: buf.len(),
            });
        }
        if buf[0..4] != MAGIC {
            return Err(DecodeError::BadGiopMagic);
        }
        let flags = buf[6];
        let order = ByteOrder::from_flag(flags & BYTE_ORDER_BIT);
        let raw: [u8; 4] = buf[8..12].try_into().unwrap();
        let size = match order {
            ByteOrder::Little => u32::from_le_bytes(raw),
            ByteOrder::Big => u32::from_be_bytes(raw),
        };
        Ok(MessageHeader {
            version: Version {
                major: buf[4],
                minor: buf[5],
            },
            order,
            flags,
            msg_type: buf[7],
            size,
        })
    }

    /// A parsed GIOP Request: the framing header plus the decoded request-header
    /// fields and the absolute offset of the operation arguments within the full
    /// message buffer. Decode the args with [`ParsedRequest::body_reader`], whose
    /// alignment is anchored to the message start (as GIOP requires).
    #[derive(Debug, Clone, PartialEq)]
    pub struct ParsedRequest {
        pub header: MessageHeader,
        pub request_id: u32,
        pub object_key: Vec<u8>,
        pub operation: String,
        pub response_expected: bool,
        pub body_offset: usize,
    }

    impl ParsedRequest {
        /// A CDR reader over the full message positioned at the operation
        /// arguments, so multi-byte scalars align to their true wire offset.
        pub fn body_reader<'a>(&self, msg: &'a [u8]) -> CdrReader<'a> {
            CdrReader {
                buf: msg,
                pos: self.body_offset,
                order: self.header.order,
            }
        }
    }

    /// Parse a full GIOP Request message (12-byte header + versioned request
    /// header), across versions 1.0 / 1.1 / 1.2. The request header is decoded
    /// from message offset 12 so its (and the body's) alignment matches the wire.
    pub fn parse_request(msg: &[u8]) -> Result<ParsedRequest, DecodeError> {
        let header = parse_message_header(msg)?;
        let mut r = CdrReader {
            buf: msg,
            pos: MSG_HEADER_SIZE,
            order: header.order,
        };
        let (request_id, object_key, operation, response_expected) =
            match (header.version.major, header.version.minor) {
                (1, 2) => {
                    let h = RequestHeader_1_2::cdr_decode(&mut r)?;
                    let TargetAddress::KeyAddr(key) = h.target;
                    (h.request_id, key, h.operation, h.response_flags & 1 == 1)
                }
                (1, 1) => {
                    let h = RequestHeader_1_1::cdr_decode(&mut r)?;
                    (h.request_id, h.object_key, h.operation, h.response_expected)
                }
                _ => {
                    let h = RequestHeader_1_0::cdr_decode(&mut r)?;
                    (h.request_id, h.object_key, h.operation, h.response_expected)
                }
            };
        if header.version.body_alignment() == Some(8) {
            r.align_to(8);
        }
        Ok(ParsedRequest {
            header,
            request_id,
            object_key,
            operation,
            response_expected,
            body_offset: r.pos,
        })
    }

    /// A parsed GIOP Reply: the framing header, the request id and reply-status
    /// ordinal it echoes, and the absolute offset of the reply body.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ParsedReply {
        pub header: MessageHeader,
        pub request_id: u32,
        pub reply_status: u32,
        pub body_offset: usize,
    }

    impl ParsedReply {
        /// A CDR reader over the full message positioned at the reply body.
        pub fn body_reader<'a>(&self, msg: &'a [u8]) -> CdrReader<'a> {
            CdrReader {
                buf: msg,
                pos: self.body_offset,
                order: self.header.order,
            }
        }
    }

    /// Parse a full GIOP Reply message (12-byte header + versioned reply header),
    /// across versions 1.0 / 1.1 / 1.2.
    pub fn parse_reply(msg: &[u8]) -> Result<ParsedReply, DecodeError> {
        let header = parse_message_header(msg)?;
        let mut r = CdrReader {
            buf: msg,
            pos: MSG_HEADER_SIZE,
            order: header.order,
        };
        let (request_id, reply_status) = match (header.version.major, header.version.minor) {
            (1, 2) => {
                let h = ReplyHeader_1_2::cdr_decode(&mut r)?;
                (h.request_id, h.reply_status as u32)
            }
            _ => {
                let h = ReplyHeader_1_0::cdr_decode(&mut r)?;
                (h.request_id, h.reply_status as u32)
            }
        };
        if header.version.body_alignment() == Some(8) {
            r.align_to(8);
        }
        Ok(ParsedReply {
            header,
            request_id,
            reply_status,
            body_offset: r.pos,
        })
    }\
    """
  end

  # ---- assembly ----------------------------------------------------------
  defp preamble do
    """
    // @generated by scripts/gen_rust.exs (Tango.Codegen.RustGiop) — do not edit.
    #![allow(non_camel_case_types, non_snake_case, dead_code, unused_imports)]

    use tango_cdr::{ByteOrder, Cdr, CdrReader, CdrWriter, DecodeError};
    use crate::dispatch::Dispatch;\
    """
  end

  defp join_blocks(blocks), do: Enum.join(blocks, "\n\n")
end
