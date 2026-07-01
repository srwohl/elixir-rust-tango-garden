defmodule Tango.Semantic.Attribute do
  @moduledoc """
  Canonical `Attribute` (the read-attribute value) over the whole carrier ladder.

  `AttributeValue_4`/`_5` share the modern value model (`AttrValUnion`,
  `r_dim`/`w_dim`) and map with pure `direct`/`absent` edges; their one delta is
  `data_type` (added at `_5`), the marquee lossy edge (the lone `Option` field).

  The legacy carriers join via transforms:

    * `AttributeValue_3` — identical structure *except* `value` is a raw CORBA
      `any` instead of `AttrValUnion`. A `:via` transform (`attr_value`) bridges
      that one field; everything else stays direct/absent.
    * `AttributeValue` (base) — a structural mismatch: a single flat dimension
      (`dim_x`/`dim_y`) instead of `r_dim`/`w_dim`, and no `err_list`/`data_format`.
      Its whole `lift`/`project` is hand-written (`:custom` → `transforms.rs`).
  """
  import Tango.Semantic.Map, only: [canonical: 2]

  @doc "The authored spec for the `Attribute` canonical concept."
  def spec do
    canonical("Attribute",
      carriers: ["AttributeValue_3", "AttributeValue_4", "AttributeValue_5"],
      via: %{"AttributeValue_3" => %{"value" => "attr_value"}},
      custom: ["AttributeValue"]
    )
  end
end
