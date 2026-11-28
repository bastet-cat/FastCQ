#!/usr/bin/env python3
"""Check that every versioned acceptance check has an explicit probe record."""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
CHECKS = ROOT / "docs/checks-fastcq.md"
CATALOG = ROOT / "docs/acceptance-checks-fastcq.json"
MATRIX = ROOT / "docs/probe-matrix-fastcq.json"
VALID_STATUSES = {"planned", "partial", "implemented", "external"}
CHECK_ID = re.compile(r"^### ([A-Z][0-9]{2}-C[0-9]+)$", re.MULTILINE)


def main() -> int:
    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
    catalog_ids = catalog.get("check_ids")
    if not isinstance(catalog_ids, list) or any(not isinstance(value, str) for value in catalog_ids):
        print("acceptance catalog: 'check_ids' must be an array of strings", file=sys.stderr)
        return 1
    document_ids = set(catalog_ids)
    if CHECKS.is_file():
        source_ids = set(CHECK_ID.findall(CHECKS.read_text(encoding="utf-8")))
        if source_ids != document_ids:
            print("acceptance catalog: IDs differ from docs/checks-fastcq.md", file=sys.stderr)
            return 1
    matrix = json.loads(MATRIX.read_text(encoding="utf-8"))
    entries = matrix.get("entries")
    if not isinstance(entries, list):
        print("probe matrix: 'entries' must be an array", file=sys.stderr)
        return 1

    errors: list[str] = []
    matrix_ids: list[str] = []
    for entry in entries:
        check_id = entry.get("id")
        if not isinstance(check_id, str):
            errors.append("entry without string id")
            continue
        matrix_ids.append(check_id)
        for field in ("kind", "status", "owner", "probe", "target", "oracle"):
            if not isinstance(entry.get(field), str) or not entry[field].strip():
                errors.append(f"{check_id}: missing non-empty {field}")
        if entry.get("status") not in VALID_STATUSES:
            errors.append(f"{check_id}: invalid status {entry.get('status')!r}")
        if entry.get("status") == "partial" and not entry.get("gaps"):
            errors.append(f"{check_id}: partial probe must list the acceptance gaps")
        if entry.get("status") == "implemented" and entry.get("gaps"):
            errors.append(f"{check_id}: implemented probe cannot retain acceptance gaps")
        target = entry.get("target", "")
        if entry.get("owner") == "maat" and not target.startswith("maat "):
            errors.append(f"{check_id}: Maat-owned probe must name an integration-suite target")
        elif entry.get("owner") == "fastcq" and target.startswith("maat "):
            errors.append(f"{check_id}: FastCQ-owned probe cannot target the Maat suite")
        elif entry.get("status") in {"implemented", "partial"}:
            target_path = target.split("::", 1)[0]
            target_file = ROOT / target_path
            if not target_file.is_file():
                errors.append(f"{check_id}: {entry['status']} target does not exist: {target_path}")
            elif not re.search(
                rf"\bfn\s+{re.escape(entry['probe'])}\b",
                target_file.read_text(encoding="utf-8"),
            ):
                errors.append(
                    f"{check_id}: probe function {entry['probe']!r} not found in {target_path}"
                )

    duplicates = sorted({check_id for check_id in matrix_ids if matrix_ids.count(check_id) > 1})
    missing = sorted(document_ids - set(matrix_ids))
    stale = sorted(set(matrix_ids) - document_ids)
    if duplicates:
        errors.append(f"duplicate matrix IDs: {', '.join(duplicates)}")
    if missing:
        errors.append(f"checks without probe records: {', '.join(missing)}")
    if stale:
        errors.append(f"probe records without check headings: {', '.join(stale)}")

    planned = sum(entry.get("status") == "planned" for entry in entries)
    partial = sum(entry.get("status") == "partial" for entry in entries)
    implemented = sum(entry.get("status") == "implemented" for entry in entries)
    print(
        f"probe matrix: {len(entries)} checks mapped; "
        f"{implemented} implemented, {partial} partial, {planned} planned"
    )
    if errors:
        print("\n".join(f"ERROR: {error}" for error in errors), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
