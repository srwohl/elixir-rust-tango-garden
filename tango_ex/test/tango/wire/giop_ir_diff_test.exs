defmodule Tango.Wire.GiopIrDiffTest do
  @moduledoc """
  Differential proof that the IR-driven codec marshals GIOP 1.0 request/reply
  *headers* byte-identically to the hand-written `Tango.GIOP`.

  Same method as the CDR differential test, one layer up: `Tango.GIOP` is the
  known-good oracle (it talks to live cppTango), `Tango.IR.Giop` supplies the
  header IR, and `Tango.CDR.Interp` derives the bytes from that IR. Green means
  the request/reply headers are reconstructible from the portable spec — only the
  12-byte message frame (magic + back-patched size) stays hand-written.
  """
  use ExUnit.Case, async: true

  alias Tango.CDR
  alias Tango.CDR.Interp
  alias Tango.IR.Giop

  @msg_header 12
  @ir_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "ir", "giop"]))

  describe "GIOP IR goldens are stable + valid" do
    for name <- Giop.names() do
      test "#{name} re-emits to its committed golden and validates" do
        ir = Giop.node(unquote(name))
        assert Tango.IR.Validate.validate(ir) == :ok

        golden = Path.join(@ir_dir, "#{unquote(name)}.ir.json")

        assert Tango.IR.Canonical.encode!(ir) == File.read!(golden),
               "#{unquote(name)} drifted — regenerate via scripts/gen_giop_ir.exs"
      end
    end
  end

  describe "RequestHeader_1_0 vs Tango.GIOP" do
    @object_key "Tango/sys/tg_test/1"
    @operation "command_inout"
    @request_id 7

    test "encode matches Tango.GIOP request prefix (byte-identical)" do
      # The oracle: a full request with an empty body; strip the 12-byte message
      # header to leave exactly the RequestHeader bytes.
      full = Tango.GIOP.encode_request(@request_id, @object_key, @operation, <<>>)
      <<_::binary-size(@msg_header), oracle::binary>> = full

      value = %{
        "service_context" => [],
        "request_id" => @request_id,
        "response_expected" => true,
        "object_key" => @object_key,
        "operation" => @operation,
        "requesting_principal" => ""
      }

      assert Interp.encode(Giop.node("RequestHeader_1_0"), value) == oracle
    end

    test "decode agrees with Tango.GIOP.parse_request (fields + body offset)" do
      full = Tango.GIOP.encode_request(@request_id, @object_key, @operation, <<>>)
      <<_::binary-size(@msg_header), body::binary>> = full

      parsed = Tango.GIOP.parse_request(body, :little)
      {decoded, off} = Interp.decode(Giop.node("RequestHeader_1_0"), body)

      assert decoded["request_id"] == parsed.request_id
      assert decoded["response_expected"] == parsed.response_expected
      assert decoded["object_key"] == parsed.object_key
      assert decoded["operation"] == parsed.operation
      assert decoded["service_context"] == []
      # parse_request re-bases offsets behind a 12-byte placeholder; our pure
      # header decode lands at the same point, sans that placeholder.
      assert off == parsed.args_offset - @msg_header
    end
  end

  describe "ReplyHeader_1_0 vs Tango.GIOP" do
    @request_id 42

    test "encode matches Tango.GIOP reply header (byte-identical, positional)" do
      # Oracle reply with an identity body; strip the 12-byte message header. The
      # oracle builds the header at message origin (offset 12) via encode_at, so
      # we encode behind a matching 12-byte prefix and strip it too.
      full = Tango.GIOP.encode_reply(@request_id, :ok, & &1)
      <<_::binary-size(@msg_header), oracle::binary>> = full

      value = %{
        "service_context" => [],
        "request_id" => @request_id,
        "reply_status" => "NO_EXCEPTION"
      }

      prefix = :binary.copy(<<0>>, @msg_header)
      <<_::binary-size(@msg_header), derived::binary>> =
        Interp.encode(Giop.node("ReplyHeader_1_0"), value, prefix)

      assert derived == oracle
    end

    test "decode recovers request_id + status and lands on the return body" do
      full = Tango.GIOP.encode_reply(@request_id, :ok, fn acc -> CDR.enc_string(acc, "hello") end)
      <<_::binary-size(@msg_header), body::binary>> = full

      {decoded, off} = Interp.decode(Giop.node("ReplyHeader_1_0"), body)

      assert decoded["request_id"] == @request_id
      # reply_status enum decodes to its ordinal; NO_EXCEPTION == 0
      assert decoded["reply_status"] == 0
      # the offset must land exactly where the return value begins
      assert {"hello", _} = CDR.dec_string(body, off)
    end
  end

  describe "GIOP 1.1 headers" do
    @object_key "Tango/sys/tg_test/1"
    @operation "command_inout"
    @request_id 7

    test "RequestHeader_1_1 is byte-identical to the live 1.0 prefix (reserved == padding)" do
      # GIOP 1.1 inserts octet reserved[3] after response_expected — exactly where
      # the 1.0 layout's 3 bytes of alignment padding before object_key sit. With
      # reserved = {0,0,0} the two layouts coincide, so Tango.GIOP's 1.0 prefix is
      # a real byte-truth oracle for the 1.1 header.
      full = Tango.GIOP.encode_request(@request_id, @object_key, @operation, <<>>)
      <<_::binary-size(@msg_header), oracle::binary>> = full

      value = %{
        "service_context" => [],
        "request_id" => @request_id,
        "response_expected" => true,
        "reserved" => [0, 0, 0],
        "object_key" => @object_key,
        "operation" => @operation,
        "requesting_principal" => ""
      }

      assert Interp.encode(Giop.node("RequestHeader_1_1"), value) == oracle
    end

    test "RequestHeader_1_1 round-trips" do
      ir = Giop.node("RequestHeader_1_1")

      value = %{
        "service_context" => [],
        "request_id" => 11,
        "response_expected" => true,
        "reserved" => [0, 0, 0],
        "object_key" => "a/b/c",
        "operation" => "ping",
        "requesting_principal" => ""
      }

      {decoded, off} = Interp.decode(ir, Interp.encode(ir, value))
      assert decoded == value
      assert off == byte_size(Interp.encode(ir, value))
    end
  end

  describe "GIOP 1.2 headers (no local oracle — Tango.GIOP speaks 1.0; round-trip + W1 later)" do
    test "RequestHeader_1_2 round-trips (reordered fields + TargetAddress union + 8-align body)" do
      ir = Giop.node("RequestHeader_1_2")

      value = %{
        "request_id" => 7,
        # response_flags: 3 == response expected (orber convention)
        "response_flags" => 3,
        "reserved" => [0, 0, 0],
        "target" => {"KeyAddr", "Tango/sys/tg_test/1"},
        "operation" => "command_inout",
        "service_context" => []
      }

      bytes = Interp.encode(ir, value)
      {decoded, off} = Interp.decode(ir, bytes)
      assert decoded == value
      assert off == byte_size(bytes)
    end

    test "ReplyHeader_1_2 round-trips (status enum gains LOCATION_FORWARD_PERM/NEEDS_ADDRESSING_MODE)" do
      ir = Giop.node("ReplyHeader_1_2")

      value = %{
        "request_id" => 42,
        # enums decode to their ordinal; NEEDS_ADDRESSING_MODE == 5 (1.2-only)
        "reply_status" => 5,
        "service_context" => [%{"context_id" => 1, "context_data" => <<7, 7>>}]
      }

      bytes = Interp.encode(ir, value)
      {decoded, off} = Interp.decode(ir, bytes)
      assert decoded == value
      assert off == byte_size(bytes)
    end

    test "body_alignment records the one procedural 1.2 rule" do
      assert Giop.body_alignment({1, 2}) == 8
      assert Giop.body_alignment({1, 1}) == nil
      assert Giop.body_alignment({1, 0}) == nil
    end
  end

  describe "ServiceContext struct works even where the oracle never emits it" do
    test "RequestHeader with a non-empty service context round-trips" do
      ir = Giop.node("RequestHeader_1_0")

      value = %{
        "service_context" => [
          %{"context_id" => 1, "context_data" => <<10, 20>>},
          %{"context_id" => 31, "context_data" => <<>>}
        ],
        "request_id" => 99,
        "response_expected" => false,
        "object_key" => "a/b/c",
        "operation" => "ping",
        "requesting_principal" => ""
      }

      bytes = Interp.encode(ir, value)
      {decoded, off} = Interp.decode(ir, bytes)

      assert decoded == value
      assert off == byte_size(bytes)
    end
  end
end
