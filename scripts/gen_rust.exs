# Historical emitter for the Rust CORBA-CDR codec and differential fixtures.
# This is not a release build step. Run only on a historical checkout or in a
# scratch output directory: these templates predate changes in the Rust runtime.
#
#   * rust/tango-types/src/generated.rs  — types + Cdr impls + roundtrip dispatch
#       (Tango.Codegen.Rust, derived purely from ir/*.ir.json)
#   * fixtures/fixtures.json            — [{name, hex}] golden bytes produced by
#       Tango.CDR.Interp (the omniORB-validated oracle) over a canonical sample
#       of each covered type, for the historical differential tests.
#
# Run from tango_ex/:  scripts/mix.sh run ../scripts/gen_rust.exs

defmodule GenRust do
  alias Tango.CDR.Interp

  # ---- canonical sample synthesis (mirrors interp_roundtrip_test) --------
  #
  # `refs`/`seen` give `recursive_ref` a real, finite value instead of an
  # always-empty stand-in: `refs` is a `%{name => ir_node}` map for exactly
  # the names this golden's tree references (`recursive_ref_names/1`,
  # resolved via `Tango.IR.from_module/1` — cross-document for e.g.
  # `DevPipeBlob` -> `DevPipeDataElt`, or self for `DevPipeDataElt`'s own
  # `inner_blob`), and `seen` is the set of names already expanded on this
  # path, so a name's second occurrence terminates with `[]` instead of
  # recursing forever. One real nested level is exactly what the Rust
  # differential fixture needs to prove the codec's recursive-decode path,
  # not just its shape-matches-at-zero-depth path.
  def sample(node, refs \\ %{}, seen \\ MapSet.new())
  def sample(%{"kind" => "alias", "aliased" => inner}, refs, seen), do: sample(inner, refs, seen)
  def sample(%{"kind" => "primitive", "name" => n}, _refs, _seen), do: sample_primitive(n)
  def sample(%{"kind" => k}, _refs, _seen) when k in ["string", "wstring"], do: "x"
  def sample(%{"kind" => "enum", "members" => [%{"value" => v} | _]}, _refs, _seen), do: v

  def sample(
        %{"kind" => "sequence", "element" => %{"kind" => "primitive", "name" => "octet"}},
        _refs,
        _seen
      ),
      do: <<1, 2, 3>>

  def sample(%{"kind" => "sequence", "element" => %{"kind" => "recursive_ref", "name" => name}}, refs, seen) do
    if MapSet.member?(seen, name) do
      []
    else
      [sample(Map.fetch!(refs, name), refs, MapSet.put(seen, name))]
    end
  end

  def sample(%{"kind" => "sequence", "element" => el}, refs, seen),
    do: [sample(el, refs, seen), sample(el, refs, seen)]

  def sample(%{"kind" => "array", "element" => el, "length" => len}, refs, seen),
    do: for(_ <- 1..len//1, do: sample(el, refs, seen))

  def sample(%{"kind" => k, "fields" => fields}, refs, seen) when k in ["struct", "exception"],
    do: Map.new(fields, fn %{"name" => n, "type" => t} -> {n, sample(t, refs, seen)} end)

  def sample(%{"kind" => "union", "cases" => [c | _]}, refs, seen),
    do: {c["label"], sample(c["type"], refs, seen)}

  # Every `recursive_ref` name a golden's tree points at (deduplicated) — see
  # `sample/3`'s doc.
  def recursive_ref_names(%{"kind" => "recursive_ref", "name" => n}), do: [n]
  def recursive_ref_names(%{} = node), do: node |> Map.values() |> Enum.flat_map(&recursive_ref_names/1)
  def recursive_ref_names(list) when is_list(list), do: Enum.flat_map(list, &recursive_ref_names/1)
  def recursive_ref_names(_), do: []

  # Resolved from `ir_by_name` — the same committed `ir/*.ir.json` goldens
  # this script already loaded — rather than `Tango.IR.from_module/1`: this
  # script's whole point is running off the committed JSON without the
  # ic-typecode `.beam`s on the code path (unlike the test suite, which has
  # them via `test_helper.exs` and can call `from_module/1` directly).
  def refs_for(ir, ir_by_name),
    do: ir |> recursive_ref_names() |> Enum.uniq() |> Map.new(&{&1, Map.fetch!(ir_by_name, &1)})

  defp sample_primitive("boolean"), do: true
  defp sample_primitive("octet"), do: 7
  defp sample_primitive("short"), do: -3
  defp sample_primitive("ushort"), do: 3
  defp sample_primitive("long"), do: -123_456
  defp sample_primitive("ulong"), do: 123_456
  defp sample_primitive("longlong"), do: -1_234_567_890
  defp sample_primitive("ulonglong"), do: 1_234_567_890
  defp sample_primitive("float"), do: 1.5
  defp sample_primitive("double"), do: 2.5
  defp sample_primitive("void"), do: nil
  # `any` inside a golden: one representative carrier (exercised exhaustively by
  # the dedicated per-variant `any/<tag>` fixtures below).
  defp sample_primitive("any"), do: {:dev_long, -123_456}

  def fixture(ir, ir_by_name \\ %{}) do
    refs = refs_for(ir, ir_by_name)
    Base.encode16(Interp.encode(ir, sample(ir, refs), <<>>, refs), case: :lower)
  end

  # ---- CORBA Any: one fixture per closed carrier ------------------------
  # The hex of `enc_any/2` over a representative value of each tag. The Rust
  # `TangoAny` decode∘encode of these must reproduce them byte-identically.
  def any_fixtures do
    for tag <- Tango.CDR.any_tags() do
      bytes = Tango.CDR.enc_any(<<>>, any_sample(tag))
      %{"name" => Tango.Codegen.Rust.any_fixture_name(tag), "hex" => Base.encode16(bytes, case: :lower)}
    end
  end

  defp any_sample(:dev_void), do: :dev_void
  defp any_sample(:dev_boolean), do: {:dev_boolean, true}
  defp any_sample(:dev_short), do: {:dev_short, -3}
  defp any_sample(:dev_long), do: {:dev_long, -123_456}
  defp any_sample(:dev_float), do: {:dev_float, 1.5}
  defp any_sample(:dev_double), do: {:dev_double, 2.5}
  defp any_sample(:dev_ushort), do: {:dev_ushort, 3}
  defp any_sample(:dev_ulong), do: {:dev_ulong, 123_456}
  defp any_sample(:dev_uchar), do: {:dev_uchar, 7}
  defp any_sample(:dev_long64), do: {:dev_long64, -1_234_567_890}
  defp any_sample(:dev_ulong64), do: {:dev_ulong64, 1_234_567_890}
  defp any_sample(:dev_string), do: {:dev_string, "x"}
  defp any_sample(:dev_state), do: {:dev_state, 5}
  defp any_sample(:dev_encoded), do: {:dev_encoded, %{encoded_format: "fmt", encoded_data: <<1, 2, 3>>}}
  defp any_sample(:dev_var_string_array), do: {:dev_var_string_array, ["a", "b"]}
  defp any_sample(:dev_var_short_array), do: {:dev_var_short_array, [-3, 3]}
  defp any_sample(:dev_var_long_array), do: {:dev_var_long_array, [-1, 2]}
  defp any_sample(:dev_var_ushort_array), do: {:dev_var_ushort_array, [3, 4]}
  defp any_sample(:dev_var_ulong_array), do: {:dev_var_ulong_array, [1, 2]}
  defp any_sample(:dev_var_long64_array), do: {:dev_var_long64_array, [-1, 2]}
  defp any_sample(:dev_var_ulong64_array), do: {:dev_var_ulong64_array, [1, 2]}
  defp any_sample(:dev_var_float_array), do: {:dev_var_float_array, [1.5, 2.5]}
  defp any_sample(:dev_var_boolean_array), do: {:dev_var_boolean_array, [true, false]}
  defp any_sample(:dev_var_double_array), do: {:dev_var_double_array, [1.5, 2.5]}
  defp any_sample(:dev_var_char_array), do: {:dev_var_char_array, <<1, 2, 3>>}

  defp any_sample(:dev_var_long_string_array),
    do: {:dev_var_long_string_array, %{lvalue: [1, 2], svalue: ["a", "b"]}}

  defp any_sample(:dev_var_double_string_array),
    do: {:dev_var_double_string_array, %{dvalue: [1.5, 2.5], svalue: ["a", "b"]}}
end

root = Path.expand("..", __DIR__)
output = Path.expand(System.get_env("TANGO_RUST_GEN_OUT") || Path.join(root, "tmp/rust-codegen"))
types_dir = Path.join([output, "rust", "tango-types", "src"])
idl_dir = Path.join([output, "rust", "tango-server", "src", "idl"])
giop_dir = Path.join([output, "rust", "tango-giop", "src"])
fixtures_dir = Path.join(output, "fixtures")
File.mkdir_p!(types_dir)
File.mkdir_p!(idl_dir)
File.mkdir_p!(giop_dir)
File.mkdir_p!(fixtures_dir)

# Type goldens only (skip interface IR).
goldens =
  Path.wildcard(Path.join([root, "ir", "*.ir.json"]))
  |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
  |> Enum.map(fn path ->
    name = Path.basename(path, ".ir.json")
    {name, Jason.decode!(File.read!(path))}
  end)

# Interface (operation) IR — drives the runtime-agnostic server skeleton, and
# contributes the op arg/return types the trait references (e.g. DevSource,
# which has no standalone data-type golden) to the codec module.
interfaces =
  Path.wildcard(Path.join([root, "ir", "*.iface.ir.json"]))
  |> Enum.map(fn path ->
    name = Path.basename(path, ".iface.ir.json")
    {name, Jason.decode!(File.read!(path))}
  end)

%{source: server_source, type_nodes: op_types} = Tango.Codegen.RustServer.generate(interfaces)

%{source: source, covered: covered, skipped: skipped} =
  Tango.Codegen.Rust.generate(goldens, op_types)

# Canonical model + typed projections, from the authored semantic maps.
semantic_maps =
  Path.wildcard(Path.join([root, "semantic", "*.map.json"]))
  |> Enum.sort()
  |> Enum.map(&Jason.decode!(File.read!(&1)))

%{source: canonical_source} = Tango.Codegen.RustCanonical.generate(semantic_maps)
%{source: facade_source} = Tango.Codegen.RustFacade.generate(semantic_maps, interfaces)

# GIOP/IIOP message framing — the hand-authored GIOP IR projected to Rust, plus
# the procedural 12-byte message header + versioned request/reply framing.
giop_nodes =
  Path.wildcard(Path.join([root, "ir", "giop", "*.ir.json"]))
  |> Enum.map(fn path ->
    name = Path.basename(path, ".ir.json")
    {name, Jason.decode!(File.read!(path))}
  end)

%{source: giop_source, covered: giop_covered} = Tango.Codegen.RustGiop.generate(giop_nodes)

File.write!(Path.join(types_dir, "generated.rs"), source)
File.write!(Path.join(idl_dir, "server.rs"), server_source)
File.write!(Path.join(types_dir, "canonical.rs"), canonical_source)
File.write!(Path.join(idl_dir, "facade.rs"), facade_source)
File.write!(Path.join(giop_dir, "giop.rs"), giop_source)

ir_by_name = Map.new(goldens)

fixtures =
  (covered
   |> Enum.map(fn name -> %{"name" => name, "hex" => GenRust.fixture(ir_by_name[name], ir_by_name)} end)) ++
    GenRust.any_fixtures()

File.write!(Path.join(fixtures_dir, "fixtures.json"), Jason.encode!(fixtures, pretty: true))

# GIOP differential fixtures: header goldens (oracle = Tango.CDR.Interp over the
# same IR) + full-message goldens (oracle = the live-cppTango-proven Tango.GIOP,
# GIOP 1.0). The Rust framing decode∘encodes the headers and reproduces the whole
# message byte-identically.
giop_object_key = "Tango/sys/tg_test/1"

giop_messages = [
  %{
    "name" => "request/command_inout_1_0",
    "hex" =>
      Base.encode16(Tango.GIOP.encode_request(7, giop_object_key, "command_inout", <<>>),
        case: :lower
      )
  },
  %{
    "name" => "reply/ok_empty_1_0",
    "hex" => Base.encode16(Tango.GIOP.encode_reply(42, :ok, & &1), case: :lower)
  },
  %{
    "name" => "reply/ok_double_1_0",
    "hex" =>
      Base.encode16(
        Tango.GIOP.encode_reply(42, :ok, fn acc -> Tango.CDR.enc_double(acc, 2.5) end),
        case: :lower
      )
  }
]

giop_fixtures = %{
  "headers" =>
    Enum.map(giop_nodes, fn {name, ir} -> %{"name" => name, "hex" => GenRust.fixture(ir)} end),
  "messages" => giop_messages
}

File.write!(Path.join(fixtures_dir, "giop_fixtures.json"), Jason.encode!(giop_fixtures, pretty: true))

# ZMQ event wire fixtures: golden frames from `Tango.Event` (the
# omniORB/cppTango-proven encoder, docs/04's corpus) for `tango-zmq-events`'s
# wire.rs decode tests — in particular the DEC0DEC0-padding/alignment path
# (docs/18-client-runtime.md, C6), exercised with an 8-byte-aligned
# (`double_scalar`/`double_spectrum`) and a 4-byte-aligned (`long_scalar`)
# attribute type, plus an error event and a bare heartbeat.
hex16 = &Base.encode16(&1, case: :lower)

zmq_double_scalar = %{
  value: {:ATT_DOUBLE, [123_456.789012345]},
  quality: :ATTR_VALID,
  data_format: :SCALAR,
  data_type: 5,
  time: %{tv_sec: 1_700_000_000, tv_usec: 123_456, tv_nsec: 0},
  name: "double_scalar",
  r_dim: %{dim_x: 1, dim_y: 0},
  w_dim: %{dim_x: 0, dim_y: 0},
  err_list: []
}

zmq_long_scalar = %{
  value: {:ATT_LONG, [42]},
  quality: :ATTR_VALID,
  data_format: :SCALAR,
  data_type: 3,
  time: %{tv_sec: 1_700_000_001, tv_usec: 0, tv_nsec: 0},
  name: "long_scalar",
  r_dim: %{dim_x: 1, dim_y: 0},
  w_dim: %{dim_x: 0, dim_y: 0},
  err_list: []
}

zmq_double_spectrum = %{
  value: {:ATT_DOUBLE, [1.5, 2.5, 3.5, 4.5]},
  quality: :ATTR_VALID,
  data_format: :SPECTRUM,
  data_type: 5,
  time: %{tv_sec: 1_700_000_002, tv_usec: 0, tv_nsec: 0},
  name: "double_spectrum",
  r_dim: %{dim_x: 4, dim_y: 0},
  w_dim: %{dim_x: 0, dim_y: 0},
  err_list: []
}

zmq_err =
  Tango.DevFailed.new([
    %Tango.DevError{
      reason: "API_AttrNotFound",
      desc: "no such attribute",
      origin: "test",
      severity: :ERR
    }
  ])

zmq_event_fixture = fn name, topic, [_topic, endian, call, data] ->
  %{"name" => name, "topic" => topic, "endian" => hex16.(endian), "call" => hex16.(call), "data" => hex16.(data)}
end

zmq_event_fixtures = [
  zmq_event_fixture.(
    "double_scalar_change",
    "test/dev/1/double_scalar.idl5_change",
    Tango.Event.encode_event("test/dev/1/double_scalar.idl5_change", 7, zmq_double_scalar)
  ),
  zmq_event_fixture.(
    "long_scalar_change",
    "test/dev/1/long_scalar.idl5_change",
    Tango.Event.encode_event("test/dev/1/long_scalar.idl5_change", 1, zmq_long_scalar)
  ),
  zmq_event_fixture.(
    "double_spectrum_change",
    "test/dev/1/double_spectrum.idl5_change",
    Tango.Event.encode_event("test/dev/1/double_spectrum.idl5_change", 3, zmq_double_spectrum)
  ),
  zmq_event_fixture.(
    "error_event",
    "test/dev/1/double_scalar.idl5_change",
    Tango.Event.encode_error_event("test/dev/1/double_scalar.idl5_change", 9, zmq_err)
  )
]

zmq_heartbeat_fixture =
  case Tango.Event.encode_heartbeat("test/dev/1.heartbeat") do
    [topic, endian, call] ->
      %{
        "name" => "heartbeat",
        "topic" => topic,
        "endian" => hex16.(endian),
        "call" => hex16.(call),
        "data" => nil
      }
  end

File.write!(
  Path.join(fixtures_dir, "zmq_event_fixtures.json"),
  Jason.encode!(zmq_event_fixtures ++ [zmq_heartbeat_fixture], pretty: true)
)

IO.puts("""
output: #{output}
emitted rust/tango-types/src/generated.rs + fixtures/fixtures.json
  covered: #{length(covered)}  skipped (objref): #{length(skipped)}
  skipped: #{inspect(skipped)}
emitted rust/tango-giop/src/giop.rs + fixtures/giop_fixtures.json
  giop headers: #{length(giop_covered)}  messages: #{length(giop_messages)}
emitted fixtures/zmq_event_fixtures.json
  zmq events: #{length(zmq_event_fixtures) + 1}
""")
