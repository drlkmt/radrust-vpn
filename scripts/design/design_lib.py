"""Shared helpers for the approved Penpot design contract in radrust-vpn.

Standard library only; no network, no Penpot runtime and no secrets are needed.
"""

from __future__ import annotations

import hashlib
import json
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DESIGN_DIR = ROOT / "design" / "penpot"
PENPOT_FILE = DESIGN_DIR / "radrust-vpn-0.8.0.penpot"
DESIGN_SYSTEM = DESIGN_DIR / "design-system.json"
MANIFEST = DESIGN_DIR / "manifest.json"
APPROVALS = DESIGN_DIR / "APPROVALS.md"
UI_LOCK = DESIGN_DIR / "ui-lock.json"
APPROVED_CHANGES = DESIGN_DIR / "approved-changes.json"
CHANGE_BACKLOG = DESIGN_DIR / "CHANGE_BACKLOG.md"
SPEC_MD = DESIGN_DIR / "design-spec.md"
SPEC_JSON = DESIGN_DIR / "design-spec.json"
README = DESIGN_DIR / "README.md"

ALLOWED_DESIGN_FILES = {
    "radrust-vpn-0.8.0.penpot",
    "design-system.json",
    "manifest.json",
    "APPROVALS.md",
    "design-spec.md",
    "design-spec.json",
    "CHANGE_BACKLOG.md",
    "approved-changes.json",
    "ui-lock.json",
    "README.md",
}

DERIVED_CODE_TOKENS = ["DANGER_TINT", "TOPO_P2P", "TOPO_PENDING"]


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_json(path: Path):
    with path.open("r", encoding="utf-8") as fh:
        return json.load(fh)


def write_json(path: Path, data) -> None:
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")


def rel(path: Path) -> str:
    return path.resolve().relative_to(ROOT).as_posix()


def parse_penpot(path: Path) -> dict:
    """Read the immutable inventory from a Penpot export-files zip."""
    with zipfile.ZipFile(path) as zf:
        bad = zf.testzip()
        if bad is not None:
            raise ValueError(f"corrupt zip member: {bad}")
        names = zf.namelist()
        inner = json.loads(zf.read("manifest.json"))
        if inner.get("type") != "penpot/export-files" or inner.get("version") != 1:
            raise ValueError("unsupported Penpot export manifest")
        generated_by = inner.get("generatedBy", "")
        file_desc = [n for n in names if n.startswith("files/") and n.endswith(".json") and len(n.split("/")) == 2]
        if len(file_desc) != 1:
            raise ValueError(f"expected one file descriptor, found {len(file_desc)}")
        file_id = file_desc[0].split("/")[1][:-5]
        file_info = json.loads(zf.read(file_desc[0]))
        base = f"files/{file_id}"

        pages = []
        for n in names:
            parts = n.split("/")
            if len(parts) == 4 and parts[0] == "files" and parts[1] == file_id and parts[2] == "pages" and parts[3].endswith(".json"):
                wrapper = json.loads(zf.read(n))
                page_id = wrapper["id"]
                page_dir = f"{base}/pages/{page_id}"
                root = json.loads(zf.read(f"{page_dir}/00000000-0000-0000-0000-000000000000.json"))
                boards = []
                for sid in root.get("shapes", []):
                    shape = json.loads(zf.read(f"{page_dir}/{sid}.json"))
                    boards.append({
                        "name": shape.get("name", ""),
                        "type": shape.get("type", ""),
                        "width": round(float(shape.get("width", 0)), 2),
                        "height": round(float(shape.get("height", 0)), 2),
                    })
                pages.append({"index": wrapper.get("index", 0), "name": wrapper["name"], "boards": boards})
        pages.sort(key=lambda p: p["index"])

        components = []
        for n in names:
            parts = n.split("/")
            if len(parts) == 4 and parts[0] == "files" and parts[1] == file_id and parts[2] == "components" and parts[3].endswith(".json"):
                c = json.loads(zf.read(n))
                components.append({"id": c.get("id"), "path": c.get("path", ""), "name": c.get("name", "")})

        return {
            "file_id": file_id,
            "file_name": file_info.get("name", ""),
            "generated_by": generated_by,
            "pages": pages,
            "component_entries": components,
        }


def locked_ui_files() -> list[str]:
    """Current set of design-governed files in the repository."""
    files: set[str] = set()
    gui = ROOT / "src" / "bin" / "radrust_gui"
    if gui.is_dir():
        for p in gui.rglob("*.rs"):
            files.add(rel(p))
    for fixed in ["src/bin/radrust-gui.rs", "docs/DESIGN.md", "scripts/generate_icon.py"]:
        if (ROOT / fixed).is_file():
            files.add(fixed)
    for pattern in ["docs/screenshots/roster-*.png", "assets/fonts/*", "assets/radrust-icon*"]:
        for p in ROOT.glob(pattern):
            if p.is_file():
                files.add(rel(p))
    return sorted(files)


def ui_lock_expected() -> dict:
    return {path: sha256_file(ROOT / path) for path in locked_ui_files()}


def is_locked_ui_path(path: str) -> bool:
    return path in set(locked_ui_files())


def is_design_artifact(path: str) -> bool:
    return path.startswith("design/penpot/")


def is_design_source(path: str) -> bool:
    return path in {
        "design/penpot/radrust-vpn-0.8.0.penpot",
        "design/penpot/design-system.json",
        "design/penpot/manifest.json",
        "design/penpot/APPROVALS.md",
    }


def token_hex(value: str) -> tuple[int, int, int]:
    v = value.strip().lstrip("#")
    if len(v) != 6:
        raise ValueError(f"expected #RRGGBB token, got {value!r}")
    return int(v[0:2], 16), int(v[2:4], 16), int(v[4:6], 16)
