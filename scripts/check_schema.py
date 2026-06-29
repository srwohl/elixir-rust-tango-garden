#!/usr/bin/env python3
"""Validate the IR goldens against the *portable* lock (schema/tango-ir.schema.json).

The Elixir `Tango.IR.Validate` module and this JSON Schema are two statements of
the same invariants — the Elixir one for the emitter's fast-fail, the JSON Schema
one as the language-neutral contract a Rust/Go/C port consumes. They must agree.
This script is the external, language-neutral half of that check: it confirms the
schema is well-formed and that every committed ir/*.ir.json satisfies it.

    python3 scripts/check_schema.py        # from repo root

Requires `jsonschema` (pip install jsonschema). Exits non-zero on any failure.
"""
import glob
import json
import os
import sys

from jsonschema import Draft7Validator

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def main() -> int:
    schema_path = os.path.join(ROOT, "schema", "tango-ir.schema.json")
    schema = json.load(open(schema_path))
    Draft7Validator.check_schema(schema)  # the lock must itself be valid
    validator = Draft7Validator(schema)

    goldens = sorted(glob.glob(os.path.join(ROOT, "ir", "*.ir.json")))
    if not goldens:
        print("no ir/*.ir.json goldens found — run scripts/gen_ir.exs --all", file=sys.stderr)
        return 1

    ok = fail = 0
    for path in goldens:
        doc = json.load(open(path))
        errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
        if errors:
            fail += 1
            print(f"FAIL {os.path.relpath(path, ROOT)}")
            for e in errors[:3]:
                loc = "/".join(map(str, e.path)) or "$"
                print(f"   @{loc}: {e.message[:160]}")
        else:
            ok += 1

    print(f"schema ok; {ok} valid, {fail} invalid (of {len(goldens)})")
    return 1 if fail else 0


if __name__ == "__main__":
    sys.exit(main())
