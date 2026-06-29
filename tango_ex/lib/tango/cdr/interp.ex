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

  `objref` / `recursive_ref` are out of scope for the spike (no value path in
  the differential corpus exercises them) and raise if reached.
  """

  alias Tango.CDR

  @doc """
  Encode `value` according to IR `node`, appending to `acc`.

  `node` may be a bare IR node or a full `Tango.IR.from_module/1` document (the
  envelope keys are ignored — dispatch is on `"kind"`).
  """
  @spec encode(map(), term(), binary()) :: binary()
  def encode(node, value, acc \\ <<>>)

  # alias is transparent — same bytes as the type it names.
  def encode(%{"kind" => "alias", "aliased" => inner}, value, acc),
    do: encode(inner, value, acc)

  def encode(%{"kind" => "primitive", "name" => name}, value, acc),
    do: enc_primitive(name, value, acc)

  def encode(%{"kind" => k} = _node, value, acc) when k in ["string", "wstring"],
    do: CDR.enc_string(acc, value)

  def encode(%{"kind" => "enum", "members" => members}, value, acc),
    do: CDR.enc_ulong(acc, enum_ordinal(members, value))

  def encode(%{"kind" => "sequence", "element" => el}, value, acc) do
    cond do
      is_binary(value) and primitive?(el, "octet") ->
        CDR.enc_octet_seq(acc, value)

      is_list(value) ->
        Enum.reduce(value, CDR.enc_ulong(acc, length(value)), fn e, a -> encode(el, e, a) end)

      true ->
        raise ArgumentError, "sequence expects a list (or binary for octet), got #{inspect(value)}"
    end
  end

  def encode(%{"kind" => "array", "element" => el, "length" => len}, value, acc)
      when is_list(value) do
    unless length(value) == len do
      raise ArgumentError, "array expects #{len} elements, got #{length(value)}"
    end

    Enum.reduce(value, acc, fn e, a -> encode(el, e, a) end)
  end

  def encode(%{"kind" => k, "fields" => fields}, value, acc)
      when k in ["struct", "exception"] and is_map(value) do
    Enum.reduce(fields, acc, fn %{"name" => n, "type" => t}, a ->
      encode(t, fetch_field(value, n), a)
    end)
  end

  def encode(%{"kind" => "union", "discriminant" => disc, "cases" => cases}, {sel, inner}, acc) do
    c = find_case(cases, sel)
    # The discriminant is (for Tango) an enum; encode its label_value as the tag,
    # then the selected case body. label_value is already the resolved integer.
    acc = encode(disc, c["label_value"], acc)
    encode(c["type"], inner, acc)
  end

  def encode(%{"kind" => kind}, _value, _acc) when kind in ["objref", "recursive_ref"],
    do: raise(ArgumentError, "#{kind} not supported by the CDR interpreter spike")

  @doc """
  Decode a `value` according to IR `node`, returning `{value, new_offset}`.

  The symmetric inverse of `encode/3`: the same tree walk, threading a byte
  offset and delegating to the `Tango.CDR.dec_*` primitives (which align
  relative to the stream start, exactly as the encoders pad). Decoded values are
  in the *wire-faithful* shape of the value-shape contract: enums decode to their
  integer ordinal, unions to `{label, inner}`, structs to field-name-string maps.
  Re-encoding a decoded value reproduces the original bytes (round-trip identity).
  """
  @spec decode(map(), binary(), non_neg_integer(), CDR.order()) :: {term(), non_neg_integer()}
  def decode(node, bin, off \\ 0, order \\ :little)

  def decode(%{"kind" => "alias", "aliased" => inner}, bin, off, order),
    do: decode(inner, bin, off, order)

  def decode(%{"kind" => "primitive", "name" => name}, bin, off, order),
    do: dec_primitive(name, bin, off, order)

  def decode(%{"kind" => k}, bin, off, order) when k in ["string", "wstring"],
    do: CDR.dec_string(bin, off, order)

  def decode(%{"kind" => "enum"}, bin, off, order),
    do: CDR.dec_ulong(bin, off, order)

  def decode(%{"kind" => "sequence", "element" => el}, bin, off, order) do
    # sequence<octet> decodes to a binary (symmetric with the encoder's binary
    # fast-path and with Tango.CDR.dec_octet_seq); other elements to a list.
    if primitive?(el, "octet") do
      CDR.dec_octet_seq(bin, off, order)
    else
      {len, o} = CDR.dec_ulong(bin, off, order)
      decode_n(el, bin, o, order, len)
    end
  end

  def decode(%{"kind" => "array", "element" => el, "length" => len}, bin, off, order),
    do: decode_n(el, bin, off, order, len)

  def decode(%{"kind" => k, "fields" => fields}, bin, off, order)
      when k in ["struct", "exception"] do
    Enum.reduce(fields, {%{}, off}, fn %{"name" => n, "type" => t}, {acc, o0} ->
      {v, o1} = decode(t, bin, o0, order)
      {Map.put(acc, n, v), o1}
    end)
  end

  def decode(%{"kind" => "union", "discriminant" => disc, "cases" => cases}, bin, off, order) do
    {tag, o} = decode(disc, bin, off, order)
    c = find_case(cases, tag)
    {inner, o2} = decode(c["type"], bin, o, order)
    {{c["label"], inner}, o2}
  end

  def decode(%{"kind" => kind}, _bin, _off, _order) when kind in ["objref", "recursive_ref"],
    do: raise(ArgumentError, "#{kind} not supported by the CDR interpreter spike")

  # Decode `n` consecutive elements of `el`, threading the offset.
  defp decode_n(el, bin, off, order, n) do
    {rev, o} =
      Enum.reduce(1..n//1, {[], off}, fn _, {acc, o0} ->
        {v, o1} = decode(el, bin, o0, order)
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
