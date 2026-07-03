defmodule Tango.CDR.Interp do
  @moduledoc """
  IR-driven CDR encoder — the "reflective" marshalling road.

  Where `Tango.CDR` hand-transcribes the byte layout of each Tango type, this
  module *derives* the same bytes by walking a language-neutral IR node (the
  `ir/*.ir.json` documents produced by `Tango.IR`). CDR is a pure function of
  type shape, and the IR already carries every input that function needs —
  including the two facts that are not mechanically recoverable from member
  order (enum ordinals via `members[].value`, union discriminants via
  `cases[].label_value`).

  Leaves delegate to the `Tango.CDR` primitives, so alignment stays positional
  (relative to the start of the accumulator, exactly as `Tango.CDR.align/2`
  computes it from `byte_size/1`). That makes this encoder byte-identical to the
  hand-written one wherever the IR is complete — which is the whole point: the
  differential test in `test/tango/cdr/interp_diff_test.exs` feeds the same
  logical value through both roads and asserts the bytes match.

  ## Value-shape contract

  A generic encoder needs a convention for how a caller hands it a value:

    * **primitive** — the raw Elixir scalar (`integer`, `float`, `boolean`;
      `octet` is an integer 0..255). `void` consumes nothing; `any` is handed to
      `Tango.CDR.enc_any/2` as `{tag, value}` (the one data-dependent leaf).
    * **string**/**wstring** — a binary.
    * **enum** — either the integer ordinal, or the member name (atom/string),
      resolved against `members`.
    * **sequence** — a list of element values; `sequence<octet>` is a binary
      (both on encode and decode).
    * **array** — a list of exactly `length` element values.
    * **struct**/**exception** — a map keyed by the IR field-name *strings*.
    * **union** — `{selector, inner}` where `selector` is the case label
      (atom/string) or its integer `label_value`.
    * **alias** — transparent; the aliased type's contract.

  `objref` is out of scope for the spike (no value path in the differential
  corpus exercises it) and raises if reached. `recursive_ref` *is* supported,
  resolved against an environment of `struct`/`exception`/`union`/`enum` nodes
  keyed by IR name. That environment starts as whatever `refs` the caller
  passes in (the corpus's `recursive_ref`s are cross-document — e.g.
  `DevPipeBlob.ir.json`'s `blob_data` field points at `DevPipeDataElt` by
  name without inlining it, so resolving it needs the *other* golden handed
  in) and grows as the walk descends past a same-shaped node (so a type that
  really does self-embed, like `DevPipeDataElt`'s own `inner_blob` field,
  resolves even with no `refs` at all). A `recursive_ref` naming a type
  neither `refs` nor the walk itself ever produced still raises.
  """

  alias Tango.CDR

  @doc """
  Encode `value` according to IR `node`, appending to `acc`.

  `node` may be a bare IR node or a full `Tango.IR.from_module/1` document (the
  envelope keys are ignored — dispatch is on `"kind"`). `refs` seeds the
  `recursive_ref` resolution environment for cross-document references (see
  the moduledoc) — pass a `%{type_name => ir_node}` map when `node`'s tree can
  reference a type it does not itself define.
  """
  @spec encode(map(), term(), binary(), %{String.t() => map()}) :: binary()
  def encode(node, value, acc \\ <<>>, refs \\ %{}), do: encode_env(node, value, acc, refs)

  # `env` maps an IR type name to the struct/exception/union/enum node that
  # defined it — seeded from the caller's `refs` (cross-document references)
  # and grown as the walk descends past a same-shaped node (self/mutual
  # references) — see the moduledoc's `recursive_ref` note. Registration
  # happens here, once, for every node (not duplicated in each clause below).
  defp encode_env(node, value, acc, env) do
    encode_kind(node, value, acc, register(node, env))
  end

  # alias is transparent — same bytes as the type it names.
  defp encode_kind(%{"kind" => "alias", "aliased" => inner}, value, acc, env),
    do: encode_env(inner, value, acc, env)

  defp encode_kind(%{"kind" => "primitive", "name" => name}, value, acc, _env),
    do: enc_primitive(name, value, acc)

  defp encode_kind(%{"kind" => k} = _node, value, acc, _env) when k in ["string", "wstring"],
    do: CDR.enc_string(acc, value)

  defp encode_kind(%{"kind" => "enum", "members" => members}, value, acc, _env),
    do: CDR.enc_ulong(acc, enum_ordinal(members, value))

  defp encode_kind(%{"kind" => "sequence", "element" => el}, value, acc, env) do
    cond do
      is_binary(value) and primitive?(el, "octet") ->
        CDR.enc_octet_seq(acc, value)

      is_list(value) ->
        Enum.reduce(value, CDR.enc_ulong(acc, length(value)), fn e, a ->
          encode_env(el, e, a, env)
        end)

      true ->
        raise ArgumentError, "sequence expects a list (or binary for octet), got #{inspect(value)}"
    end
  end

  defp encode_kind(%{"kind" => "array", "element" => el, "length" => len}, value, acc, env)
      when is_list(value) do
    unless length(value) == len do
      raise ArgumentError, "array expects #{len} elements, got #{length(value)}"
    end

    Enum.reduce(value, acc, fn e, a -> encode_env(el, e, a, env) end)
  end

  defp encode_kind(%{"kind" => k, "fields" => fields}, value, acc, env)
      when k in ["struct", "exception"] and is_map(value) do
    Enum.reduce(fields, acc, fn %{"name" => n, "type" => t}, a ->
      encode_env(t, fetch_field(value, n), a, env)
    end)
  end

  defp encode_kind(%{"kind" => "union", "discriminant" => disc, "cases" => cases}, {sel, inner}, acc, env) do
    c = find_case(cases, sel)
    # The discriminant is (for Tango) an enum; encode its label_value as the tag,
    # then the selected case body. label_value is already the resolved integer.
    acc = encode_env(disc, c["label_value"], acc, env)
    encode_env(c["type"], inner, acc, env)
  end

  defp encode_kind(%{"kind" => "recursive_ref", "name" => name}, value, acc, env) do
    case Map.fetch(env, name) do
      {:ok, resolved} -> encode_env(resolved, value, acc, env)
      :error -> raise ArgumentError, "recursive_ref to #{inspect(name)}, not in refs or already visited"
    end
  end

  defp encode_kind(%{"kind" => "objref"}, _value, _acc, _env),
    do: raise(ArgumentError, "objref not supported by the CDR interpreter spike")

  @doc """
  Decode a `value` according to IR `node`, returning `{value, new_offset}`.

  The symmetric inverse of `encode/3`: the same tree walk, threading a byte
  offset and delegating to the `Tango.CDR.dec_*` primitives (which align
  relative to the stream start, exactly as the encoders pad). Decoded values are
  in the *wire-faithful* shape of the value-shape contract: enums decode to their
  integer ordinal, unions to `{label, inner}`, structs to field-name-string maps.
  Re-encoding a decoded value reproduces the original bytes (round-trip identity).
  """
  @spec decode(map(), binary(), non_neg_integer(), CDR.order(), %{String.t() => map()}) ::
          {term(), non_neg_integer()}
  def decode(node, bin, off \\ 0, order \\ :little, refs \\ %{}),
    do: decode_env(node, bin, off, order, refs)

  # Same `env` seeding/growth as `encode_env/4` — see its doc and the
  # moduledoc's `recursive_ref` note.
  defp decode_env(node, bin, off, order, env) do
    decode_kind(node, bin, off, order, register(node, env))
  end

  defp decode_kind(%{"kind" => "alias", "aliased" => inner}, bin, off, order, env),
    do: decode_env(inner, bin, off, order, env)

  defp decode_kind(%{"kind" => "primitive", "name" => name}, bin, off, order, _env),
    do: dec_primitive(name, bin, off, order)

  defp decode_kind(%{"kind" => k}, bin, off, order, _env) when k in ["string", "wstring"],
    do: CDR.dec_string(bin, off, order)

  defp decode_kind(%{"kind" => "enum"}, bin, off, order, _env),
    do: CDR.dec_ulong(bin, off, order)

  defp decode_kind(%{"kind" => "sequence", "element" => el}, bin, off, order, env) do
    # sequence<octet> decodes to a binary (symmetric with the encoder's binary
    # fast-path and with Tango.CDR.dec_octet_seq); other elements to a list.
    if primitive?(el, "octet") do
      CDR.dec_octet_seq(bin, off, order)
    else
      {len, o} = CDR.dec_ulong(bin, off, order)
      decode_n(el, bin, o, order, len, env)
    end
  end

  defp decode_kind(%{"kind" => "array", "element" => el, "length" => len}, bin, off, order, env),
    do: decode_n(el, bin, off, order, len, env)

  defp decode_kind(%{"kind" => k, "fields" => fields}, bin, off, order, env)
      when k in ["struct", "exception"] do
    Enum.reduce(fields, {%{}, off}, fn %{"name" => n, "type" => t}, {acc, o0} ->
      {v, o1} = decode_env(t, bin, o0, order, env)
      {Map.put(acc, n, v), o1}
    end)
  end

  defp decode_kind(%{"kind" => "union", "discriminant" => disc, "cases" => cases}, bin, off, order, env) do
    {tag, o} = decode_env(disc, bin, off, order, env)
    c = find_case(cases, tag)
    {inner, o2} = decode_env(c["type"], bin, o, order, env)
    {{c["label"], inner}, o2}
  end

  defp decode_kind(%{"kind" => "recursive_ref", "name" => name}, bin, off, order, env) do
    case Map.fetch(env, name) do
      {:ok, resolved} -> decode_env(resolved, bin, off, order, env)
      :error -> raise ArgumentError, "recursive_ref to #{inspect(name)}, not in refs or already visited"
    end
  end

  defp decode_kind(%{"kind" => "objref"}, _bin, _off, _order, _env),
    do: raise(ArgumentError, "objref not supported by the CDR interpreter spike")

  # Decode `n` consecutive elements of `el`, threading the offset.
  defp decode_n(el, bin, off, order, n, env) do
    {rev, o} =
      Enum.reduce(1..n//1, {[], off}, fn _, {acc, o0} ->
        {v, o1} = decode_env(el, bin, o0, order, env)
        {[v | acc], o1}
      end)

    {Enum.reverse(rev), o}
  end

  defp dec_primitive("boolean", bin, off, _order), do: CDR.dec_boolean(bin, off)
  defp dec_primitive("octet", bin, off, _order), do: CDR.dec_octet(bin, off)
  defp dec_primitive("short", bin, off, order), do: CDR.dec_short(bin, off, order)
  defp dec_primitive("ushort", bin, off, order), do: CDR.dec_ushort(bin, off, order)
  defp dec_primitive("long", bin, off, order), do: CDR.dec_long(bin, off, order)
  defp dec_primitive("ulong", bin, off, order), do: CDR.dec_ulong(bin, off, order)
  defp dec_primitive("longlong", bin, off, order), do: CDR.dec_longlong(bin, off, order)
  defp dec_primitive("ulonglong", bin, off, order), do: CDR.dec_ulonglong(bin, off, order)
  defp dec_primitive("float", bin, off, order), do: CDR.dec_float(bin, off, order)
  defp dec_primitive("double", bin, off, order), do: CDR.dec_double(bin, off, order)
  defp dec_primitive("void", _bin, off, _order), do: {nil, off}
  # The symmetric inverse of enc_any: returns the same {tag, value} the encoder
  # consumes, so an `any`-typed field round-trips.
  defp dec_primitive("any", bin, off, order), do: CDR.dec_any_tagged(bin, off, order)
  defp dec_primitive(name, _bin, _off, _order), do: raise(ArgumentError, "unmodelled primitive #{name}")

  # ---- primitive leaves -> Tango.CDR ------------------------------------
  defp enc_primitive("boolean", v, acc), do: CDR.enc_boolean(acc, v)
  defp enc_primitive("octet", v, acc), do: CDR.enc_octet(acc, v)
  defp enc_primitive("short", v, acc), do: CDR.enc_short(acc, v)
  defp enc_primitive("ushort", v, acc), do: CDR.enc_ushort(acc, v)
  defp enc_primitive("long", v, acc), do: CDR.enc_long(acc, v)
  defp enc_primitive("ulong", v, acc), do: CDR.enc_ulong(acc, v)
  defp enc_primitive("longlong", v, acc), do: CDR.enc_longlong(acc, v)
  defp enc_primitive("ulonglong", v, acc), do: CDR.enc_ulonglong(acc, v)
  defp enc_primitive("float", v, acc), do: CDR.enc_float(acc, v)
  defp enc_primitive("double", v, acc), do: CDR.enc_double(acc, v)
  defp enc_primitive("void", _v, acc), do: acc
  defp enc_primitive("any", v, acc), do: CDR.enc_any(acc, v)
  defp enc_primitive(name, _v, _acc), do: raise(ArgumentError, "unmodelled primitive #{name}")

  # ---- helpers ----------------------------------------------------------

  # Registers a struct/exception/union/enum node into the `recursive_ref`
  # resolution env, keyed by its IR name — see the moduledoc. Deliberately
  # excludes `recursive_ref`/`objref` themselves (both can carry the same
  # "name" as the type they point to; registering the reference node would
  # clobber the real definition with a pointer to itself) and excludes
  # `alias`/`primitive`/`sequence`/`array` (never a valid `recursive_ref`
  # target in this IR).
  defp register(%{"kind" => k, "name" => name} = node, env)
       when k in ["struct", "exception", "union", "enum"],
       do: Map.put(env, name, node)

  defp register(_node, env), do: env

  defp primitive?(%{"kind" => "primitive", "name" => n}, n), do: true
  defp primitive?(_, _), do: false

  defp enum_ordinal(_members, v) when is_integer(v), do: v

  defp enum_ordinal(members, v) do
    name = to_string(v)

    case Enum.find(members, fn %{"name" => n} -> n == name end) do
      %{"value" => val} -> val
      nil -> raise ArgumentError, "no enum member #{inspect(v)} in #{inspect(member_names(members))}"
    end
  end

  defp member_names(members), do: Enum.map(members, & &1["name"])

  defp find_case(cases, sel) when is_integer(sel) do
    case Enum.find(cases, &(&1["label_value"] == sel)) do
      nil -> raise ArgumentError, "no union case with label_value #{sel}"
      c -> c
    end
  end

  defp find_case(cases, sel) do
    s = to_string(sel)

    case Enum.find(cases, &(&1["label"] == s)) do
      nil -> raise ArgumentError, "no union case labelled #{inspect(sel)}"
      c -> c
    end
  end

  # Struct values are keyed by IR field-name strings; tolerate atom keys too.
  defp fetch_field(map, name) do
    cond do
      Map.has_key?(map, name) -> Map.fetch!(map, name)
      Map.has_key?(map, safe_atom(name)) -> Map.fetch!(map, safe_atom(name))
      true -> raise KeyError, key: name, term: map
    end
  end

  defp safe_atom(name) do
    String.to_existing_atom(name)
  rescue
    ArgumentError -> :__no_such_atom__
  end
end
