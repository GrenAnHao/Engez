#!/usr/bin/env python3
"""Cross-platform workspace boundary verifier (used by CI and runnable locally).

Enforces AGENTS.md / openspec workspace-and-storage hard boundaries using cargo metadata
and cargo tree (without compiling native UI/GStreamer dependencies).
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
UI_CRATES = ("rune", "antd-rune")


def run_cmd(args: list[str]) -> str:
    proc = subprocess.run(args, cwd=REPO, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.stderr.write(f"Command failed ({proc.returncode}): {' '.join(args)}\n{proc.stderr}\n")
        sys.exit(proc.returncode)
    return proc.stdout


def pkg_tree_names(tree_out: str) -> list[str]:
    names: list[str] = []
    for line in tree_out.splitlines():
        # Strip box drawing and prefix chars up to package spec token like `name v1.2.3`
        m = re.search(r"(?:^|[\s─]+)([A-Za-z0-9_][A-Za-z0-9_-]*) v\d", line)
        if m:
            names.append(m.group(1))
    return names


def is_ui_pkg(name: str) -> bool:
    return name in UI_CRATES or name.startswith("rune-") or name.startswith("antd-")


def main() -> int:
    errors: list[str] = []

    meta = json.loads(run_cmd(["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"]))
    pkgs = {p["name"]: p for p in meta["packages"]}
    for required in ("english-core", "english-storage", "english-ai", "english-audio", "english-app"):
        if required not in pkgs:
            errors.append(f"Missing workspace crate in metadata: {required}")

    # 1. Pure crates must not depend on rune/antd-rune directly or transitively.
    for crate in ("english-core", "english-storage"):
        if crate not in pkgs:
            continue
        direct_all = [d["name"] for d in pkgs[crate]["dependencies"] if d["kind"] in (None, "build")]
        for dep in direct_all:
            if is_ui_pkg(dep):
                errors.append(f"{crate} directly depends on UI crate `{dep}`")
        tree = run_cmd(["cargo", "tree", "--locked", "-p", crate, "--edges", "normal,build"])
        for dep in pkg_tree_names(tree):
            if is_ui_pkg(dep):
                errors.append(f"{crate} transitively depends on UI crate `{dep}` (normal/build edges)")

    # 2. english-app normal (non-dev) dependencies must not include rusqlite, reqwest, zip.
    if "english-app" in pkgs:
        normal_direct = sorted(d["name"] for d in pkgs["english-app"]["dependencies"] if d["kind"] is None)
        for forbidden in ("rusqlite", "reqwest", "zip"):
            if forbidden in normal_direct:
                errors.append(f"english-app directly depends on `{forbidden}` in normal [dependencies]")
        tree1 = run_cmd(["cargo", "tree", "--locked", "-p", "english-app", "--edges", "normal", "--depth", "1"])
        # Check top-level tree rows (lines starting with `├` or `└` at column 0) as a cross-check.
        depth1_rows = [l for l in tree1.splitlines()[1:] if l.startswith(("├──", "└──", "├", "└"))]
        for row in depth1_rows:
            m = re.search(r"\s([A-Za-z0-9_-]+) v\d", " " + row)
            if m and m.group(1) in ("rusqlite", "reqwest", "zip"):
                errors.append(f"english-app depth-1 normal dependency contains `{m.group(1)}`: {row}")

        # 3. Source-level check in crates/app/src (tests/dev-deps allowed to use zip/rusqlite for fixtures).
        banned_src = re.compile(r"\breqwest\b|\brusqlite\b|\bzip::")
        for rs in sorted((REPO / "crates" / "app" / "src").rglob("*.rs")):
            text = rs.read_text(encoding="utf-8")
            for lineno, line in enumerate(text.splitlines(), 1):
                code = line.split("//", 1)[0]
                if banned_src.search(code):
                    errors.append(f"Forbidden non-library call in {rs.relative_to(REPO)}:{lineno}: {line.strip()}")

    # 4. forbid(unsafe_code) headers in pure/storage/audio/ai crates.
    for crate_dir in ("core", "storage", "audio", "ai"):
        lib_rs = REPO / "crates" / crate_dir / "src" / "lib.rs"
        if lib_rs.is_file():
            head = lib_rs.read_text(encoding="utf-8")[:600]
            if "#![forbid(unsafe_code)]" not in head:
                errors.append(f"Missing `#![forbid(unsafe_code)]` at top of {lib_rs.relative_to(REPO)}")

    if errors:
        print("WORKSPACE BOUNDARY CHECK FAILED:")
        for e in errors:
            print(f"  - {e}")
        return 1

    print("Workspace boundaries OK: core/storage UI-free, app normal deps clean (no rusqlite/reqwest/zip), forbid(unsafe_code) headers present.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
