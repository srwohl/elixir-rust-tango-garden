defmodule Tango.Wire.TnpConformanceTest do
  use ExUnit.Case, async: false

  alias Tango.{DeviceProxy, Server}
  alias Tango.Transport.Quic
  alias Tango.Wire.Tnp.Codec

  @compile {:no_warn_undefined, :quicer}

  @ip {127, 0, 0, 1}
  @device "sys/quic/1"
  @server "QuicDemo/1"

  # Test oracles use literal lengths, tags and CDR layout, not Tango.CDR or the TNP encoder.
  @hello_entries <<13::16, "negotiation=1", 9::16, "version=1", 12::16, "encoding=cdr", 17::16,
                   "byte_order=little">>
  @hello <<69::32, 1, 0::24, 0::32, 4::16, @hello_entries::binary>>
  @open <<29::32, 3, 0::24, 1::32, 1::16, 17::16, "device=sys/quic/1">>
  @opened <<29::32, 4, 0::24, 1::32, 1::16, 17::16, "device=sys/quic/1">>
  @bad_hello <<30::32, 7, 0::24, 0::32, 1::16, 18::16, "reason=Unsupported">>
  @early_open <<28::32, 7, 0::24, 1::32, 1::16, 16::16, "reason=Malformed">>

  # The same independent ping vector as spec/vectors/request-ping-quic-lab.json.
  @ping <<40::32, 5, 0::24, 2::32, 11::little-32, "sys/quic/1", 0, 0, 5::little-32, "ping", 0,
          0::24, 0::little-32>>
  @pong <<8::32, 6, 0::24, 2::32>>

  @name_id 0x0102_0304
  @get_name <<44::32, 5, 0::24, @name_id::32, 11::little-32, "sys/quic/1", 0, 0, 10::little-32,
              "_get_name", 0, 0::16, 0::little-32>>
  @name_reply <<23::32, 6, 0::24, @name_id::32, 11::little-32, "sys/quic/1", 0>>
  @get_status <<44::32, 5, 0::24, 3::32, 11::little-32, "sys/quic/1", 0, 0, 12::little-32,
                "_get_status", 0, 0::little-32>>

  @increment_id 0x1122_3344
  @increment <<68::32, 5, 0::24, @increment_id::32, 11::little-32, "sys/quic/1", 0, 0,
               14::little-32, "command_inout", 0, 0::16, 0::little-32, 10::little-32, "Increment",
               0, 0::16, 0::little-32>>

  # tk_alias (21), 80-byte CDR encapsulation. The alias wraps tk_sequence (19),
  # whose 12-byte encapsulation specifies tk_long (3), unbounded (0).
  # Then the Any value is a sequence of one signed long; -41 is D7 FF FF FF.
  @increment_any <<21::little-32, 80::little-32, 1, 0::24, 30::little-32,
                   "IDL:Tango/DevVarLongArray:1.0", 0, 0::16, 16::little-32, "DevVarLongArray", 0,
                   19::little-32, 12::little-32, 1, 0::24, 3::little-32, 0::little-32,
                   1::little-32, 0xD7, 0xFF, 0xFF, 0xFF>>
  @increment_reply <<104::32, 6, 0::24, @increment_id::32, @increment_any::binary>>
  @bad_phase <<28::32, 7, 0::24, @increment_id::32, 1::16, 16::16, "reason=Malformed">>
  @bad_type <<30::32, 7, 0::24, @increment_id::32, 1::16, 18::16, "reason=Unsupported">>

  defmodule Counter do
    use Tango.Device

    @impl true
    def init(opts), do: %{name: Keyword.fetch!(opts, :name), count: -42}

    @impl true
    def name(state), do: state.name

    @impl true
    def dev_state(_state), do: :ON

    @impl true
    def status(_state), do: :binary.copy("s", 65_523)

    @impl true
    def attributes(_state), do: [%{name: "count", data_type: :dev_long, data_format: :SCALAR}]

    @impl true
    def read_attribute("count", state), do: {:ok, state.count}

    @impl true
    def commands(_state), do: [%{cmd_name: "Increment", in_type: 0, out_type: 11}]

    @impl true
    def command_inout("Increment", nil, state) do
      count = state.count + 1
      {:ok, {:dev_var_long_array, [count]}, %{state | count: count}}
    end
  end

  test "the ping and signed command vectors agree with the standalone codec" do
    <<_::96, ping_payload::binary>> = @ping
    <<_::96, increment_payload::binary>> = @increment

    assert Codec.encode_request(@device, "ping") == ping_payload
    assert {:ok, @device, "ping"} = Codec.decode_core_request(ping_payload)

    assert {:ok, @device, {:command_inout, "Increment"}} =
             Codec.decode_core_request(increment_payload)

    assert Codec.encode_reply({:dev_var_long_array, [-41]}) == @increment_any
    assert {:ok, pong} = Codec.encode_frame(:reply, 2, Codec.encode_reply(:empty))
    assert IO.iodata_to_binary(pong) == @pong
  end

  describe "over a real QUIC connection" do
    @describetag :quic
    @describetag :tmp_dir

    setup %{tmp_dir: dir} do
      credentials = credentials(dir, "server")

      server =
        start_supervised!(
          {Server,
           device: Counter,
           device_args: [name: @device],
           object_key: "private-object-key",
           server: @server,
           quic: [cert: credentials.cert, key: credentials.key, port: 0]}
        )

      %{server: server, port: Server.quic_port(server), ca: credentials.ca}
    end

    test "reassembles split writes and accepts multiple frames in one write", %{
      port: port,
      ca: ca
    } do
      assert :ok =
               Quic.connect(port, ca, fn stream ->
                 assert {:ok, 0} = :quicer.get_stream_id(stream)
                 <<first::binary-size(2), second::binary-size(11), last::binary>> = @hello
                 for chunk <- [first, second, last], do: assert(Quic.send(stream, chunk) == :ok)
                 assert_welcome(stream)

                 assert :ok = Quic.send(stream, [@open, @ping, @get_name])
                 assert_exact(stream, @opened)
                 assert_exact(stream, @pong)
                 assert_exact(stream, @name_reply)
                 :ok
               end)
    end

    test "incompatible HELLO receives a zero-id FAULT and does not advance the session", %{
      port: port,
      ca: ca
    } do
      assert :ok =
               Quic.connect(port, ca, fn stream ->
                 wrong_hello = :binary.replace(@hello, "version=1", "version=2")
                 assert :ok = Quic.send(stream, [wrong_hello, @open])
                 assert_exact(stream, @bad_hello)
                 assert_exact(stream, @early_open)
                 negotiate(stream)
                 assert :ok = Quic.send(stream, @open)
                 assert_exact(stream, @opened)
               end)
    end

    test "reads and writes maximum-size frames across the stream flow window", %{
      port: port,
      ca: ca
    } do
      # L=65536 includes the 8-byte envelope after the length prefix. The
      # complete frame is larger than a 65536-byte stream flow-control window.
      hello = [
        <<65_536::32, 1, 0::24, 0::32, 5::16, @hello_entries::binary, 65_465::16, "future=">>,
        :binary.copy("x", 65_458)
      ]

      assert :ok =
               Quic.connect(port, ca, fn stream ->
                 assert :ok = Quic.send(stream, hello)
                 assert_welcome(stream)
                 assert :ok = Quic.send(stream, [@open, @get_status])
                 assert_exact(stream, @opened)

                 # A CDR string adds a 4-byte length and a NUL to its 65,523 bytes.
                 text = :binary.copy("s", 65_523)

                 assert_exact(
                   stream,
                   <<65_536::32, 6, 0::24, 3::32, 65_524::little-32, text::binary, 0>>
                 )
               end)
    end

    test "rejects bad phase and TypeCode without mutation, then returns the exact signed Any", %{
      server: server,
      port: port,
      ca: ca
    } do
      assert {:ok, iiop} = DeviceProxy.new_from_ior(Server.ior(server))
      assert {:ok, -42} = DeviceProxy.read_attribute(iiop, "count")

      assert :ok =
               Quic.connect(port, ca, fn stream ->
                 negotiate(stream)
                 assert :ok = Quic.send(stream, @increment)
                 assert_exact(stream, @bad_phase)
                 assert :ok = Quic.send(stream, @open)
                 assert_exact(stream, @opened)

                 <<prefix::binary-size(68), 0::32>> = @increment
                 assert :ok = Quic.send(stream, [prefix, <<3::little-32>>])
                 assert_exact(stream, @bad_type)
                 assert {:ok, -42} = DeviceProxy.read_attribute(iiop, "count")

                 assert :ok = Quic.send(stream, @increment)
                 assert_exact(stream, @increment_reply)
                 :ok
               end)

      assert {:ok, -41} = DeviceProxy.read_attribute(iiop, "count")
    end

    test "closes on framing errors without scanning for another frame", %{port: port, ca: ca} do
      for bad_frame <- [<<7::32>>, <<65_537::32>>, <<8::32, 5, 1, 0::16, 2::32>>] do
        assert :ok =
                 Quic.connect(port, ca, fn stream ->
                   assert :ok = Quic.send(stream, [bad_frame, @hello])
                   assert_stream_closed(stream)
                 end)
      end

      # A valid prefix with a short body must also close when the client sends FIN.
      assert :ok =
               Quic.connect(port, ca, fn stream ->
                 assert :ok = Quic.send(stream, binary_part(@hello, 0, 12))
                 assert :ok = :quicer.async_shutdown_stream(stream)
                 assert_stream_closed(stream)
               end)

      assert :ok = Quic.connect(port, ca, &negotiate/1)
    end

    test "refuses an untrusted CA before opening an application stream", %{
      port: port,
      ca: ca,
      tmp_dir: dir
    } do
      unrelated = credentials(dir, "unrelated")

      assert {:error, _} =
               Quic.connect(port, unrelated.ca, fn _ -> flunk("unverified stream opened") end)

      assert :ok = Quic.connect(port, ca, &negotiate/1)
    end

    test "rejects an ALPN other than tnp/1 during the QUIC handshake", %{port: port, ca: ca} do
      assert {:ok, conn} =
               :quicer.async_connect(@ip, port, %{
                 alpn: [~c"not-tnp"],
                 verify: :verify_peer,
                 cacertfile: String.to_charlist(ca),
                 handshake_idle_timeout_ms: 3_000
               })

      assert_receive {:quic, :transport_shutdown, ^conn, %{status: :alpn_neg_failure}}, 3_000
      assert_receive {:quic, :closed, ^conn, _}, 3_000
    end
  end

  defp negotiate(stream) do
    assert :ok = Quic.send(stream, @hello)
    assert_welcome(stream)
  end

  defp assert_welcome(stream) do
    # WELCOME is a record whose entry order is unspecified and PID is dynamic.
    assert {:ok, <<length::32, 2, 0::24, 0::32>>} = Quic.recv(stream, 12)
    assert length in 9..512
    assert {:ok, <<7::16, entries::binary>>} = Quic.recv(stream, length - 8)

    assert record_entries(entries, 7) == %{
             "negotiation" => "1",
             "version" => "1",
             "encoding" => "cdr",
             "byte_order" => "little",
             "server" => @server,
             "max_frame" => "65536",
             "pid" => System.pid()
           }

    :ok
  end

  defp record_entries(<<>>, 0), do: %{}

  defp record_entries(<<n::16, entry::binary-size(n), rest::binary>>, count) when count > 0 do
    [key, value] = :binary.split(entry, "=")
    Map.put(record_entries(rest, count - 1), key, value)
  end

  defp assert_exact(stream, <<length::binary-size(4), body::binary>>) do
    assert {:ok, ^length} = Quic.recv(stream, 4)
    assert {:ok, received} = Quic.recv(stream, byte_size(body))
    assert received == body
    :ok
  end

  defp assert_stream_closed(stream) do
    assert {:error, reason} = Quic.recv(stream, 1)
    assert reason in [:closed, :peer_send_aborted]
    :ok
  end

  defp credentials(dir, prefix) do
    san = {:Extension, {2, 5, 29, 17}, false, [{:iPAddress, Tuple.to_list(@ip)}]}
    opts = [key: {:namedCurve, {1, 2, 840, 10_045, 3, 1, 7}}, digest: :sha256]
    data = :public_key.pkix_test_data(%{root: opts, peer: [{:extensions, [san]} | opts]})
    {key_type, der} = Keyword.fetch!(data, :key)

    %{
      cert: pem(dir, prefix <> "-cert", [{:Certificate, data[:cert], :not_encrypted}]),
      key: pem(dir, prefix <> "-key", [{key_type, der, :not_encrypted}]),
      ca: pem(dir, prefix <> "-ca", Enum.map(data[:cacerts], &{:Certificate, &1, :not_encrypted}))
    }
  end

  defp pem(dir, name, entries) do
    path = Path.join(dir, name <> ".pem")
    File.write!(path, :public_key.pem_encode(entries))
    File.chmod!(path, 0o600)
    path
  end
end
