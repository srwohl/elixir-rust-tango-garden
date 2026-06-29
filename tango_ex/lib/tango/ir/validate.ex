defmodule Tango.IR.Validate do
  @moduledoc """
  Structural invariants for IR documents — the executable half of the Step-0
  "lock". The portable, language-neutral statement of these rules lives in
  `schema/tango-ir.schema.json` (JSON Schema); this module mirrors it so the
  Elixir emitter fails fast in CI without pulling a JSON Schema engine.

  The invariants that matter for host-neutrality:

    * every `union` carries a `discriminant` and `cases`, and every case has an
      integer `label_value` (no inferring the discriminant from member order);
    * every `sequence`/`string`/`wstring` carries BOTH `idl_bound` and
      `profile_bound` keys (each `null` or a positive integer) — the embedded-C
      backend refuses to emit without a `profile_bound`, so the field must always
      be present, explicitly;
    * every `enum` member carries an integer `value`.
  """

  @doc "Validate an IR document; `:ok` or `{:error, [reason]}`."
  @spec validate(map()) :: :ok | {:error, [String.t()]}
  def validate(ir) do
    case check(ir, "$") do
      [] -> :ok
      errs -> {:error, errs}
    end
  end

  @doc "Validate or raise."
  @spec validate!(map()) :: :ok
  def validate!(ir) do
    case validate(ir) do
      :ok -> :ok
      {:error, errs} -> raise "IR validation failed:\n  " <> Enum.join(errs, "\n  ")
    end
  end

  defp check(%{"kind" => "interface"} = n, path) do
    base = req(n, "repo_id", path) ++ req(n, "name", path) ++ req(n, "operations", path)

    ops =
      n
      |> Map.get("operations", [])
      |> Enum.with_index()
      |> Enum.flat_map(fn {op, i} ->
        op_path = path <> ".operations[#{i}]"

        req(op, "name", op_path) ++
          req(op, "return", op_path) ++
          req(op, "in_args", op_path) ++
          req(op, "out_args", op_path) ++
          check(Map.get(op, "return", %{}), op_path <> ".return") ++
          list_check(Map.get(op, "in_args", []), op_path <> ".in_args") ++
          list_check(Map.get(op, "out_args", []), op_path <> ".out_args")
      end)

    base ++ ops
  end

  defp check(%{"kind" => "union"} = n, path) do
    base =
      req(n, "discriminant", path) ++
        req(n, "cases", path) ++
        bound_default_ok(n["default_case"], path)

    disc = check(Map.get(n, "discriminant", %{}), path <> ".discriminant")

    cases =
      n
      |> Map.get("cases", [])
      |> Enum.with_index()
      |> Enum.flat_map(fn {c, i} ->
        cp = path <> ".cases[#{i}]"

        unless_int(c["label_value"], cp <> ".label_value") ++
          req(c, "field", cp) ++
          req(c, "type", cp) ++
          check(Map.get(c, "type", %{}), cp <> ".type")
      end)

    base ++ disc ++ cases
  end

  defp check(%{"kind" => "enum"} = n, path) do
    n
    |> Map.get("members", [])
    |> Enum.with_index()
    |> Enum.flat_map(fn {m, i} ->
      unless_int(m["value"], path <> ".members[#{i}].value")
    end)
  end

  defp check(%{"kind" => k} = n, path) when k in ["struct", "exception"] do
    n
    |> Map.get("fields", [])
    |> Enum.with_index()
    |> Enum.flat_map(fn {f, i} ->
      fp = path <> ".fields[#{i}]"
      req(f, "name", fp) ++ req(f, "type", fp) ++ check(Map.get(f, "type", %{}), fp <> ".type")
    end)
  end

  defp check(%{"kind" => seq} = n, path) when seq in ["sequence", "string", "wstring"] do
    bounds =
      bound_default_ok(n["idl_bound"], path <> ".idl_bound", :present) ++
        bound_default_ok(n["profile_bound"], path <> ".profile_bound", :present)

    elem = if seq == "sequence", do: check(Map.get(n, "element", %{}), path <> ".element"), else: []
    bounds ++ elem
  end

  defp check(%{"kind" => "array"} = n, path),
    do: check(Map.get(n, "element", %{}), path <> ".element")

  defp check(%{"kind" => "alias"} = n, path),
    do: check(Map.get(n, "aliased", %{}), path <> ".aliased")

  defp check(%{"kind" => "primitive"} = n, path), do: req(n, "name", path)
  defp check(%{"kind" => "objref"}, _path), do: []

  defp check(%{"kind" => "recursive_ref"} = n, path), do: req(n, "repo_id", path)

  defp check(%{"kind" => "unknown", "raw" => raw}, path),
    do: ["#{path}: unmodelled TypeCode node: #{raw}"]

  defp check(%{"kind" => k}, path), do: ["#{path}: unknown IR kind #{inspect(k)}"]
  defp check(_n, path), do: ["#{path}: node missing \"kind\""]

  defp list_check(list, path) when is_list(list) do
    list
    |> Enum.with_index()
    |> Enum.flat_map(fn {node, i} -> check(node, path <> "[#{i}]") end)
  end

  defp list_check(_other, path), do: ["#{path}: expected a list"]

  defp req(map, key, path) do
    if Map.has_key?(map, key), do: [], else: ["#{path}: missing required #{inspect(key)}"]
  end

  defp unless_int(v, _path) when is_integer(v), do: []
  defp unless_int(v, path), do: ["#{path}: expected integer, got #{inspect(v)}"]

  # A bound is either nil (unbounded) or a positive integer. With `:present` the
  # key may legitimately be nil but is required to be one of those two.
  defp bound_default_ok(nil, _path), do: []
  defp bound_default_ok(n, _path) when is_integer(n) and n > 0, do: []
  defp bound_default_ok(v, path), do: ["#{path}: bound must be null or positive integer, got #{inspect(v)}"]

  defp bound_default_ok(v, path, :present), do: bound_default_ok(v, path)
end
