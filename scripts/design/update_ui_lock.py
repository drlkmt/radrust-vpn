#!/usr/bin/env python3
"""Update design/penpot/ui-lock.json after an approved UI/design implementation change.

The first baseline is created with --init (no CB reference required). Every later lock update
must reference at least one approved change ID from design/penpot/approved-changes.json.
"""

from __future__ import annotations

import argparse
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import design_lib as dl  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--init", action="store_true", help="create the initial baseline lock (no refs)")
    parser.add_argument("--force", action="store_true", help="allow overwriting an existing lock with --init")
    parser.add_argument("--ref", action="append", default=[], help="approved CB id implemented by this change (repeatable)")
    parser.add_argument("--note", type=str, default="")
    args = parser.parse_args()

    if not dl.MANIFEST.is_file():
        raise SystemExit("missing design/penpot/manifest.json; run freeze_design.py first")
    manifest = dl.load_json(dl.MANIFEST)
    revision = int(manifest.get("revision", 0))
    if revision < 1:
        raise SystemExit("manifest has no approved revision")

    changes_doc = dl.load_json(dl.APPROVED_CHANGES)
    changes = {c["id"]: c for c in changes_doc.get("changes", [])}
    refs = sorted(set(args.ref))

    if args.init:
        if dl.UI_LOCK.exists() and not args.force:
            raise SystemExit("ui-lock.json already exists; use --ref CB-xxx without --init")
        if refs:
            raise SystemExit("--init baseline must not include --ref; use normal update with --ref for approved UI changes")
        baseline = True
        note = args.note or "baseline UI implementation v0.8.0 at approved design revision 1"
    else:
        if not refs:
            raise SystemExit("at least one --ref CB-xxx is required for a non-baseline UI lock update")
        for ref in refs:
            change = changes.get(ref)
            if not change:
                raise SystemExit(f"unknown approved change id: {ref}")
            if change.get("status") not in {"pending", "in_progress", "done"}:
                raise SystemExit(f"change {ref} has unsupported status {change.get('status')!r}")
        baseline = False
        note = args.note or "approved UI implementation: " + ", ".join(refs)

    files = dl.ui_lock_expected()
    lock = {
        "schemaVersion": 1,
        "designRevision": revision,
        "generatedAt": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "baseline": baseline,
        "lastApprovedRefs": refs,
        "note": note,
        "files": files,
    }
    dl.write_json(dl.UI_LOCK, lock)
    print(f"ui-lock.json updated: {len(files)} governed files, designRevision={revision}, baseline={baseline}, refs={refs or 'none'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
