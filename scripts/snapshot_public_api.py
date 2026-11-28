#!/usr/bin/env python3
"""Guard the stabilized root-level Rust API by its exported names.

The snapshot is deliberately a name inventory, not an ABI or signature
compatibility proof. `tests/public_api.rs` is the compile-time consumer probe.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
LIB = ROOT / "src/lib.rs"
FACADE = ROOT / "src/facade.rs"
SNAPSHOT = ROOT / "docs/public-api-fastcq.json"


def collect() -> dict[str, list[str]]:
    lib = LIB.read_text(encoding="utf-8")
    facade = FACADE.read_text(encoding="utf-8")
    exports = re.search(r"pub use facade::\{(.*?)\};", lib, re.S)
    if exports is None:
        raise ValueError("crate root must declare selective facade re-exports")
    root_exports = sorted(
        name.strip()
        for name in exports.group(1).replace("\n", " ").split(",")
        if name.strip()
    )
    public_types = sorted(
        set(re.findall(r"^pub (?:struct|enum|type|trait) ([A-Za-z_][A-Za-z0-9_]*)", facade, re.M))
    )
    public_methods = sorted(
        set(re.findall(r"^\s+pub (?:async )?fn ([A-Za-z_][A-Za-z0-9_]*)\s*\(", facade, re.M))
    )
    return {
        "root_exports": root_exports,
        "public_modules": sorted(
            set(re.findall(r"^pub mod ([A-Za-z_][A-Za-z0-9_]*)\s*;", lib, re.M))
        ),
        "facade_types": public_types,
        "facade_methods": public_methods,
    }


def main() -> int:
    try:
        actual = collect()
    except (OSError, ValueError) as error:
        print(f"public API snapshot: {error}", file=sys.stderr)
        return 1

    if len(sys.argv) == 2 and sys.argv[1] == "--write":
        SNAPSHOT.write_text(json.dumps(actual, indent=2) + "\n", encoding="utf-8")
        print(f"public API snapshot written: {SNAPSHOT.relative_to(ROOT)}")
        return 0

    try:
        expected = json.loads(SNAPSHOT.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        print(f"public API snapshot: cannot read snapshot: {error}", file=sys.stderr)
        return 1
    if actual != expected:
        print("public API names differ from docs/public-api-fastcq.json", file=sys.stderr)
        for key in sorted(set(actual) | set(expected)):
            before = set(expected.get(key, []))
            after = set(actual.get(key, []))
            if before != after:
                print(f"{key}: added={sorted(after-before)} removed={sorted(before-after)}", file=sys.stderr)
        return 1
    print(
        "public API snapshot: "
        f"{len(actual['root_exports'])} root exports, "
        f"{len(actual['facade_types'])} facade types, "
        f"{len(actual['facade_methods'])} methods"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
