defmodule Tango.CDRAnyTest do
  use ExUnit.Case, async: true
  alias Tango.CDR

  test "round-trips numeric scalar Tango Any values" do
    cases = [
      {{:dev_boolean, true}, true},
      {{:dev_short, -12}, -12},
      {{:dev_long, 123_456}, 123_456},
      {{:dev_float, 1.5}, 1.5},
      {{:dev_double, -2.25}, -2.25}
    ]

    for {argin, expected} <- cases do
      encoded = CDR.enc_any(<<>>, argin)
      assert {{_tc, value}, off} = CDR.dec_any(encoded, 0)

      if is_number(expected) do
        assert_in_delta value, expected, 0.00001
      else
        assert value == expected
      end

      assert off == byte_size(encoded)
    end
  end

  test "round-trips string, array, byte buffer, and encoded Tango Any values" do
    cases = [
      {{:dev_string, "hello"}, "hello"},
      {{:dev_var_string_array, ["a", "b"]}, %{type: :dev_var_string_array, value: ["a", "b"]}},
      {{:dev_var_long_array, [1, -2, 3]}, %{type: :dev_var_long_array, value: [1, -2, 3]}},
      {{:dev_var_double_array, [1.0, 2.5]}, %{type: :dev_var_double_array, value: [1.0, 2.5]}},
      {{:dev_var_char_array, <<1, 2, 255>>}, %{type: :dev_var_char_array, value: <<1, 2, 255>>}},
      {{:dev_encoded, %{encoded_format: "json", encoded_data: ~s({"ok":true})}},
       %{type: :dev_encoded, encoded_format: "json", encoded_data: ~s({"ok":true})}}
    ]

    for {argin, expected} <- cases do
      encoded = CDR.enc_any(<<>>, argin)
      assert {{_tc, value}, off} = CDR.dec_any(encoded, 0)
      assert value == expected
      assert off == byte_size(encoded)
    end
  end
end
