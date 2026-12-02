"""Compile the reused Elixir wire modules and run Gleam with them on the BEAM path."""

from contextlib import contextmanager
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
WIRE = ROOT.parent / "tango_ex" / "lib" / "tango"
WIRE_MODULES = (
    "attr_config.ex",
    "cdr.ex",
    "dev_error.ex",
    "dev_failed.ex",
    "dev_state.ex",
    "device.ex",
    "device/ops.ex",
    "event/topic.ex",
    "giop.ex",
    "ior.ex",
    "multi_dev_failed.ex",
    "op.ex",
    "reply.ex",
    "wire.ex",
    "wire/giop_cdr.ex",
)

EVENT_WIRE_MODULES = ("call_info.ex", "event_subscription.ex", "event.ex")


def mix_runtime(project, env):
    mix_env = env | {
        "MIX_ENV": "prod",
        "MIX_HOME": str(project / ".mix"),
        "HEX_HOME": str(project / ".hex"),
    }
    for args in (
        ["local.hex", "--force", "--if-missing"],
        ["local.rebar", "--force", "--if-missing"],
        ["deps.get", "--check-locked"],
        ["compile"],
    ):
        subprocess.run(["mix", *args], cwd=project, env=mix_env, check=True, timeout=120)
    paths = [str(project / "_build" / "prod" / "lib")]
    if env.get("ERL_LIBS"):
        paths.append(env["ERL_LIBS"])
    return env | {"ERL_LIBS": os.pathsep.join(paths)}


@contextmanager
def beam_environment(*, events=False):
    with TemporaryDirectory(prefix="tango-gleam-") as tmp:
        ebin = Path(tmp) / "tango_wire" / "ebin"
        ebin.mkdir(parents=True)
        env = os.environ.copy()
        modules = WIRE_MODULES
        if events:
            print("Preparing ZeroMQ event support...", flush=True)
            env = mix_runtime(ROOT / "demo" / "events", env)
            modules += EVENT_WIRE_MODULES
        sources = [WIRE / file for file in modules]
        sources += sorted((ROOT / "bridge").rglob("*.ex"))
        subprocess.run(
            ["elixirc", "--warnings-as-errors", "-o", str(ebin), *map(str, sources)],
            cwd=ROOT,
            env=env,
            check=True,
            timeout=60,
        )
        elixir_ebin = subprocess.check_output(
            ["elixir", "-e", "IO.puts(:code.lib_dir(:elixir, :ebin))"],
            cwd=ROOT,
            text=True,
            timeout=30,
        ).strip()
        libs = [tmp, str(Path(elixir_ebin).resolve().parents[1])]
        if env.get("ERL_LIBS"):
            libs.append(env["ERL_LIBS"])
        env["ERL_LIBS"] = os.pathsep.join(libs)
        yield env


def run_gleam(args, *, project_dir=ROOT, extra_env=None, timeout=None, events=False):
    with beam_environment(events=events) as env:
        return subprocess.run(
            ["gleam", *args], cwd=project_dir, env=env | (extra_env or {}), timeout=timeout
        ).returncode


if __name__ == "__main__":
    args = sys.argv[1:]
    events = args[:1] == ["--events"]
    sys.exit(run_gleam(args[1:] if events else args, project_dir=Path.cwd(), events=events))
