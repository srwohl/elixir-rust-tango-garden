defmodule Tango.CDR.InterpRoundtripTest do
  @moduledoc """
  Exhaustive structural coverage for the IR-driven codec.

  Two complementary proofs:

    1. **Round-trip identity over every type golden.** For each `ir/*.ir.json`
       type, synthesize a canonical sample value, `encode` it, `decode` it back,
       and assert the decoded value equals the sample. This exercises every node
       kind the corpus contains and proves `encode`/`decode` are exact inverses
       across the full 88-type surface — no hand-written oracle required.

    2. **Differential decode against `Tango.CDR`.** For the subset with a
       hand-written, omniORB-validated encoder, `Tango.CDR.enc_*` the bytes and
       assert `Interp.decode` recovers the expected logical value — anchoring the
       round-trip's self-consistency to the known-good wire format.

  A type whose shape includes an `objref` (a CORBA object reference — no
  value path in this codec) is skipped and counted, so coverage stays
  explicit rather than silent. `recursive_ref` is *not* skipped: the walk
  resolves it against `refs`, a `%{name => ir_node}` map built on the fly
  from exactly the names a given golden's tree references (see
  `recursive_ref_names/1`) — the same mechanism `Tango.CDR.Interp` itself
  uses (its moduledoc). `sample/2` bounds the value it synthesizes for a
  self/mutually-recursive type to one real nested level (`seen` — the set of
  names already expanded on this path — terminates a name's second
  occurrence with an empty sequence) specifically so the round-trip actually
  exercises a non-empty nested case instead of just an empty one that
  happens to type-check.
  """
  use ExUnit.Case, async: true

  alias Tango.CDR
  alias Tango.CDR.Interp

  @ir_dir Path.expand(Path.join([__DIR__, "..", "..", "..", "..", "ir"]))
  @unsupported ~w(objref)

  # ---- sample-value synthesis (matches the decode output shape) ----------
  defp sample(node, refs, seen \\ MapSet.new())
  defp sample(%{"kind" => "alias", "aliased" => inner}, refs, seen), do: sample(inner, refs, seen)
  defp sample(%{"kind" => "primitive", "name" => n}, _refs, _seen), do: sample_primitive(n)
  defp sample(%{"kind" => k}, _refs, _seen) when k in ["string", "wstring"], do: "x"
  # enums decode to their integer ordinal; use the first member's value.
  defp sample(%{"kind" => "enum", "members" => [%{"value" => v} | _]}, _refs, _seen), do: v
  # sequence<octet> round-trips as a binary (matches the codec).
  defp sample(
         %{"kind" => "sequence", "element" => %{"kind" => "primitive", "name" => "octet"}},
         _refs,
         _seen
       ),
       do: <<1, 2, 3>>

  # A sequence of a recursive reference: one real nested element the first
  # time this type name is seen on this path, empty once seen again — see
  # the moduledoc.
  defp sample(%{"kind" => "sequence", "element" => %{"kind" => "recursive_ref", "name" => name}}, refs, seen) do
    if MapSet.member?(seen, name) do
      []
    else
      [sample(Map.fetch!(refs, name), refs, MapSet.put(seen, name))]
    end
  end

  defp sample(%{"kind" => "sequence", "element" => el}, refs, seen),
    do: [sample(el, refs, seen), sample(el, refs, seen)]

  defp sample(%{"kind" => "array", "element" => el, "length" => len}, refs, seen),
    do: for(_ <- 1..len//1, do: sample(el, refs, seen))

  defp sample(%{"kind" => k, "fields" => fields}, refs, seen) when k in ["struct", "exception"],
    do: Map.new(fields, fn %{"name" => n, "type" => t} -> {n, sample(t, refs, seen)} end)

  # unions decode to {label, inner}; pick the first case.
  defp sample(%{"kind" => "union", "cases" => [c | _]}, refs, seen),
    do: {c["label"], sample(c["type"], refs, seen)}

  # Every `recursive_ref` name a golden's tree points at (deduplicated),
  # regardless of whether that name is itself embedded in this tree
  # (self-reference, e.g. `DevPipeDataElt`) or defined only in a sibling
  # golden (cross-document reference, e.g. `DevPipeBlob` -> `DevPipeDataElt`)
  # — either way, `Tango.IR.from_module/1` resolves it by name.
  defp recursive_ref_names(%{"kind" => "recursive_ref", "name" => n}), do: [n]
  defp recursive_ref_names(%{} = node), do: node |> Map.values() |> Enum.flat_map(&recursive_ref_names/1)
  defp recursive_ref_names(list) when is_list(list), do: Enum.flat_map(list, &recursive_ref_names/1)
  defp recursive_ref_names(_), do: []

  defp refs_for(ir),
    do: ir |> recursive_ref_names() |> Enum.uniq() |> Map.new(&{&1, Tango.IR.from_module(&1)})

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
  # a CORBA Any decodes to the {tag, value} shape enc_any consumes.
  defp sample_primitive("any"), do: {:dev_long, 7}

  # ---- detect node kinds the spike does not model ------------------------
  defp unsupported(%{"kind" => k}) when k in @unsupported, do: [k]
  defp unsupported(%{} = node), do: node |> Map.values() |> Enum.flat_map(&unsupported/1)
  defp unsupported(list) when is_list(list), do: Enum.flat_map(list, &unsupported/1)
  defp unsupported(_), do: []

  type_goldens =
    Path.wildcard(Path.join(@ir_dir, "*.ir.json"))
    |> Enum.reject(&String.ends_with?(&1, ".iface.ir.json"))
    |> Enum.map(&Path.basename(&1, ".ir.json"))

  describe "round-trip identity over every type golden" do
    for name <- type_goldens do
      test "#{name}: encode |> decode == sample" do
        ir = Tango.IR.from_module(unquote(name))

        case unsupported(ir) do
          [] ->
            refs = refs_for(ir)
            value = sample(ir, refs)
            bytes = Interp.encode(ir, value, <<>>, refs)
            {decoded, off} = Interp.decode(ir, bytes, 0, :little, refs)

            assert decoded == value
            assert off == byte_size(bytes), "decoder did not consume the whole buffer"

          kinds ->
            # Documented skip: spike does not model these node kinds yet.
            assert Enum.all?(kinds, &(&1 in @unsupported)),
                   "#{unquote(name)} skipped for unmodelled kinds: #{inspect(Enum.uniq(kinds))}"
        end
      end
    end

    test "coverage census" do
      {covered, skipped} =
        Enum.split_with(unquote(type_goldens), fn name ->
          name |> Tango.IR.from_module() |> unsupported() == []
        end)

      # Make the numbers visible in test output.
      IO.puts(
        "\n  [interp coverage] #{length(covered)}/#{length(unquote(type_goldens))} " <>
          "type goldens round-trip; #{length(skipped)} skipped (objref): " <>
          "#{inspect(Enum.sort(skipped))}"
      )

      assert length(covered) > 0
    end
  end

  describe "CORBA Any round-trips through the IR codec (every enc_any tag)" do
    @any_node %{"kind" => "primitive", "name" => "any"}

    any_values = [
      :dev_void,
      {:dev_boolean, true},
      {:dev_short, -3},
      {:dev_long, -123_456},
      {:dev_float, 1.5},
      {:dev_double, 2.5},
      {:dev_string, "hello"},
      {:dev_ushort, 3},
      {:dev_ulong, 123_456},
      {:dev_uchar, 200},
      {:dev_long64, -1_234_567_890},
      {:dev_ulong64, 1_234_567_890},
      {:dev_state, 6},
      {:dev_var_string_array, ["a", "bb"]},
      {:dev_var_short_array, [1, -2]},
      {:dev_var_long_array, [1, 2, 3]},
      {:dev_var_ushort_array, [4, 5]},
      {:dev_var_ulong_array, [6, 7]},
      {:dev_var_long64_array, [8, 9]},
      {:dev_var_ulong64_array, [10, 11]},
      {:dev_var_float_array, [1.5, 2.5]},
      {:dev_var_boolean_array, [true, false]},
      {:dev_var_double_array, [3.5, 4.5]},
      {:dev_var_char_array, <<1, 2, 3>>},
      {:dev_encoded, %{encoded_format: "raw", encoded_data: <<9, 8, 7>>}},
      {:dev_var_long_string_array, %{lvalue: [1, 2], svalue: ["x", "y"]}},
      {:dev_var_double_string_array, %{dvalue: [1.5], svalue: ["z"]}}
    ]

    for value <- any_values do
      tag = if is_tuple(value), do: elem(value, 0), else: value

      test "Any #{tag}: encode |> decode == value" do
        v = unquote(Macro.escape(value))
        bytes = Interp.encode(@any_node, v)
        {decoded, off} = Interp.decode(@any_node, bytes)
        assert decoded == v
        assert off == byte_size(bytes)
      end
    end
  end

  describe "differential decode vs Tango.CDR (correctness anchor)" do
    test "DevError" do
      ir = Tango.IR.from_module("DevError")

      bytes =
        CDR.enc_dev_error(<<>>, %Tango.DevError{
          reason: "API_Bad",
          severity: :ERR,
          desc: "boom",
          origin: "Dev::op()"
        })

      {decoded, off} = Interp.decode(ir, bytes)

      assert decoded == %{
               "reason" => "API_Bad",
               # ErrSeverity ERR -> ordinal 1
               "severity" => 1,
               "desc" => "boom",
               "origin" => "Dev::op()"
             }

      assert off == byte_size(bytes)
    end

    test "AttrValUnion ATT_DOUBLE" do
      ir = Tango.IR.from_module("AttrValUnion")
      bytes = CDR.enc_attr_val_union(<<>>, {:ATT_DOUBLE, [1.5, 2.5]})
      {decoded, _off} = Interp.decode(ir, bytes)
      assert decoded == {"ATT_DOUBLE", [1.5, 2.5]}
    end

    test "AttributeValue_5 decodes the union + nested structs" do
      ir = Tango.IR.from_module("AttributeValue_5")

      bytes =
        CDR.enc_attribute_value_5(<<>>, %{
          value: {:ATT_LONG, [1, 2, 3]},
          quality: :ATTR_VALID,
          data_format: :SPECTRUM,
          data_type: 3,
          time: %{tv_sec: 10, tv_usec: 20, tv_nsec: 30},
          name: "an_attr",
          r_dim: %{dim_x: 3, dim_y: 0},
          w_dim: %{dim_x: 0, dim_y: 0},
          err_list: []
        })

      {decoded, off} = Interp.decode(ir, bytes)

      assert decoded["value"] == {"ATT_LONG", [1, 2, 3]}
      assert decoded["quality"] == 0
      assert decoded["data_format"] == 1
      assert decoded["data_type"] == 3
      assert decoded["time"] == %{"tv_sec" => 10, "tv_usec" => 20, "tv_nsec" => 30}
      assert decoded["name"] == "an_attr"
      assert decoded["r_dim"] == %{"dim_x" => 3, "dim_y" => 0}
      assert decoded["err_list"] == []
      assert off == byte_size(bytes)
    end
  end
end
