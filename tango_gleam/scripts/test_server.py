"""Drive a Gleam-authored Tango device with a stock PyTango client."""

import os
from pathlib import Path
import signal
import subprocess
from tempfile import TemporaryDirectory
import time

import tango

from beam import ROOT, beam_environment


def wait_for_port(process, ready_file):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if ready_file.is_file():
            return int(ready_file.read_text())
        if process.poll() is not None:
            raise RuntimeError(f"Gleam server exited before becoming ready ({process.returncode})")
        time.sleep(0.05)
    raise TimeoutError("Gleam server did not become ready")


def expect_failure(reason, call, *args):
    try:
        call(*args)
    except tango.DevFailed as error:
        reasons = [item.reason for item in error.args]
        assert reason in reasons, reasons
    else:
        raise AssertionError(f"expected Tango failure {reason}")


def check_device(port):
    device = tango.DeviceProxy(f"tango://127.0.0.1:{port}/test/gleam/counter#dbase=no")
    device.set_timeout_millis(3_000)
    assert device.ping() >= 0
    assert device.name() == "test/gleam/counter"
    assert device.state() == tango.DevState.ON
    assert device.status() == "Ready from Gleam"

    spec = device.command_query("Add")
    assert spec.in_type == tango.CmdArgType.DevLong
    assert spec.out_type == tango.CmdArgType.DevLong
    assert {"Add", "Echo", "Init"} <= set(device.get_command_list())
    echo = device.command_inout("Echo", "hello from PyTango")
    assert echo == "hello from PyTango", repr(echo)
    assert list(device.command_inout("EchoStrings", ["one", "two"])) == ["one", "two"]
    assert device.command_inout("Add", 3) == 10
    expect_failure("NegativeIncrement", device.command_inout, "Add", -1)

    assert device.get_attribute_config("counter").writable == tango.AttrWriteType.READ_WRITE
    counter = device.read_attribute("counter")
    assert counter.value == 10
    assert counter.quality == tango.AttrQuality.ATTR_VALID
    device.write_attribute("counter", 41)
    assert device.command_inout("Add", 1) == 42
    assert device.read_attribute("counter").value == 42
    counter, reading = device.read_attributes(["counter", "reading"])
    assert (counter.value, reading.value) == (42, 2.5)
    expect_failure("API_AttrNotWritable", device.write_attribute, "reading", 12.5)
    expect_failure("API_AttrNotFound", device.read_attribute, "missing")
    expect_failure("API_CommandNotFound", device.command_inout, "Missing")
    device.command_inout("Init")
    assert device.read_attribute("counter").value == 7


if __name__ == "__main__":
    with TemporaryDirectory(prefix="tango-server-test-") as tmp, beam_environment() as env:
        ready = Path(tmp) / "port"
        process = subprocess.Popen(
            ["gleam", "run", "-m", "tango_server_fixture"],
            cwd=ROOT,
            env=env | {"TANGO_TEST_READY_FILE": str(ready)},
            stdin=subprocess.PIPE,
            start_new_session=True,
            text=True,
        )
        try:
            check_device(wait_for_port(process, ready))
        finally:
            try:
                process.communicate(input="stop\n", timeout=10)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.communicate()
                raise

        assert process.returncode == 0, process.returncode
        print("PyTango → Gleam server interoperability test passed.")
