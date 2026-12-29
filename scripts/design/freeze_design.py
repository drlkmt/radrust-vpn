#!/usr/bin/env python3
"""Freeze a reviewed Penpot export as a new approved design revision.

Usage (from repository root):
  python scripts/design/freeze_design.py --approve "Approved in Penpot" --approved-by drlkmt --revision 1

Existing design/penpot/radrust-vpn-0.8.0.penpot and design-system.json are used by default;
pass --penpot PATH and/or --design-system PATH to copy fresh exports into the design bundle first.
"""

from __future__ import annotations

import argparse
import shutil
import sys
from datetime import datetime, timezone

sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import design_lib as dl  # noqa: E402


def ensure_ledger(header_only: bool = False) -> None:
    if dl.APPROVALS.exists():
        return
    text = [
        "# Журнал одобрений дизайна RadRust VPN",
        "",
        "Append-only история согласованных через Penpot редакций. Каждая строка соответствует",
        "утверждённому экспорту `design/penpot/radrust-vpn-0.8.0.penpot`; хеш в строке должен",
        "совпадать с `manifest.json` и фактическим SHA-256 архива.",
        "",
        "| Revision | Дата (UTC) | Penpot | SHA-256 .penpot | Кто согласовал | Что вошло |",
        "|---|---|---|---|---|---|",
        "",
    ]
    dl.APPROVALS.write_text("\n".join(text), encoding="utf-8", newline="\n")


def ledger_has_revision(revision: int) -> bool:
    if not dl.APPROVALS.exists():
        return False
    for line in dl.APPROVALS.read_text(encoding="utf-8").splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")] if line.strip().startswith("|") else []
        if len(cells) >= 6 and cells[0].isdigit() and int(cells[0]) == revision:
            return True
    return False


def validate_design_system(ds: dict, archive: dict) -> None:
    tokens = ds.get("tokens")
    colors = ds.get("colors")
    typographies = ds.get("typographies")
    components = ds.get("components")
    if not (isinstance(tokens, list) and isinstance(colors, list) and isinstance(typographies, list) and isinstance(components, list)):
        raise ValueError("design-system.json: tokens/colors/typographies/components must be lists")
    if not tokens or len({t.get('name') for t in tokens}) != len(tokens):
        raise ValueError("design-system.json: tokens must be a non-empty list of unique names")
    color_count = sum(1 for t in tokens if t.get('type') == 'color')
    if not colors or color_count != len(colors):
        raise ValueError(f"design-system.json: color token count {color_count} must match color assets {len(colors)}")
    if not typographies or not components:
        raise ValueError("design-system.json: typographies and components must not be empty")
    if not str(ds.get("tokenSet", "")).strip():
        raise ValueError("design-system.json: unexpected tokenSet")
    for token in tokens:
        if token.get("type") == "color":
            dl.token_hex(str(token.get("value", "")))
    names = {t.get("name") for t in tokens}
    for required in ["radius.tag", "radius.small", "radius.medium", "radius.large"]:
        if required not in names:
            raise ValueError(f"design-system.json: missing token {required}")
    if not all(str(t.get("name", "")).startswith("space.") for t in tokens if str(t.get("name", "")).startswith("space.")):
        raise ValueError("design-system.json: malformed spacing token")
    archive_pairs = {(c.get("path", ""), c.get("name", "")) for c in archive["component_entries"]}
    missing = [(c.get("path", ""), c.get("name", "")) for c in components if (c.get("path", ""), c.get("name", "")) not in archive_pairs]
    if missing:
        raise ValueError(f"design-system.json components missing in Penpot archive: {missing[:5]}")
    if not isinstance(ds.get("fonts"), list) or not all(f.get("family") for f in ds["fonts"]):
        raise ValueError("design-system.json: fonts are missing")


def code_contract(ds: dict, archive: dict) -> dict:
    colors = [t["name"].split(".", 1)[1] for t in ds["tokens"] if t.get("type") == "color"]
    radii = {}
    for t in ds["tokens"]:
        n = t.get("name", "")
        if n.startswith("radius."):
            radii[n.split(".", 1)[1]] = int(float(str(t["value"]).replace("px", "").strip()))
    sizes = ds.get("sizes", {})
    return {
        "themeFile": "src/bin/radrust_gui/theme.rs",
        "fontDir": "assets/fonts",
        "semanticColorTokens": colors,
        "radii": radii,
        "windows": {
            "WINDOW_W": sizes.get("narrow", {}).get("w", 440),
            "WINDOW_H": sizes.get("narrow", {}).get("h", 660),
            "TOPOLOGY_W": sizes.get("topology", {}).get("w", 920),
            "TITLEBAR_H": sizes.get("titlebar", 38),
        },
        "requiredTechnology": "penpot/" + ds.get("penpotVersion", "2.20.1"),
        "derivedCodeTokens": dl.DERIVED_CODE_TOKENS,
        "archiveFileId": archive["file_id"],
        "archiveFile": archive["file_name"],
        "archiveGeneratedBy": archive["generated_by"],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--penpot", type=str, default=None, help="fresh .penpot export to copy into design/penpot")
    parser.add_argument("--design-system", type=str, default=None, help="fresh design-system.json to copy into design/penpot")
    parser.add_argument("--revision", type=int, default=None)
    parser.add_argument("--approve", type=str, required=True, help="human approval note recorded in APPROVALS.md")
    parser.add_argument("--approved-by", type=str, default="drlkmt")
    parser.add_argument("--approved-at", type=str, default=None, help="ISO UTC timestamp (default: now)")
    args = parser.parse_args()

    dl.DESIGN_DIR.mkdir(parents=True, exist_ok=True)
    if args.penpot:
        src = __import__("pathlib").Path(args.penpot).resolve()
        if src != dl.PENPOT_FILE.resolve():
            shutil.copyfile(src, dl.PENPOT_FILE)
    if args.design_system:
        src = __import__("pathlib").Path(args.design_system).resolve()
        if src != dl.DESIGN_SYSTEM.resolve():
            shutil.copyfile(src, dl.DESIGN_SYSTEM)
    for required in [dl.PENPOT_FILE, dl.DESIGN_SYSTEM, dl.SPEC_MD, dl.SPEC_JSON]:
        if not required.is_file():
            raise SystemExit(f"missing required design artifact: {dl.rel(required)}")

    old = dl.load_json(dl.MANIFEST) if dl.MANIFEST.exists() else None
    old_rev = int(old.get("revision", 0)) if isinstance(old, dict) else 0
    revision = args.revision if args.revision is not None else old_rev + 1
    if revision < 1:
        raise SystemExit("revision must be >= 1")
    if old_rev and revision <= old_rev:
        raise SystemExit(f"new design revision must be greater than current revision {old_rev}; got {revision}")
    if not args.approve.strip():
        raise SystemExit("approval note must not be empty")

    archive = dl.parse_penpot(dl.PENPOT_FILE)
    ds = dl.load_json(dl.DESIGN_SYSTEM)
    validate_design_system(ds, archive)
    approved_at = args.approved_at or datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")
    penpot_sha = dl.sha256_file(dl.PENPOT_FILE)
    ds_sha = dl.sha256_file(dl.DESIGN_SYSTEM)

    manifest = {
        "schemaVersion": 1,
        "designVersion": str(ds.get("designVersion", "0.8.0")),
        "revision": revision,
        "status": "approved",
        "approvedAt": approved_at,
        "approvedBy": args.approved_by,
        "approvalNote": args.approve.strip(),
        "penpot": {
            "version": str(ds.get("penpotVersion", "2.20.1")),
            "project": "RadRust VPN — Design 0.8.0",
            "file": archive["file_name"],
            "archiveFormat": "penpot/export-files",
            "archiveVersion": 1,
        },
        "artifacts": {
            "penpotFile": {"path": dl.PENPOT_FILE.name, "sha256": penpot_sha, "bytes": dl.PENPOT_FILE.stat().st_size},
            "designSystem": {"path": dl.DESIGN_SYSTEM.name, "sha256": ds_sha, "bytes": dl.DESIGN_SYSTEM.stat().st_size},
            "designSpecMarkdown": {"path": dl.SPEC_MD.name, "sha256": dl.sha256_file(dl.SPEC_MD)},
            "designSpecJson": {"path": dl.SPEC_JSON.name, "sha256": dl.sha256_file(dl.SPEC_JSON)},
        },
        "inventory": {
            "pages": archive["pages"],
            "counts": {
                "pages": len(archive["pages"]),
                "boards": sum(len(p["boards"]) for p in archive["pages"]),
                "components": len(ds["components"]),
                "tokens": len(ds["tokens"]),
                "colors": len(ds["colors"]),
                "typographies": len(ds["typographies"]),
                "archiveComponentEntries": len(archive["component_entries"]),
            },
        },
        "codeContract": code_contract(ds, archive),
        "uiPolicy": {
            "sourceOfTruth": "design/penpot/" + dl.PENPOT_FILE.name,
            "lockFile": "design/penpot/ui-lock.json",
            "approvedChangesFile": "design/penpot/approved-changes.json",
            "ledgerFile": "design/penpot/APPROVALS.md",
            "rule": "UI/design changes require an approved Penpot change and an updated ui-lock.json reference.",
        },
    }
    dl.write_json(dl.MANIFEST, manifest)
    ensure_ledger()
    if not ledger_has_revision(revision):
        note = args.approve.strip().replace("|", "/").replace("\n", " ")
        row = f"| {revision} | {approved_at} | {manifest['penpot']['version']} | `{penpot_sha}` | {args.approved_by} | {note} |"
        with dl.APPROVALS.open("a", encoding="utf-8", newline="\n") as fh:
            fh.write(row + "\n")
    print(f"Frozen approved design revision {revision}: {len(archive['pages'])} pages, {manifest['inventory']['counts']['boards']} boards, {len(ds['components'])} components, sha256={penpot_sha}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
