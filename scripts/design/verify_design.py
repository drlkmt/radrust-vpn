#!/usr/bin/env python3
"""Verify that the approved Penpot design bundle is intact and matches the GUI code contract."""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import design_lib as dl  # noqa: E402


def fail(errors: list[str], message: str) -> None:
    errors.append(message)


def parse_theme(theme_path: Path, errors: list[str]):
    if not theme_path.is_file():
        fail(errors, f"missing theme file: {theme_path}")
        return {}, {}, {}, ""
    text = theme_path.read_text(encoding="utf-8")
    colors = {}
    for m in re.finditer(r"const\s+(\w+)\s*:\s*Color32\s*=\s*Color32::from_rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\);", text):
        colors[m.group(1)] = (int(m.group(2)), int(m.group(3)), int(m.group(4)))
    radii = {}
    for m in re.finditer(r"const\s+RADIUS_(TAG|SMALL|MEDIUM|LARGE)\s*:\s*u8\s*=\s*(\d+)\s*;", text):
        radii[m.group(1).lower()] = int(m.group(2))
    windows = {}
    for name in ["WINDOW_W", "WINDOW_H", "TOPOLOGY_W", "TITLEBAR_H"]:
        m = re.search(r"const\s+" + name + r"\s*:\s*f32\s*=\s*([0-9.]+)\s*;", text)
        if m:
            windows[name] = float(m.group(1))
            if windows[name].is_integer():
                windows[name] = int(windows[name])
    return colors, radii, windows, text


def parse_ledger(errors: list[str]) -> list[dict]:
    if not dl.APPROVALS.is_file():
        fail(errors, "missing design/penpot/APPROVALS.md")
        return []
    rows = []
    seen = set()
    for line in dl.APPROVALS.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped.startswith("|"):
            continue
        cells = [c.strip() for c in stripped.strip("|").split("|")]
        if len(cells) < 6 or not cells[0].isdigit():
            continue
        rev = int(cells[0])
        if rev in seen:
            fail(errors, f"APPROVALS.md: duplicate revision {rev}")
        seen.add(rev)
        rows.append({"revision": rev, "date": cells[1], "penpot": cells[2], "sha256": cells[3].strip("` ").lower(), "approvedBy": cells[4], "note": cells[5]})
    if not rows:
        fail(errors, "APPROVALS.md: no approval rows")
    return rows


def verify_repo() -> tuple[list[str], dict]:
    errors: list[str] = []
    summary = {}
    if not dl.DESIGN_DIR.is_dir():
        return ["missing design/penpot directory"], summary

    # 1. No stray files/secrets in design bundle
    actual = sorted(p.name for p in dl.DESIGN_DIR.iterdir())
    allowed = sorted(dl.ALLOWED_DESIGN_FILES)
    extra = [n for n in actual if n not in allowed]
    missing_files = [n for n in allowed if n not in actual]
    if extra:
        fail(errors, f"design/penpot contains unexpected files: {extra}")
    if missing_files:
        fail(errors, f"design/penpot is missing files: {missing_files}")
    for p in dl.DESIGN_DIR.iterdir():
        if p.is_symlink() or not p.is_file():
            fail(errors, f"design/penpot entries must be regular files: {p.name}")

    # 2. Manifest and approval
    if not dl.MANIFEST.is_file():
        return errors + ["missing design/penpot/manifest.json"], summary
    try:
        manifest = dl.load_json(dl.MANIFEST)
    except Exception as exc:
        return errors + [f"invalid manifest.json: {exc}"], summary
    if manifest.get("schemaVersion") != 1:
        fail(errors, "manifest.json: schemaVersion must be 1")
    if manifest.get("status") != "approved":
        fail(errors, "manifest.json: design revision is not approved")
    revision = manifest.get("revision")
    if not isinstance(revision, int) or revision < 1:
        fail(errors, "manifest.json: revision must be a positive integer")
    for field in ["approvedAt", "approvedBy", "approvalNote"]:
        if not str(manifest.get(field, "")).strip():
            fail(errors, f"manifest.json: missing approval field {field}")
    if str(manifest.get("designVersion", "")) != "0.8.0":
        fail(errors, f"manifest.json: unexpected designVersion {manifest.get('designVersion')}")

    # 3. Artifact hashes
    artifacts = manifest.get("artifacts", {})
    for key, filename in [("penpotFile", dl.PENPOT_FILE.name), ("designSystem", dl.DESIGN_SYSTEM.name), ("designSpecMarkdown", dl.SPEC_MD.name), ("designSpecJson", dl.SPEC_JSON.name)]:
        entry = artifacts.get(key, {})
        path = dl.DESIGN_DIR / entry.get("path", filename)
        if not path.is_file():
            fail(errors, f"manifest: missing artifact {key}")
            continue
        if path.name != filename:
            fail(errors, f"manifest: artifact {key} should point to {filename}")
        actual_sha = dl.sha256_file(path)
        if entry.get("sha256") != actual_sha:
            fail(errors, f"{filename}: sha256 mismatch with manifest.json (expected {entry.get('sha256')}, got {actual_sha})")
        if "bytes" in entry and entry["bytes"] != path.stat().st_size:
            fail(errors, f"{filename}: byte size mismatch with manifest.json")

    # 4. Penpot archive integrity and inventory
    try:
        archive = dl.parse_penpot(dl.PENPOT_FILE)
    except Exception as exc:
        return errors + [f"Penpot archive error: {exc}"], summary
    penpot_meta = manifest.get("penpot", {})
    if archive["generated_by"] != "penpot/2.20.1" or penpot_meta.get("version") != "2.20.1":
        fail(errors, f"unexpected Penpot archive version: {archive['generated_by']!r} / manifest {penpot_meta.get('version')!r}")
    if archive["file_name"] != penpot_meta.get("file"):
        fail(errors, f"Penpot file name mismatch: archive {archive['file_name']!r}, manifest {penpot_meta.get('file')!r}")
    inventory = manifest.get("inventory", {})
    if inventory.get("pages") != archive["pages"]:
        fail(errors, "manifest inventory pages/boards do not match the .penpot archive")
    computed_counts = {
        "pages": len(archive["pages"]),
        "boards": sum(len(p["boards"]) for p in archive["pages"]),
        "archiveComponentEntries": len(archive["component_entries"]),
    }
    counts = inventory.get("counts", {})
    for key, value in computed_counts.items():
        if counts.get(key) != value:
            fail(errors, f"manifest inventory counts.{key} mismatch (expected {value}, got {counts.get(key)})")

    # 5. Design system snapshot
    try:
        ds = dl.load_json(dl.DESIGN_SYSTEM)
    except Exception as exc:
        return errors + [f"invalid design-system.json: {exc}"], summary
    tokens = ds.get("tokens", [])
    colors = ds.get("colors", [])
    typographies = ds.get("typographies", [])
    components = ds.get("components", [])
    if not tokens:
        fail(errors, "design-system.json: tokens list is empty")
    token_names = [t.get("name") for t in tokens]
    if len(set(token_names)) != len(token_names):
        fail(errors, "design-system.json: duplicate token names")
    color_tokens = {}
    for t in tokens:
        if t.get("type") == "color":
            try:
                color_tokens[t["name"].split(".", 1)[1]] = dl.token_hex(str(t.get("value", "")))
            except Exception as exc:
                fail(errors, f"design-system.json: {t.get('name')}: {exc}")
    if not colors or len(color_tokens) != len(colors):
        fail(errors, f"design-system.json: color token count {len(color_tokens)} must match color assets {len(colors)}")
    else:
        asset_map = {c.get("name"): c.get("color") for c in colors}
        for key, rgb in color_tokens.items():
            hx = f"#{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}"
            if key not in asset_map or str(asset_map[key]).upper() != hx:
                fail(errors, f"design-system.json: color asset {key} does not match token {hx}")
    if not typographies:
        fail(errors, "design-system.json: typographies list is empty")
    if not components:
        fail(errors, "design-system.json: components list is empty")
    families = {f.get("family") for f in ds.get("fonts", [])}
    if not {"Onest", "IBM Plex Mono"}.issubset(families):
        fail(errors, "design-system.json: Onest/IBM Plex Mono font definitions are missing")
    archive_pairs = {(c.get("path", ""), c.get("name", "")) for c in archive["component_entries"]}
    for comp in components:
        pair = (comp.get("path", ""), comp.get("name", ""))
        if pair not in archive_pairs:
            fail(errors, f"design-system.json component missing from archive: {pair}")
            break
    ds_counts = manifest.get("inventory", {}).get("counts", {})
    for key, value in [("components", len(components)), ("tokens", len(tokens)), ("colors", len(colors)), ("typographies", len(typographies)), ("pages", len(archive["pages"])), ("boards", computed_counts["boards"])]:
        if ds_counts.get(key) != value:
            fail(errors, f"manifest counts.{key} mismatch (expected {value}, got {ds_counts.get(key)})")

    # 6. Code contract: theme.rs / assets / fonts
    contract = manifest.get("codeContract", {})
    if sorted(contract.get("semanticColorTokens", [])) != sorted(color_tokens):
        fail(errors, "manifest codeContract.semanticColorTokens differs from Penpot color tokens")
    theme_path = dl.ROOT / contract.get("themeFile", "src/bin/radrust_gui/theme.rs")
    theme_colors, theme_radii, theme_windows, theme_text = parse_theme(theme_path, errors)
    for key, rgb in color_tokens.items():
        if key not in theme_colors:
            fail(errors, f"theme.rs missing semantic color token {key}")
        elif theme_colors[key] != rgb:
            fail(errors, f"theme.rs {key} = {theme_colors[key]} differs from Penpot token {rgb}")
    radii_tokens = {}
    for t in tokens:
        if str(t.get("name", "")).startswith("radius."):
            radii_tokens[str(t["name"]).split(".", 1)[1]] = int(float(str(t["value"]).replace("px", "").strip()))
    for key, value in radii_tokens.items():
        if theme_radii.get(key) != value:
            fail(errors, f"theme.rs RADIUS_{key.upper()} does not match Penpot radius.{key} ({value})")
    expected_windows = {"WINDOW_W": 440, "WINDOW_H": 660, "TOPOLOGY_W": 920, "TITLEBAR_H": 38}
    for key, value in expected_windows.items():
        if theme_windows.get(key) != value or contract.get("windows", {}).get(key) != value:
            fail(errors, f"window geometry {key} must be {value} per Penpot contract (theme={theme_windows.get(key)}, manifest={contract.get('windows', {}).get(key)})")
    required_fonts = ["Onest-Regular.ttf", "Onest-Medium.ttf", "Onest-SemiBold.ttf", "IBMPlexMono-Regular.ttf", "IBMPlexMono-Medium.ttf"]
    font_dir = dl.ROOT / contract.get("fontDir", "assets/fonts")
    for font in required_fonts:
        if not (font_dir / font).is_file():
            fail(errors, f"missing design font asset: assets/fonts/{font}")
        if f"/assets/fonts/{font}" not in theme_text:
            fail(errors, f"theme.rs does not embed assets/fonts/{font}")

    # 7. Approval ledger
    ledger = parse_ledger(errors)
    current_rows = [r for r in ledger if r["revision"] == revision]
    if len(current_rows) != 1:
        fail(errors, f"APPROVALS.md must contain exactly one row for revision {revision}")
    else:
        row = current_rows[0]
        if row["sha256"] != artifacts.get("penpotFile", {}).get("sha256", "").lower():
            fail(errors, "APPROVALS.md hash does not match manifest/.penpot sha256")
        if row["approvedBy"] != manifest.get("approvedBy"):
            fail(errors, "APPROVALS.md approvedBy does not match manifest.approvedBy")
        if row["penpot"] != manifest.get("penpot", {}).get("version"):
            fail(errors, "APPROVALS.md Penpot version does not match manifest")
    if not any(r["revision"] == revision for r in ledger):
        fail(errors, f"APPROVALS.md: no approval entry for revision {revision}")

    # 8. Approved change registry
    try:
        changes_doc = dl.load_json(dl.APPROVED_CHANGES)
    except Exception as exc:
        return errors + [f"invalid approved-changes.json: {exc}"], summary
    changes = changes_doc.get("changes", [])
    if not isinstance(changes, list) or len(changes) < 10:
        fail(errors, "approved-changes.json: expected at least CB-001…CB-010")
    if changes_doc.get("designRevision", revision) > revision:
        fail(errors, "approved-changes.json designRevision is newer than manifest revision")
    change_ids = []
    for c in changes:
        cid = c.get("id", "")
        if not re.fullmatch(r"CB-\d{3}", cid):
            fail(errors, f"approved-changes.json: invalid id {cid!r}")
        if cid in change_ids:
            fail(errors, f"approved-changes.json: duplicate id {cid}")
        change_ids.append(cid)
        if c.get("status") not in {"pending", "in_progress", "done"}:
            fail(errors, f"approved-changes.json: {cid} invalid status {c.get('status')!r}")
        if not c.get("sources"):
            fail(errors, f"approved-changes.json: {cid} has no sources")
    if not dl.CHANGE_BACKLOG.is_file():
        fail(errors, "missing design/penpot/CHANGE_BACKLOG.md")

    # 9. UI lock
    try:
        lock = dl.load_json(dl.UI_LOCK)
    except Exception as exc:
        return errors + [f"invalid ui-lock.json: {exc}"], summary
    if lock.get("schemaVersion") != 1:
        fail(errors, "ui-lock.json: schemaVersion must be 1")
    if lock.get("designRevision", 0) > revision:
        fail(errors, "ui-lock.json designRevision is newer than manifest revision")
    if lock.get("designRevision", 0) < 1:
        fail(errors, "ui-lock.json designRevision must be >= 1")
    expected_files = dl.ui_lock_expected()
    lock_files = lock.get("files", {})
    missing_locked = sorted(set(expected_files) - set(lock_files))
    extra_locked = sorted(set(lock_files) - set(expected_files))
    if missing_locked:
        fail(errors, f"ui-lock.json missing governed files: {missing_locked[:5]}")
    if extra_locked:
        fail(errors, f"ui-lock.json lists unknown/non-governed files: {extra_locked[:5]}")
    for path, digest in expected_files.items():
        if path in lock_files and lock_files[path] != digest:
            fail(errors, f"ui-lock.json hash mismatch for {path}; run scripts/design/update_ui_lock.py with an approved --ref")
    refs = lock.get("lastApprovedRefs", [])
    if not isinstance(refs, list):
        fail(errors, "ui-lock.json lastApprovedRefs must be a list")
        refs = []
    for ref in refs:
        if ref not in change_ids:
            fail(errors, f"ui-lock.json references unknown approved change {ref!r}")
    if lock.get("baseline") is True:
        if refs:
            fail(errors, "ui-lock.json baseline lock must have empty lastApprovedRefs")
    else:
        if not refs:
            fail(errors, "ui-lock.json for non-baseline UI changes must reference at least one approved CB change")
    if lock.get("baseline") not in {True, False}:
        fail(errors, "ui-lock.json: baseline must be boolean")

    summary = {
        "revision": revision,
        "penpotSha256": artifacts.get("penpotFile", {}).get("sha256"),
        "pages": computed_counts["pages"],
        "boards": computed_counts["boards"],
        "components": len(components),
        "tokens": len(tokens),
        "lockedUiFiles": len(expected_files),
        "changes": len(changes),
        "approvedChangesPending": sum(1 for c in changes if c.get("status") == "pending"),
    }
    return errors, summary


def main() -> int:
    errors, summary = verify_repo()
    if errors:
        print("DESIGN CHECK FAILED:")
        for e in errors:
            print(" - " + e)
        return 1
    print(
        "DESIGN CHECK OK: revision {revision}; Penpot {pages} pages / {boards} boards / {components} components / {tokens} tokens; "
        "{lockedUiFiles} locked UI files; {changes} approved changes ({approvedChangesPending} pending); sha256={penpotSha256}".format(**summary)
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
