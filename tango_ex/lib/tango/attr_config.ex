defmodule Tango.AttrConfig do
  @moduledoc """
  Canonical attribute-configuration model — the single source of truth a device
  server projects onto every versioned Tango `AttributeConfig_N` wire struct.

  Tango's IDL is **additive**: `AttributeConfig_2 ⊂ _3 ⊂ _5`. cppTango exploits
  this by filling the richest struct and copying fields down with bespoke
  `AttributeConfig_5_2_AttributeConfig_3`-style converters (see cppTango
  `Attribute.cpp`). We do the same thing, but from one level higher: this struct
  is the *semantic* model (it stores `data_type` as a meaning atom like
  `:dev_long`, not a wire integer), and each `Tango.CDR.enc_attribute_config_N`
  is a pure projection `π_N : AttrConfig -> Wire_N`.

  Adding a new version (or a legacy one a client turns out to need) is therefore
  one projection encoder, not a new model and not an N² web of converters — and
  the legacy paths carry no parsing of their own, which keeps the attack surface
  small (the input-validation lives once, in the model builder).

  Defaults mirror cppTango exactly (`tango_const.h`, `Attribute.cpp`):
  `description="No description"`, `unit=""`, `format` by type (`%d`/`%s`/`%6.2f`),
  unset alarms/min/max = `"Not specified"`, read-only `writable_attr_name="None"`.
  """

  @enforce_keys [:name, :data_type]
  defstruct name: nil,
            writable: :READ,
            data_format: :SCALAR,
            # canonical meaning atom (:dev_double, :dev_long, …) — projected to a
            # Tango CmdArgType integer at the wire boundary.
            data_type: nil,
            memorized: false,
            mem_init: false,
            max_dim_x: 1,
            max_dim_y: 0,
            description: "No description",
            label: nil,
            unit: "",
            standard_unit: "No standard unit",
            display_unit: "No display unit",
            format: nil,
            min_value: "Not specified",
            max_value: "Not specified",
            writable_attr_name: nil,
            level: :OPERATOR,
            root_attr_name: "Not specified",
            enum_labels: [],
            att_alarm: nil,
            event_prop: nil,
            extensions: [],
            sys_extensions: []

  @type t :: %__MODULE__{}

  @doc """
  Build the canonical config from a device attribute spec (`%{name:, data_type:,
  data_format:, writable:, ...}`), filling every unset field with the cppTango
  default. The spec may override any field.
  """
  @spec from_spec(map()) :: t()
  def from_spec(spec) do
    name = Map.fetch!(spec, :name)
    data_type = Map.get(spec, :data_type, :dev_double)
    data_format = Map.get(spec, :data_format, :SCALAR)
    writable = Map.get(spec, :writable, :READ)

    %__MODULE__{
      name: name,
      writable: writable,
      data_format: data_format,
      data_type: data_type,
      memorized: Map.get(spec, :memorized, false),
      mem_init: Map.get(spec, :mem_init, false),
      max_dim_x: Map.get(spec, :max_dim_x, scalar_max_dim_x(data_format)),
      max_dim_y: Map.get(spec, :max_dim_y, 0),
      description: Map.get(spec, :description, "No description"),
      # cppTango leaves label unset -> Jive shows the attribute name.
      label: Map.get(spec, :label, name),
      unit: Map.get(spec, :unit, ""),
      standard_unit: Map.get(spec, :standard_unit, "No standard unit"),
      display_unit: Map.get(spec, :display_unit, "No display unit"),
      format: Map.get(spec, :format, default_format(data_type)),
      min_value: Map.get(spec, :min_value, "Not specified"),
      max_value: Map.get(spec, :max_value, "Not specified"),
      writable_attr_name: writable_attr_name(writable, name),
      level: Map.get(spec, :level, :OPERATOR),
      root_attr_name: Map.get(spec, :root_attr_name, "Not specified"),
      enum_labels: Map.get(spec, :enum_labels, []),
      att_alarm: default_attribute_alarm(),
      event_prop: default_event_properties(),
      extensions: [],
      sys_extensions: []
    }
  end

  defp scalar_max_dim_x(:SCALAR), do: 1
  defp scalar_max_dim_x(_), do: 0

  # READ-only attributes have no associated writable -> "None"; writable ones
  # carry their own name (cppTango: AssocWritNotSpec / attribute name).
  defp writable_attr_name(:READ, _name), do: "None"
  defp writable_attr_name(_writable, name), do: name

  # cppTango Attribute::set_format_notspec(): default format by data type.
  defp default_format(:dev_string), do: "%s"
  defp default_format(:dev_enum), do: "%s"
  defp default_format(:dev_state), do: "Not specified"
  defp default_format(:dev_boolean), do: "Not specified"
  defp default_format(:dev_double), do: "%6.2f"
  defp default_format(:dev_float), do: "%6.2f"
  defp default_format(_int_like), do: "%d"

  defp default_attribute_alarm do
    %{
      min_alarm: "Not specified",
      max_alarm: "Not specified",
      min_warning: "Not specified",
      max_warning: "Not specified",
      delta_t: "Not specified",
      delta_val: "Not specified",
      extensions: []
    }
  end

  defp default_event_properties do
    %{
      ch_event: %{rel_change: "Not specified", abs_change: "Not specified", extensions: []},
      per_event: %{period: "1000", extensions: []},
      arch_event: %{
        rel_change: "Not specified",
        abs_change: "Not specified",
        period: "Not specified",
        extensions: []
      }
    }
  end
end
