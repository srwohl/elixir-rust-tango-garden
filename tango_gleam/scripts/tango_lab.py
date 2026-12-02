"""Run an isolated Tango Database, Gleam demos, Jive, and BEAM LiveDashboard."""

import argparse
from contextlib import ExitStack, contextmanager
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from urllib.request import urlopen

import tango

from beam import ROOT, beam_environment, mix_runtime


HOST = "127.0.0.1"
DEMO = ROOT / "demo"
DEVICES = (
    ("test/gleam/counter", "GleamCounter"),
    ("sys/tg_test/1", "TangoTest"),
)


def local_port(port, option="--port"):
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind((HOST, port))
        except OSError as error:
            raise RuntimeError(f"{HOST}:{port} is in use; choose a free {option}") from error
        return probe.getsockname()[1]


@contextmanager
def service(command, log, **options):
    with log.open("wb") as output:
        process = subprocess.Popen(
            command, stdout=output, stderr=subprocess.STDOUT, start_new_session=True, **options
        )
        try:
            yield process
        finally:
            signal_group(process, signal.SIGTERM)
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                signal_group(process, signal.SIGKILL)
                process.wait(timeout=5)


def signal_group(process, sig):
    try:
        os.killpg(process.pid, sig)
    except ProcessLookupError:
        pass


def require_running(process, name):
    if process.poll() is not None:
        raise RuntimeError(f"{name} exited with status {process.returncode}")


def wait_for(process, name, probe, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        require_running(process, name)
        result = probe()
        if result is not None:
            require_running(process, name)
            return result
        time.sleep(0.15)
    raise TimeoutError(f"Timed out waiting for {name}")


def connect_database(port):
    try:
        with socket.create_connection((HOST, port), timeout=0.3):
            pass
        db = tango.Database(HOST, port)
        db.set_timeout_millis(1_000)
        db.get_info()
        return db
    except (OSError, tango.DevFailed):
        return None


def export_devices(db, ready):
    pid, server, *references = ready
    admin = f"dserver/{server}".lower()
    devices = (*DEVICES, (admin, "DServer"))
    if len(references) != len(devices) or not all(ior.startswith("IOR:") for ior in references):
        raise RuntimeError("Expected a direct IOR for each Gleam demo and its admin device")

    for (name, klass), ior in zip(devices, references):
        device = tango.DbDevInfo()
        device.name, device.klass, device.server = name, klass, server
        db.add_device(device)

        export = tango.DbDevExportInfo()
        export.name, export.ior, export.host = name, ior, HOST
        export.pid, export.version = int(pid), "5"
        db.export_device(export)
        info = db.get_device_info(name)
        if not info.exported or info.ior != ior or info.ds_full_name.lower() != server.lower():
            raise RuntimeError(f"Tango Database did not export {name} under {server}")

        client = tango.DeviceProxy(name)
        client.set_timeout_millis(2_000)
        client.ping()
        if client.name() != name:
            raise RuntimeError(f"Device lookup returned the wrong device for {name}")
        print(f"Exported and verified by name: {name}", flush=True)

    return server


def dashboard_environment(env, port):
    print("Preparing Phoenix LiveDashboard...", flush=True)
    return mix_runtime(DEMO / "dashboard", env) | {"TANGO_LAB_DASHBOARD_PORT": str(port)}


def verify_dashboard(url):
    with urlopen(url, timeout=5) as response:
        if b"Phoenix LiveDashboard" not in response.read():
            raise RuntimeError(f"Phoenix LiveDashboard did not render at {url}")

    with urlopen(f"{url}/processes?search=Tango+device", timeout=5) as response:
        processes = response.read()
    for name, _ in DEVICES:
        if f"Tango device: {name}".encode() not in processes:
            raise RuntimeError(f"LiveDashboard cannot see the demo process for {name}")


def run_lab(options, work, stack):
    port = local_port(options.port)
    address = f"{HOST}:{port}"
    os.environ["TANGO_HOST"] = address
    print(f"Starting a temporary Tango Database on {address}...", flush=True)
    prefix = Path(os.environ["CONDA_PREFIX"])
    schema = prefix / "share" / "tango" / "db"
    data = work / "mysql"
    mysql_socket = work / "mysql.sock"
    ready = work / "demo.ready"

    mysql_env = os.environ.copy()
    mysql_env.pop("MYSQL_PWD", None)
    mysqld = [
        "mysqld", "--no-defaults", f"--basedir={prefix}", f"--datadir={data}",
        f"--lc-messages-dir={prefix / 'share' / 'mysql'}", f"--plugin-dir={prefix / 'lib' / 'plugin'}",
    ]
    with (work / "mysql-init.log").open("wb") as log:
        subprocess.run(
            [*mysqld, "--initialize-insecure"], env=mysql_env,
            stdout=log, stderr=subprocess.STDOUT, check=True, timeout=60,
        )
    mysql_process = stack.enter_context(service(
        [*mysqld, f"--socket={mysql_socket}", f"--pid-file={work / 'mysql.pid'}",
         "--skip-networking", "--mysqlx=OFF", "--innodb-buffer-pool-size=32M"],
        work / "mysql.log", env=mysql_env,
    ))
    mysql = ["mysql", "--no-defaults", "--no-login-paths", "--protocol=SOCKET",
             f"--socket={mysql_socket}", "--user=root", "--connect-timeout=1"]

    def mysql_ready():
        result = subprocess.run(
            [*mysql, "--execute=SELECT 1"], stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, env=mysql_env, timeout=3,
        )
        return True if result.returncode == 0 else None

    wait_for(mysql_process, "MySQL", mysql_ready)
    with (schema / "create_db.sql").open("rb") as sql, (work / "schema.log").open("wb") as log:
        subprocess.run(
            [*mysql, "--commands", "--skip-system-command"],
            stdin=sql, stdout=log, stderr=subprocess.STDOUT,
            cwd=schema, env=mysql_env, check=True, timeout=45,
        )

    db_env = mysql_env | {
        "MYSQL_DATABASE": "tango", "MYSQL_HOST": "localhost", "MYSQL_USER": "root",
        "MYSQL_PASSWORD": "", "MYSQL_UNIX_PORT": str(mysql_socket),
    }
    database = stack.enter_context(service(
        ["Databaseds", "2", "-ORBendPoint", f"giop:tcp:{address}"],
        work / "databaseds.log", cwd=work, env=db_env,
    ))
    db = wait_for(database, "Tango Database", lambda: connect_database(port))

    env = stack.enter_context(beam_environment(events=True))
    env.pop("TANGO_LAB_DASHBOARD_PORT", None)
    dashboard_url = None
    if not options.no_dashboard:
        dashboard_port = local_port(options.dashboard_port, "--dashboard-port")
        dashboard_url = f"http://{HOST}:{dashboard_port}/dashboard"
        env = dashboard_environment(env, dashboard_port)

    demos = stack.enter_context(service(
        ["gleam", "run", "-m", "tango_demo/lab"], work / "demos.log", cwd=DEMO,
        env=env | {"TANGO_LAB_READY_FILE": str(ready)},
    ))
    references = wait_for(
        demos, "Gleam demos", lambda: ready.read_text().splitlines() if ready.is_file() else None
    )
    server_id = export_devices(db, references)
    if dashboard_url is not None:
        verify_dashboard(dashboard_url)
        print(f"Phoenix LiveDashboard (demo BEAM VM): {dashboard_url}", flush=True)

    if options.check:
        subprocess.run(["elixir", "test/event_publisher_test.exs"],
                       cwd=ROOT, env=env, check=True, timeout=15)
        subprocess.run(["gleam", "run", "-m", "tango_lab_check"],
                       cwd=DEMO, env=env, check=True, timeout=45)
        test_device = tango.DeviceProxy("sys/tg_test/1")
        if test_device.read_attribute("float_scalar").value != 1.5:
            raise RuntimeError("PyTango did not see the value written through the Gleam proxy")
        if test_device.polling_status():
            raise RuntimeError("The demos have no polling configured")
        print("PyTango and Gleam database lookup and readback checks passed.", flush=True)
        subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "test_change_events.py")],
            cwd=work, env=env, check=True, timeout=25,
        )
        subprocess.run(
            ["java", "-Djava.awt.headless=true", f"-DTANGO_HOST={address}",
             "-Dlogback.statusListenerClass=ch.qos.logback.core.status.NopStatusListener",
             "-cp", str(prefix / "share" / "java" / "Jive.jar"),
             str(DEMO / "test" / "JiveCheck.java"), server_id],
            cwd=work, env=env, check=True, timeout=45,
        )
        return

    if not options.headless:
        jive = stack.enter_context(service(["jive"], work / "jive.log", cwd=work, env=env))
        time.sleep(1)
        require_running(jive, "Jive")
        print("Started Jive against the lab database.", flush=True)

    print(f"\nIn another terminal: TANGO_HOST={address} pixi run --locked python", flush=True)
    print('Then try tango.DeviceProxy("sys/tg_test/1").read_attribute("float_scalar").value.', flush=True)
    print("Press Ctrl+C here to stop the lab and remove its temporary database.", flush=True)
    while True:
        for process, name in ((mysql_process, "MySQL"), (database, "Tango Database"), (demos, "Gleam demos")):
            require_running(process, name)
        time.sleep(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=10_000, help="loopback DB port (0 chooses a free port)")
    parser.add_argument("--headless", action="store_true", help="start the lab without opening Jive")
    parser.add_argument("--dashboard-port", type=int, default=4040, help="loopback HTTP port (0 chooses a free port)")
    parser.add_argument("--no-dashboard", action="store_true", help="do not build or start Phoenix LiveDashboard")
    parser.add_argument("--check", action="store_true", help="run integration checks and exit without Jive")
    options = parser.parse_args()
    if not 0 <= options.port <= 65_535:
        parser.error("--port must be between 0 and 65535")
    if not 0 <= options.dashboard_port <= 65_535:
        parser.error("--dashboard-port must be between 0 and 65535")
    if sys.platform.startswith("linux") and not os.environ.get("DISPLAY") and not (options.headless or options.check):
        parser.error("Jive needs a graphical session; use --headless to start without it")

    signal.signal(signal.SIGTERM, signal.default_int_handler)
    # MySQL's Unix socket needs a short absolute path on macOS and Linux.
    with TemporaryDirectory(prefix="tango-lab-", dir="/tmp") as temp:
        work = Path(temp)
        try:
            with ExitStack() as stack:
                run_lab(options, work, stack)
        except KeyboardInterrupt:
            print("\nTango lab stopped.", flush=True)
        except Exception as error:
            for log in sorted(work.glob("*.log")):
                text = log.read_text(errors="replace").strip()
                if text:
                    print(f"--- {log.name} ---\n{text[-4000:]}", file=sys.stderr)
            sys.exit(f"Tango lab: {error}")


if __name__ == "__main__":
    main()
