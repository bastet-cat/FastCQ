#!/usr/bin/env python3
"""Codex project-hook adapter for FastCQ's repository validation gates."""

from __future__ import annotations

import json
import subprocess
import sys
import tomllib
from pathlib import Path
from typing import Callable, TextIO


Runner = Callable[[str, Path], subprocess.CompletedProcess[str]]


def repository_root(cwd: str) -> Path | None:
    try:
        result = subprocess.run(
            ["git", "-C", cwd, "rev-parse", "--show-toplevel"],
            check=True,
            capture_output=True,
            text=True,
            timeout=5,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    return Path(result.stdout.strip())


def is_fastcq(root: Path) -> bool:
    try:
        with (root / "Cargo.toml").open("rb") as cargo_file:
            return tomllib.load(cargo_file).get("package", {}).get("name") == "fastcq"
    except (OSError, tomllib.TOMLDecodeError):
        return False


def run_gate(mode: str, root: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "scripts/check-fastcq.sh", mode],
        cwd=root,
        capture_output=True,
        text=True,
        timeout=900 if mode == "full" else 120,
        check=False,
    )


def emit(payload: dict[str, object], output: TextIO = sys.stdout) -> None:
    output.write(json.dumps(payload, ensure_ascii=False) + "\n")


def handle_event(event: object, runner: Runner = run_gate) -> dict[str, object]:
    if not isinstance(event, dict):
        return {"systemMessage": "FastCQ hook received an invalid event shape."}

    root = repository_root(str(event.get("cwd") or "."))
    if root is None or not is_fastcq(root):
        return {"continue": True}

    event_name = event.get("hook_event_name")
    if event_name == "PostToolUse":
        result = runner("quick", root)
        if result.returncode:
            return {
                "systemMessage": (
                    "FastCQ quick probes failed after an edit. Run "
                    "scripts/check-fastcq.sh quick and fix the reported checks."
                )
            }
        return {"continue": True}

    if event_name == "Stop":
        result = runner("full", root)
        if result.returncode == 0:
            return {"continue": True}
        reason = (
            "FastCQ final validation failed. Run scripts/check-fastcq.sh full, "
            "fix the failing checks, and report any still-pending acceptance checks."
        )
        if event.get("stop_hook_active"):
            return {"continue": False, "systemMessage": reason}
        return {"decision": "block", "reason": reason}

    return {"continue": True}


def main(input_stream: TextIO = sys.stdin, output_stream: TextIO = sys.stdout) -> int:
    try:
        event = json.load(input_stream)
    except (json.JSONDecodeError, OSError, UnicodeError):
        emit({"systemMessage": "FastCQ hook received invalid event JSON."}, output_stream)
        return 0
    emit(handle_event(event), output_stream)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
