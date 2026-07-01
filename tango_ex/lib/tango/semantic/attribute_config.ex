defmodule Tango.Semantic.AttributeConfig do
  @moduledoc """
  Canonical `AttributeConfig` ← the config carrier ladder `AttributeConfig`,
  `_2`, `_3`, `_5`.

  Across the whole chain the deltas are pure field add/remove — no renames, no
  type changes — so the entire family resolves with only `direct`/`absent` edges.
  The accreted/removed fields become `Option`: `min_alarm`/`max_alarm` (base/_2
  only), `level` (not in base), `att_alarm`/`event_prop`/`sys_extensions` (_3/_5),
  and `memorized`/`mem_init`/`root_attr_name`/`enum_labels` (_5).
  """
  import Tango.Semantic.Map, only: [canonical: 2]

  @doc "The authored spec for the `AttributeConfig` canonical concept."
  def spec do
    canonical("AttributeConfig",
      carriers: ["AttributeConfig", "AttributeConfig_2", "AttributeConfig_3", "AttributeConfig_5"]
    )
  end
end
