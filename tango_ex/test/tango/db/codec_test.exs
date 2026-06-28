defmodule Tango.Db.CodecTest do
  @moduledoc """
  Pure-codec acceptance for the Tango Database `DevVarStringArray` layouts — the
  count-prefixed argouts from cppTango's `DatabaseInternal.cpp`, including the
  `n_values == 0` dummy `" "` placeholder. No live Database needed.
  """
  use ExUnit.Case, async: true

  alias Tango.Db.Codec

  describe "argin builders" do
    test "get_device_property: device then prop names" do
      assert Codec.get_device_property_argin("a/b/c", ["polled_attr", "other"]) ==
               ["a/b/c", "polled_attr", "other"]
    end

    test "get_device_attribute_property: device then attr names" do
      assert Codec.get_device_attribute_property_argin("a/b/c", ["temp"]) == ["a/b/c", "temp"]
    end

    test "export_device / add_device argin order" do
      assert Codec.export_device_argin("a/b/c", "IOR:00", "host", "42", "5") ==
               ["a/b/c", "IOR:00", "host", "42", "5"]

      assert Codec.add_device_argin("Srv/inst", "a/b/c", "Klass") == [
               "Srv/inst",
               "a/b/c",
               "Klass"
             ]
    end
  end

  describe "parse_device_property" do
    test "single property with two values" do
      argout = ["a/b/c", "1", "polled_attr", "2", "temp", "1000"]

      assert Codec.parse_device_property(argout) == %{
               device: "a/b/c",
               properties: %{"polled_attr" => ["temp", "1000"]}
             }
    end

    test "an unset property (n_values == 0) carries one dummy and is absent" do
      argout = ["a/b/c", "1", "polled_attr", "0", " "]

      assert Codec.parse_device_property(argout) == %{device: "a/b/c", properties: %{}}
    end

    test "mix of set and unset properties parses positionally" do
      argout = ["a/b/c", "2", "missing", "0", " ", "polled_attr", "2", "temp", "1000"]

      assert Codec.parse_device_property(argout) == %{
               device: "a/b/c",
               properties: %{"polled_attr" => ["temp", "1000"]}
             }
    end

    test "no properties" do
      assert Codec.parse_device_property(["a/b/c", "0"]) == %{
               device: "a/b/c",
               properties: %{}
             }
    end
  end

  describe "parse_device_attribute_property" do
    test "one attribute with two properties (abs/rel change, [neg,pos])" do
      argout = [
        "a/b/c",
        "1",
        "temp",
        "2",
        "abs_change",
        "2",
        "-1.0",
        "1.0",
        "rel_change",
        "1",
        "5.0"
      ]

      assert Codec.parse_device_attribute_property(argout) == %{
               device: "a/b/c",
               attributes: %{
                 "temp" => %{"abs_change" => ["-1.0", "1.0"], "rel_change" => ["5.0"]}
               }
             }
    end

    test "attribute with an unset property (dummy) and one set" do
      argout = ["a/b/c", "1", "temp", "2", "abs_change", "0", " ", "rel_change", "1", "5.0"]

      assert Codec.parse_device_attribute_property(argout) == %{
               device: "a/b/c",
               attributes: %{"temp" => %{"rel_change" => ["5.0"]}}
             }
    end

    test "two attributes parse positionally" do
      argout = ["a/b/c", "2", "temp", "1", "abs_change", "1", "1.0", "pos", "0", " "]

      assert Codec.parse_device_attribute_property(argout) == %{
               device: "a/b/c",
               attributes: %{"temp" => %{"abs_change" => ["1.0"]}, "pos" => %{}}
             }
    end

    test "no attributes" do
      assert Codec.parse_device_attribute_property(["a/b/c", "0"]) == %{
               device: "a/b/c",
               attributes: %{}
             }
    end
  end
end
