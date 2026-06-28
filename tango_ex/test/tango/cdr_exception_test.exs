defmodule Tango.CDRExceptionTest do
  use ExUnit.Case, async: true
  alias Tango.CDR

  test "round-trips a Tango DevFailed user exception" do
    exception = %Tango.DevFailed{
      errors: [
        %Tango.DevError{
          reason: "API_CommandFailed",
          severity: :ERR,
          desc: "Command failed",
          origin: "TangoTest::command_inout"
        }
      ]
    }

    encoded = CDR.enc_dev_failed_exception(<<>>, exception)

    assert {%Tango.DevFailed{errors: [error]}, off} = CDR.dec_user_exception(encoded, 0)
    assert error.reason == "API_CommandFailed"
    assert error.severity == :ERR
    assert error.desc == "Command failed"
    assert error.origin == "TangoTest::command_inout"
    assert Tango.DevError.message(error) == "API_CommandFailed: Command failed"

    assert Exception.message(%Tango.DevFailed{errors: [error]}) ==
             "API_CommandFailed: Command failed"

    assert off == byte_size(encoded)
  end

  test "round-trips a Tango MultiDevFailed user exception" do
    exception = %Tango.MultiDevFailed{
      errors: [
        %{
          name: "double_scalar",
          index_in_call: 0,
          errors: [
            %Tango.DevError{
              reason: "API_IncompatibleAttrDataType",
              severity: :ERR,
              desc: "Wrong data type for attribute double_scalar",
              origin: "DeviceImpl::write_attributes_4"
            }
          ]
        }
      ]
    }

    encoded = CDR.enc_multi_dev_failed_exception(<<>>, exception)

    assert {%Tango.MultiDevFailed{errors: [named]}, off} = CDR.dec_user_exception(encoded, 0)
    assert named.name == "double_scalar"
    assert named.index_in_call == 0
    assert [error] = named.errors
    assert error.reason == "API_IncompatibleAttrDataType"

    assert Exception.message(%Tango.MultiDevFailed{errors: [named]}) ==
             "double_scalar: API_IncompatibleAttrDataType: Wrong data type for attribute double_scalar"

    assert off == byte_size(encoded)
  end

  test "unknown user exceptions retain their repository id" do
    encoded = CDR.enc_string(<<>>, "IDL:Example/Unknown:1.0")

    assert {%{type: :unknown_user_exception, repo_id: "IDL:Example/Unknown:1.0"}, off} =
             CDR.dec_user_exception(encoded, 0)

    assert off == byte_size(encoded)
  end
end
