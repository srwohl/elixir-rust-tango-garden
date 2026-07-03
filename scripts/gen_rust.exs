# Emit the Rust CORBA-CDR codec (Profile A, unbounded) from the committed IR
# goldens, plus the cross-language differential fixtures.
#
#   * rust/tango-types/src/generated.rs  — types + Cdr impls + roundtrip dispatch
#       (Tango.Codegen.Rust, derived purely from ir/*.ir.json)
#   * rust/fixtures/fixtures.json        — [{name, hex}] golden bytes produced by
#       Tango.CDR.Interp (the omniORB-validated oracle) over a canonical sample
#       of each covered type; the Rust differential test decode∘encodes these.
#
# Run from tango_ex/:  scripts/mix.sh run ../scripts/gen_rust.exs

defmodule GenRust do
  alias Tango.CDR.Interp

  # ---- canonical sample synthesis (mirrors interp_roundtrip_test) --------
  def sample(%{"kind" => "alias", "aliased" => inner}), do: sample(inner)
  def sample(%{"kind" => "primitive", "name" => n}), do: sample_primitive(n)
  def sample(%{"kind" => k}) when k in ["string", "wstring"], do: "x"
  def sample(%{"kind" => "enum", "members" => [%{"value" => v} | _]}), do: v

  def sample(%{"kind" => "sequence", "element" => %{"kind" => "primitive", "name" => "octet"}}),
    do: <<1, 2, 3>>

  # A recursive sequence (`DevVarPipeDataEltArray`'s self-embed) samples empty:
  # `sample/1` has no base case for `recursive_ref` itself, and a leaf pipe
  # element with no nested blob is the realistic shape anyway. `Interp.encode`
  # never dispatches on the element type for a zero-length sequence, so this
  # also sidesteps `recursive_ref` being unimplemented in the interpreter.
  def sample(%{"kind" => "sequence", "element" => %{"kind" => "recursive_ref"}}), do: []

  def sample(%{"kind" => "sequence", "element" => el}), do: [sample(el), sample(el)]

  def sample(%{"kind" => "array", "element" => el, "length" => len}),
    do: for(_ <- 1..len//1, do: sample(el))

  def sample(%{"kind" => k, "fields" => fields}) when k in ["struct", "exception"],
    do: Map.new(fields, fn %{"name" => n, "type" => t} -> {n, sample(t)} end)

  def sample(%{"kind" => "union", "cases" => [c | _]}), do: {c["label"], sample(c["type"])}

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

  def fixture(ir) do
    Base.encode16(Interp.encode(ir, sample(ir)), case: :lower)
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
types_dir = Path.join([root, "rust", "tango-types", "src"])
server_api_dir = Path.join([root, "rust", "tango-server-api", "src"])
giop_dir = Path.join([root, "rust", "tango-giop", "src"])
fixtures_dir = Path.join([root, "rust", "fixtures"])
File.mkdir_p!(types_dir)
File.mkdir_p!(server_api_dir)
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
File.write!(Path.join(server_api_dir, "server.rs"), server_source)
File.write!(Path.join(types_dir, "canonical.rs"), canonical_source)
File.write!(Path.join(server_api_dir, "facade.rs"), facade_source)
File.write!(Path.join(giop_dir, "giop.rs"), giop_source)

ir_by_name = Map.new(goldens)

fixtures =
  (covered
   |> Enum.map(fn name -> %{"name" => name, "hex" => GenRust.fixture(ir_by_name[name])} end)) ++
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

IO.puts("""
emitted rust/tango-types/src/generated.rs + rust/fixtures/fixtures.json
  covered: #{length(covered)}  skipped (objref): #{length(skipped)}
  skipped: #{inspect(skipped)}
emitted rust/tango-giop/src/giop.rs + rust/fixtures/giop_fixtures.json
  giop headers: #{length(giop_covered)}  messages: #{length(giop_messages)}
""")
