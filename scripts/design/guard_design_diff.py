#!/usr/bin/env python3
"""Guard design/UI changes: require an updated UI lock tied to an approved Penpot change.

Runs in CI against a git diff (--base REF) or locally with an explicit file list (--files ...).
Exit code 0 = allowed, 1 = blocked by design governance, 2 = invocation error.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import design_lib as dl  # noqa: E402
import verify_design as vd  # noqa: E402


def git_changed(base: str) -> list[str]:
    res = subprocess.run(["git", "-C", str(dl.ROOT), "diff", "--name-only", "--diff-filter=ACMRTUXB", f"{base}...HEAD"], capture_output=True, text=True, encoding="utf-8")
    if res.returncode != 0:
        raise RuntimeError(f"git diff failed for base {base!r}: {res.stderr.strip()}")
    return [line.strip().replace("\\", "/") for line in res.stdout.splitlines() if line.strip()]


def lock_existed_in_base(base: str) -> bool:
    res = subprocess.run(["git", "-C", str(dl.ROOT), "cat-file", "-e", f"{base}:design/penpot/ui-lock.json"], capture_output=True)
    return res.returncode == 0


def is_locked_ui(path: str, locked: set[str]) -> bool:
    if path in locked:
        return True
    return (
        path.startswith("src/bin/radrust_gui/")
        or path == "src/bin/radrust-gui.rs"
        or path == "docs/DESIGN.md"
        or path.startswith("docs/screenshots/roster-") and path.endswith(".png")
        or path.startswith("assets/fonts/")
        or path.startswith("assets/radrust-icon")
        or path == "scripts/generate_icon.py"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="git revision to diff against (common ancestor), e.g. origin/main")
    parser.add_argument("--files", nargs="*", help="explicit changed-file list for local tests")
    parser.add_argument("--no-verify", action="store_true", help="skip the full verify_design.py pass (tests only)")
    args = parser.parse_args()

    errors: list[str] = []
    if args.files is not None:
        changed = sorted({p.replace("\\", "/").strip() for p in args.files if p.strip()})
        bootstrap = False
    elif args.base:
        try:
            changed = sorted(set(git_changed(args.base)))
            bootstrap = (not lock_existed_in_base(args.base)) and dl.UI_LOCK.is_file()
        except Exception as exc:
            print(f"DESIGN GUARD ERROR: {exc}", file=sys.stderr)
            return 2
    else:
        print("DESIGN GUARD ERROR: pass --base REF or --files ...", file=sys.stderr)
        return 2

    if not changed:
        print("DESIGN GUARD OK: no changed files")
        return 0

    # Full bundle/code consistency is always part of the gate unless explicitly disabled for unit tests.
    if not args.no_verify:
        ver_errors, _ = vd.verify_repo()
        if ver_errors:
            errors.extend("verify_design: " + e for e in ver_errors)

    locked_now = set(dl.ui_lock_expected())
    locked_changed = sorted(p for p in changed if is_locked_ui(p, locked_now))
    lock_changed = "design/penpot/ui-lock.json" in changed
    design_changed = [p for p in changed if dl.is_design_artifact(p)]
    penpot_sources_changed = [p for p in changed if dl.is_design_source(p)]
    approval_record_changed = any(p in changed for p in ["design/penpot/manifest.json", "design/penpot/APPROVALS.md"])
    source_data_changed = any(p in changed for p in ["design/penpot/radrust-vpn-0.8.0.penpot", "design/penpot/design-system.json"])

    if locked_changed and not bootstrap:
        if not lock_changed:
            errors.append(
                "UI/design-governed files changed without updating design/penpot/ui-lock.json; "
                "implement an approved Penpot change (CB-xxx) and run: python scripts/design/update_ui_lock.py --ref CB-xxx"
            )
        else:
            try:
                lock = dl.load_json(dl.UI_LOCK)
                refs = lock.get("lastApprovedRefs", [])
                if lock.get("baseline") is True or not refs:
                    errors.append("ui-lock.json still has no approved CB reference; run update_ui_lock.py --ref CB-xxx (not --init) for real UI changes")
            except Exception as exc:
                errors.append(f"cannot read ui-lock.json: {exc}")

    if lock_changed and not locked_changed and not bootstrap:
        errors.append("design/penpot/ui-lock.json changed without any governed UI/design file changes; noisy lock update is not allowed")

    if source_data_changed:
        if not approval_record_changed:
            errors.append("Penpot design bundle changed without updating manifest.json and APPROVALS.md; run freeze_design.py with explicit approval")
    if penpot_sources_changed and not any(p in changed for p in ["design/penpot/manifest.json", "design/penpot/APPROVALS.md"]):
        errors.append("design approval sources changed without manifest.json/APPROVALS.md update")

    if errors:
        print("DESIGN GUARD FAILED:")
        for e in errors:
            print(" - " + e)
        return 1
    print(f"DESIGN GUARD OK: {len(changed)} changed files; locked UI={len(locked_changed)}; bootstrap={bootstrap}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
