"""Run the Gleam integration test against a real PyTango device without a DB."""

import sys

import tango
from tango.server import Device, attribute, command
from tango.test_context import DeviceTestContext

from beam import run_gleam


class ProxyTestDevice(Device):
    def init_device(self):
        super().init_device()
        self.set_state(tango.DevState.ON)
        self.set_status("Ready for the Gleam proxy test")
        self._counter = 7

    @attribute(dtype=tango.DevLong, access=tango.AttrWriteType.READ_WRITE)
    def counter(self):
        return self._counter

    @counter.write
    def counter(self, value):
        self._counter = value

    @attribute(dtype=tango.DevDouble)
    def reading(self):
        return 2.5

    @attribute(dtype=(tango.DevLong,), max_dim_x=4)
    def spectrum(self):
        return [1, 2]

    @command(dtype_in=tango.DevString, dtype_out=tango.DevString)
    def echo(self, value):
        return value

    @command(dtype_in=tango.DevShort, dtype_out=tango.DevShort)
    def echo_short(self, value):
        return value

    @command(dtype_out=tango.DevLong)
    def get_counter(self):
        return self._counter

    @command
    def reset(self):
        self._counter = 7


if __name__ == "__main__":
    context = DeviceTestContext(
        ProxyTestDevice,
        host="127.0.0.1",
        process=True,
        timeout=15,
        device_name="test/gleam/proxy",
    )
    with context as witness:
        assert witness.get_counter() == 7
        reference = f"corbaloc:iiop:{context.host}:{context.port}/{context.device_name}"
        result = run_gleam(
            ["test"], extra_env={"TANGO_TEST_REFERENCE": reference}, timeout=60
        )
        if result == 0:
            # A separate client sees the change made by the Gleam write request.
            assert witness.counter == 41
            print("PyTango interoperability test passed.")
    sys.exit(result)
