#!/usr/bin/env python3
"""Cross-platform workspace boundary verifier (used by CI and runnable locally).

Enforces AGENTS.md / openspec workspace-and-storage hard boundaries WITHOUT compiling
native UI/GStreamer dependencies:

1. `english-core` / `english-storage` must not depend on `rune` / `antd-rune` in any
   dependency kind directly, or transitively over normal/build edges for ANY target
   (`cargo tree --target all`, so `cfg(windows)`-only paths are not invisible on Linux CI).
2. `english-app` must not directly depend on `rusqlite` / `reqwest` / `zip` in
   normal or build dependencies and must not depend on `reqwest` in dev-dependencies
   (dev `zip`/`rusqlite` stay allowed for fixtures). App sources (`crates/app/src/**/*.rs`)
   and `crates/app/build.rs` must not reference `reqwest`/`rusqlite`/`zip` through paths,
   whitespace tricks, `use ... as` aliases or string/comment smuggling. Comments and string
   literals are stripped with a small Rust lexer before scanning (so `"http://..."` no
   longer hides code after it and commented-out code no longer trips the check).
3. `english-audio` must not add C-binding dependencies: `libloading`, `ffmpeg-sys-next`,
   `cc`/`bindgen` and any direct `*-sys` crate not in the benign allowlist.
4. Every workspace crate (`core`, `storage`, `audio`, `ai`, `app`) must carry a REAL
   `#![forbid(unsafe_code)]` crate attribute: a comment or string containing the text does
   not count, and `#![deny(unsafe_code)]` / `cfg_attr` variants do not count either.

Run with `--self-test` to execute built-in regression fixtures (pure Python, no cargo needed).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
UI_CRATES = ("rune", "antd-rune")
PURE_CRATES = ("english-core", "english-storage")
UNSAFE_FORBID_CRATES = ("core", "storage", "audio", "ai", "app")
REQUIRED_CRATES = ("english-core", "english-storage", "english-ai", "english-audio", "english-app")

# `english-app` direct dependency policy by cargo metadata kind (None == normal).
APP_FORBIDDEN_NORMAL_BUILD = ("rusqlite", "reqwest", "zip")
APP_FORBIDDEN_DEV = ("reqwest",)

# `english-audio` direct C-binding dependency blacklist. `*-sys` crates are banned unless
# explicitly allowlisted as non-C bindings (Windows/WASM platform shims that never link a
# native C library on our desktop targets).
AUDIO_BANNED_CRATES = {
    "libloading",
    "ffmpeg-sys-next",
    "ffmpeg-sys",
    "libsqlite3-sys",
    "libusb-sys",
    "openssl-sys",
    "alsa-sys",
    "gstreamer-sys",
    "glib-sys",
    "gobject-sys",
    "gtk-sys",
    "cc",
    "bindgen",
}
AUDIO_ALLOWED_SYS = {"windows-sys", "js-sys", "web-sys"}

# Source-scan patterns for crates/app (applied after comments/strings are blanked out).
APP_BANNED_PATTERNS = (
    ("reqwest/rusqlite", re.compile(r"\b(?:reqwest|rusqlite)\b")),
    ("zip path", re.compile(r"\bzip\s*::")),
    ("zip import/alias", re.compile(r"\b(?:use|extern\s+crate)\s+(?:::)?\s*zip\b")),
)
# `use` statements are inspected separately so brace-grouped aliases like `use {zip as z};`
# (and nested `use std::{fs, zip as z};`) cannot hide the crate import behind a group.
APP_USE_STMT = re.compile(r"\buse\s+([^;]*);")
APP_USE_TREE_ZIP = re.compile(r"(?:^|[{,\s])zip(?=\s*(?:::|as\b|[,}]))")

FORBID_ATTR = re.compile(r"#!\s*\[\s*forbid\s*\(([^)]*)\)\s*\]")


def run_cmd(args: list[str], repo: Path) -> str:
    env = dict(os.environ, CARGO_TERM_COLOR="never")
    proc = subprocess.run(
        args,
        cwd=repo,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
    )
    if proc.returncode != 0:
        sys.stderr.write(f"Command failed ({proc.returncode}): {' '.join(args)}\n{proc.stderr}\n")
        sys.exit(proc.returncode)
    return proc.stdout


def is_ui_pkg(name: str) -> bool:
    return name in UI_CRATES or name.startswith("rune-") or name.startswith("antd-")


def is_c_binding_dep(name: str) -> bool:
    if name in AUDIO_BANNED_CRATES:
        return True
    if name.endswith("-sys") and name not in AUDIO_ALLOWED_SYS:
        return True
    if "-sys-" in name and name not in AUDIO_ALLOWED_SYS:
        return True
    return False


def scan_char_literal(text: str, quote_pos: int) -> int | None:
    """If `quote_pos` starts a Rust char literal (`'x'`, `'\\n'`, `'\\u{1F600}'`), return the
    index just past the closing quote; return None for lifetimes (`'a`) or malformed input.

    Byte-char literals (`b'x'`) are handled by the caller passing `quote_pos` at the quote.
    """
    n = len(text)
    j = quote_pos + 1
    if j >= n:
        return None
    if text[j] == "\\":
        j += 1
        if j >= n:
            return None
        if text[j] == "u" and j + 1 < n and text[j + 1] == "{":
            k = text.find("}", j + 2)
            if k == -1 or k + 1 >= n or text[k + 1] != "'":
                return None
            return k + 2
        if text[j] == "x":
            j += 3  # \xNN
        else:
            j += 1
        return j + 1 if j < n and text[j] == "'" else None
    if text[j] in ("'", "\n", "\r"):
        return None
    j += 1
    return j + 1 if j < n and text[j] == "'" else None


def strip_rust_comments_and_strings(text: str) -> str:
    """Blank out Rust comments, string literals and char literals while preserving line breaks.

    Handles `//` line comments, nested `/* ... */` block comments, normal `"..."` strings
    with escapes, raw strings (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`), and char /
    byte-char literals (`'"'`, `b'"'`, `'\\''`, `'\\u{...}'`). Lifetime tokens such as `'a`
    are left untouched.
    """
    out: list[str] = []
    i = 0
    n = len(text)

    def blank(chunk: str) -> None:
        out.append("".join("\n" if c == "\n" else " " for c in chunk))

    while i < n:
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            if j == -1:
                j = n
            blank(text[i:j])
            i = j
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if text.startswith("/*", j):
                    depth += 1
                    j += 2
                elif text.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(text[i:j])
            i = j
            continue
        # Raw string literal: r"..." / r#"..."# / br#"..."# / cr#"..."#.
        raw = None
        for pref in ("br", "cr", "r"):
            if text.startswith(pref, i) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                k = i + len(pref)
                hashes = 0
                while k < n and text[k] == "#":
                    hashes += 1
                    k += 1
                if k < n and text[k] == '"':
                    raw = (k + 1, hashes)
                    break
        if raw is not None:
            start, hashes = raw
            end_marker = '"' + "#" * hashes
            j = text.find(end_marker, start)
            j = n if j == -1 else j + len(end_marker)
            blank(text[i:j])
            i = j
            continue
        # Char / byte-char literals must be consumed before `"` handling: a literal like `'"'`
        # would otherwise open a bogus string that swallows following real code.
        if c == "'":
            end = scan_char_literal(text, i)
            if end is not None:
                blank(text[i:end])
                i = end
                continue
        if c == "b" and i + 1 < n and text[i + 1] == "'" and (
            i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        ):
            end = scan_char_literal(text, i + 1)
            if end is not None:
                blank(text[i:end])
                i = end
                continue
        if c == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            blank(text[i:j])
            i = j
            continue
        out.append(c)
        i += 1
    return "".join(out)


def text_has_crate_root_forbid_unsafe(text: str) -> bool:
    """True only when `#![forbid(unsafe_code)]` is a CRATE-ROOT leading inner attribute.

    Only inner attributes before the first item are considered, so a module-level
    `mod fake { #![forbid(unsafe_code)] }` or an attribute placed after `use`/items does not
    count; commented-out/string copies are removed by the lexer and `deny`/`cfg_attr` variants
    do not match `forbid(...)`.
    """
    stripped = strip_rust_comments_and_strings(text)
    i = 0
    n = len(stripped)
    while True:
        while i < n and stripped[i].isspace():
            i += 1
        if not stripped.startswith("#![", i):
            return False
        # Find the matching closing `]` of this inner attribute (strings/comments already gone).
        depth = 0
        k = i + 2
        while k < n:
            ch = stripped[k]
            if ch == "[":
                depth += 1
            elif ch == "]":
                depth -= 1
                if depth == 0:
                    k += 1
                    break
            k += 1
        else:
            return False
        attr = stripped[i:k]
        m = FORBID_ATTR.match(attr)
        if m and re.search(r"\bunsafe_code\b", m.group(1)):
            return True
        i = k


def unsafe_attr_errors(pkgs: dict) -> list[str]:
    """Requires a crate-root `#![forbid(unsafe_code)]` on every lib/bin target's root file."""
    errors: list[str] = []
    for crate in UNSAFE_FORBID_CRATES:
        package = f"english-{crate}"
        pkg = pkgs.get(package)
        if pkg is None:
            errors.append(f"Missing workspace crate for unsafe boundary check: {package}")
            continue
        targets = [
            t
            for t in pkg.get("targets", [])
            if any(kind in ("lib", "bin") for kind in t.get("kind", []))
        ]
        if not targets:
            errors.append(f"Missing lib/bin target in cargo metadata for {crate}")
            continue
        for target in targets:
            src_path = Path(target["src_path"])
            if not src_path.is_file():
                errors.append(f"Missing crate target source for unsafe boundary check: {src_path}")
                continue
            if not text_has_crate_root_forbid_unsafe(src_path.read_text(encoding="utf-8")):
                errors.append(
                    f"Missing crate-root `#![forbid(unsafe_code)]` inner attribute at top of {src_path} "
                    "(must be a leading crate attribute before any item; module-level, commented-out or string copies do not count)"
                )
    return errors


def app_source_errors(app_dir: Path) -> list[str]:
    files: list[Path] = []
    src_dir = app_dir / "src"
    if src_dir.is_dir():
        files.extend(sorted(src_dir.rglob("*.rs")))
    build_rs = app_dir / "build.rs"
    if build_rs.is_file():
        files.append(build_rs)
    errors: list[str] = []
    for rs in files:
        text = rs.read_text(encoding="utf-8")
        stripped = strip_rust_comments_and_strings(text)
        matches: dict[int, set[str]] = {}
        for kind, pattern in APP_BANNED_PATTERNS:
            for m in pattern.finditer(stripped):
                line = stripped.count("\n", 0, m.start()) + 1
                matches.setdefault(line, set()).add(kind)
        for use_match in APP_USE_STMT.finditer(stripped):
            if APP_USE_TREE_ZIP.search(use_match.group(1)):
                line = stripped.count("\n", 0, use_match.start()) + 1
                matches.setdefault(line, set()).add("zip use-tree alias")
        original_lines = text.splitlines()
        for line in sorted(matches):
            source = original_lines[line - 1].strip() if 0 < line <= len(original_lines) else ""
            kinds = ", ".join(sorted(matches[line]))
            errors.append(f"Forbidden non-library call ({kinds}) in {rs}:{line}: {source}")
    return errors


def metadata_errors(pkgs: dict) -> list[str]:
    errors: list[str] = []
    for required in REQUIRED_CRATES:
        if required not in pkgs:
            errors.append(f"Missing workspace crate in metadata: {required}")
    for crate in PURE_CRATES:
        if crate not in pkgs:
            continue
        for d in pkgs[crate]["dependencies"]:
            if is_ui_pkg(d["name"]):
                kind = d.get("kind") or "normal"
                errors.append(f"{crate} directly depends on UI crate `{d['name']}` (kind={kind})")
    if "english-app" in pkgs:
        for d in pkgs["english-app"]["dependencies"]:
            kind = d.get("kind") or "normal"
            name = d["name"]
            if kind in ("normal", "build") and name in APP_FORBIDDEN_NORMAL_BUILD:
                errors.append(f"english-app directly depends on `{name}` in {kind} dependencies")
            if kind == "dev" and name in APP_FORBIDDEN_DEV:
                errors.append(f"english-app directly depends on `{name}` in dev-dependencies")
    if "english-audio" in pkgs:
        for d in pkgs["english-audio"]["dependencies"]:
            kind = d.get("kind") or "normal"
            if kind in ("normal", "build") and is_c_binding_dep(d["name"]):
                errors.append(
                    f"english-audio directly depends on C-binding crate `{d['name']}` in {kind} dependencies"
                )
    return errors


def pkg_tree_names(tree_out: str) -> list[str]:
    names: list[str] = []
    for line in tree_out.splitlines():
        # Strip box drawing and prefix chars up to package spec token like `name v1.2.3`
        m = re.search(r"(?:^|[\s─]+)([A-Za-z0-9_][A-Za-z0-9_-]*) v\d", line)
        if m:
            names.append(m.group(1))
    return names


def top_level_tree_rows(tree_out: str) -> list[str]:
    """Package names directly depending on the tree root (includes build-dependencies)."""
    names: list[str] = []
    for line in tree_out.splitlines():
        m = re.match(r"^[├└]──\s+([A-Za-z0-9_][A-Za-z0-9_-]*) v\d", line)
        if m:
            names.append(m.group(1))
    return names


def tree_errors(repo: Path, workspace_names: set[str]) -> list[str]:
    errors: list[str] = []
    # 1. Pure crates: check transitively across every target (including cfg(windows)-only paths).
    for crate in PURE_CRATES:
        tree = run_cmd(
            ["cargo", "tree", "--locked", "--target", "all", "--edges", "normal,build", "-p", crate],
            repo,
        )
        for dep in sorted(set(pkg_tree_names(tree))):
            if is_ui_pkg(dep):
                errors.append(
                    f"{crate} transitively depends on UI crate `{dep}` for some target "
                    "(normal/build edges, `cargo tree --target all`)"
                )
    # 2. App: cross-check direct normal/build dependencies from the resolved tree (all targets).
    if "english-app" in workspace_names:
        tree = run_cmd(
            ["cargo", "tree", "--locked", "--target", "all", "--edges", "normal,build",
             "-p", "english-app", "--depth", "1"],
            repo,
        )
        for dep in sorted(set(top_level_tree_rows(tree))):
            if dep in APP_FORBIDDEN_NORMAL_BUILD:
                errors.append(
                    f"english-app depth-1 normal/build dependency contains `{dep}` "
                    "(`cargo tree --target all`)"
                )
    # 3. Audio: cross-check direct normal/build C-binding dependencies from the resolved tree.
    if "english-audio" in workspace_names:
        tree = run_cmd(
            ["cargo", "tree", "--locked", "--target", "all", "--edges", "normal,build",
             "-p", "english-audio", "--depth", "1"],
            repo,
        )
        for dep in sorted(set(top_level_tree_rows(tree))):
            if is_c_binding_dep(dep):
                errors.append(
                    f"english-audio depth-1 normal/build dependency contains C-binding crate `{dep}` "
                    "(`cargo tree --target all`)"
                )
    return errors


def strip_rust_comments_keep_strings(text: str) -> str:
    """Blank out Rust `//` and nested `/* ... */` comments while preserving string/char literals."""
    out: list[str] = []
    i = 0
    n = len(text)

    def blank(chunk: str) -> None:
        out.append("".join("\n" if c == "\n" else " " for c in chunk))

    while i < n:
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            if j == -1:
                j = n
            blank(text[i:j])
            i = j
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if text.startswith("/*", j):
                    depth += 1
                    j += 2
                elif text.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(text[i:j])
            i = j
            continue
        raw = None
        for pref in ("br", "cr", "r"):
            if text.startswith(pref, i) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                k = i + len(pref)
                hashes = 0
                while k < n and text[k] == "#":
                    hashes += 1
                    k += 1
                if k < n and text[k] == '"':
                    raw = (k + 1, hashes)
                    break
        if raw is not None:
            start, hashes = raw
            end_marker = '"' + "#" * hashes
            j = text.find(end_marker, start)
            j = n if j == -1 else j + len(end_marker)
            out.append(text[i:j])
            i = j
            continue
        if c == "'":
            end = scan_char_literal(text, i)
            if end is not None:
                out.append(text[i:end])
                i = end
                continue
        if c == "b" and i + 1 < n and text[i + 1] == "'" and (
            i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        ):
            end = scan_char_literal(text, i + 1)
            if end is not None:
                out.append(text[i:end])
                i = end
                continue
        if c == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            out.append(text[i:j])
            i = j
            continue
        out.append(c)
        i += 1
    return "".join(out)


def _skip_rust_string_or_char(text: str, i: int) -> int | None:
    """If `text[i:]` starts a Rust string, raw string, or char literal, return end index."""
    n = len(text)
    c = text[i]
    for pref in ("br", "cr", "r"):
        if text.startswith(pref, i) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            k = i + len(pref)
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == '"':
                end_marker = '"' + "#" * hashes
                j = text.find(end_marker, k + 1)
                return n if j == -1 else j + len(end_marker)
    if c == "'":
        return scan_char_literal(text, i)
    if c == "b" and i + 1 < n and text[i + 1] == "'" and (
        i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
    ):
        return scan_char_literal(text, i + 1)
    if c == '"':
        j = i + 1
        while j < n:
            if text[j] == "\\":
                j += 2
                continue
            if text[j] == '"':
                return j + 1
            j += 1
        return n
    return None


def _extract_attr_path_value(attr_body: str) -> str | None:
    """Extract the path string from an outer attribute body `path = "..."` or `path = r#"..."#`."""
    m = re.match(r'^\s*path\s*=\s*"((?:[^"\\]|\\.)*)"\s*$', attr_body)
    if m:
        return m.group(1)
    m = re.match(r'^\s*path\s*=\s*r(#*)"(.*?)"\1\s*$', attr_body, re.DOTALL)
    if m:
        return m.group(2)
    return None


def _parse_top_level_external_mods(src: Path, raw: str) -> tuple[list[Path], list[str]]:
    """Parse top-level external `mod <ident>;` declarations (with optional coupled `#[path = "..."]`)
    from a comment-stripped Rust file. Returns `(resolved_existing_files, parse_errors)`."""
    stripped = strip_rust_comments_keep_strings(raw)
    n = len(stripped)
    i = 0
    brace_depth = 0
    pending_paths: list[str] = []
    resolved_files: list[Path] = []
    errors: list[str] = []

    while i < n:
        lit_end = _skip_rust_string_or_char(stripped, i)
        if lit_end is not None:
            i = lit_end
            continue

        c = stripped[i]
        if c.isspace():
            i += 1
            continue

        if brace_depth > 0:
            if c == "{":
                brace_depth += 1
            elif c == "}":
                brace_depth -= 1
            i += 1
            continue

        # Top-level inner `#![...]` or outer `#[...]` attribute.
        if stripped.startswith("#![", i) or stripped.startswith("#[", i):
            is_inner = stripped.startswith("#![", i)
            k = i + (3 if is_inner else 2)
            depth = 1
            body_start = k
            while k < n and depth > 0:
                le = _skip_rust_string_or_char(stripped, k)
                if le is not None:
                    k = le
                    continue
                if stripped[k] == "[":
                    depth += 1
                elif stripped[k] == "]":
                    depth -= 1
                k += 1
            if not is_inner and depth == 0:
                body = stripped[body_start : k - 1]
                pv = _extract_attr_path_value(body)
                if pv is not None:
                    pending_paths.append(pv)
            i = k
            continue

        if c == "{":
            pending_paths.clear()
            brace_depth += 1
            i += 1
            continue
        if c in (";", "}"):
            pending_paths.clear()
            i += 1
            continue

        # Identifier / keyword at top level.
        if c.isalpha() or c == "_":
            j = i + 1
            while j < n and (stripped[j].isalnum() or stripped[j] == "_"):
                j += 1
            word = stripped[i:j]
            i = j

            if word == "pub":
                # Visibility qualifier (including optional `pub(...)`) precedes `mod` without
                # clearing attributes attached to the `mod` item.
                while i < n and stripped[i].isspace():
                    i += 1
                if i < n and stripped[i] == "(":
                    pdepth = 1
                    i += 1
                    while i < n and pdepth > 0:
                        le = _skip_rust_string_or_char(stripped, i)
                        if le is not None:
                            i = le
                            continue
                        if stripped[i] == "(":
                            pdepth += 1
                        elif stripped[i] == ")":
                            pdepth -= 1
                        i += 1
                continue

            if word == "mod":
                while i < n and stripped[i].isspace():
                    i += 1
                if stripped.startswith("r#", i):
                    i += 2
                id_start = i
                while i < n and (stripped[i].isalnum() or stripped[i] == "_"):
                    i += 1
                mod_name = stripped[id_start:i]
                while i < n and stripped[i].isspace():
                    i += 1
                if mod_name and i < n and stripped[i] == ";":
                    i += 1
                    if pending_paths:
                        rel = pending_paths[-1]
                        pending_paths.clear()
                        candidate = (src.parent / rel).resolve()
                        if candidate.is_file():
                            resolved_files.append(candidate)
                        else:
                            errors.append(
                                f"`#[path = \"{rel}\"]` in `{src.name}` points to missing file"
                            )
                    else:
                        candidate = (src.parent / f"{mod_name}.rs").resolve()
                        if candidate.is_file():
                            resolved_files.append(candidate)
                else:
                    # Inline `mod foo { ... }` or unexpected syntax: discard pending `#[path]`.
                    pending_paths.clear()
                continue

            # Any other item keyword resets attributes meant for a previous item.
            if word in {
                "use", "fn", "struct", "enum", "trait", "impl", "const", "static",
                "type", "extern", "macro_rules", "union", "async", "unsafe",
            }:
                pending_paths.clear()
            continue

        i += 1

    return resolved_files, errors


def integration_test_registration_errors(pkgs: dict[str, dict]) -> list[str]:
    """Ensure every top-level `tests/*.rs` file in workspace crates is registered exactly once in a
    Cargo `[[test]]` target (either directly as its `src_path` or mounted via a real, non-commented
    top-level `#[path = "..."] mod <ident>;` / `mod <ident>;` from an umbrella suite). Prevents
    silently orphaned or doubly-mounted test files under `autotests = false`."""
    errors: list[str] = []

    for pkg_name in REQUIRED_CRATES:
        pkg = pkgs.get(pkg_name)
        if not pkg:
            continue
        manifest = pkg.get("manifest_path")
        if not manifest:
            continue
        tests_dir = Path(manifest).parent / "tests"
        if not tests_dir.is_dir():
            continue
        tests_dir_resolved = tests_dir.resolve()

        owners: dict[Path, list[str]] = {}
        for target in pkg.get("targets", []):
            if "test" not in target.get("kind", []):
                continue
            src = Path(target["src_path"])
            if not src.is_file():
                continue
            src_resolved = src.resolve()
            if src_resolved.parent != tests_dir_resolved:
                continue
            target_label = target.get("name") or src.name
            owners.setdefault(src_resolved, []).append(target_label)

            try:
                raw = src.read_text(encoding="utf-8")
            except OSError:
                continue
            mounted, parse_errs = _parse_top_level_external_mods(src_resolved, raw)
            for pe in parse_errs:
                errors.append(f"{pkg_name}: {pe}")
            for resolved_mod in mounted:
                if resolved_mod.parent == tests_dir_resolved:
                    owners.setdefault(resolved_mod, []).append(f"{target_label} (mod)")

        for rs_file in sorted(tests_dir.glob("*.rs")):
            resolved = rs_file.resolve()
            file_owners = owners.get(resolved, [])
            if not file_owners:
                errors.append(
                    f"{pkg_name}: integration test file `tests/{rs_file.name}` is not registered "
                    f"in any Cargo [[test]] target or umbrella suite (required under `autotests = false`)"
                )
            elif len(file_owners) > 1:
                errors.append(
                    f"{pkg_name}: integration test file `tests/{rs_file.name}` is registered "
                    f"multiple times ({', '.join(file_owners)})"
                )
    return errors


def verify_repo(repo: Path) -> list[str]:
    errors: list[str] = []
    meta = json.loads(run_cmd(["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"], repo))
    pkgs = {p["name"]: p for p in meta["packages"]}
    errors.extend(metadata_errors(pkgs))
    errors.extend(unsafe_attr_errors(pkgs))
    errors.extend(integration_test_registration_errors(pkgs))
    errors.extend(app_source_errors(repo / "crates" / "app"))
    errors.extend(tree_errors(repo, set(pkgs)))
    return errors


# --------------------------------------------------------------------------------------
# Built-in self-tests: guard the guard. Uses tiny pure-Python fixtures (no cargo needed).
# --------------------------------------------------------------------------------------

def run_self_tests() -> int:
    failures: list[str] = []

    def check(cond: bool, label: str) -> None:
        if not cond:
            failures.append(label)

    # --- unsafe attribute detection: must be a real crate-root leading inner attribute ---
    check(text_has_crate_root_forbid_unsafe("#![forbid(unsafe_code)]\npub fn x() {}\n"), "real forbid attr accepted")
    check(
        text_has_crate_root_forbid_unsafe("//! crate docs\n#![forbid(unsafe_code, clippy::all)]\npub fn x() {}\n"),
        "forbid after doc comments and with extra lints accepted",
    )
    check(
        text_has_crate_root_forbid_unsafe("#![allow(unused)]\n#![forbid(unsafe_code)]\npub fn x() {}\n"),
        "forbid after another leading inner attribute accepted",
    )
    check(not text_has_crate_root_forbid_unsafe("// #![forbid(unsafe_code)]\npub fn x() {}\n"), "line-commented forbid rejected")
    check(not text_has_crate_root_forbid_unsafe("/* #![forbid(unsafe_code)] */\npub fn x() {}\n"), "block-commented forbid rejected")
    check(
        not text_has_crate_root_forbid_unsafe("/* outer /* inner */ #![forbid(unsafe_code)] */\npub fn x() {}\n"),
        "nested block-commented forbid rejected",
    )
    check(not text_has_crate_root_forbid_unsafe('const S: &str = "#![forbid(unsafe_code)]";\n'), "stringified forbid rejected")
    check(
        not text_has_crate_root_forbid_unsafe('const S: &str = r#"#![forbid(unsafe_code)]"#;\n'),
        "raw string forbid rejected",
    )
    check(not text_has_crate_root_forbid_unsafe("#![deny(unsafe_code)]\npub fn x() {}\n"), "deny(unsafe_code) does not satisfy forbid")
    check(not text_has_crate_root_forbid_unsafe("#![cfg_attr(not(test), forbid(unsafe_code))]\n"), "cfg_attr forbid rejected")
    check(
        not text_has_crate_root_forbid_unsafe("mod fake { #![forbid(unsafe_code)] }\n"),
        "module-level inner attribute rejected",
    )
    check(
        not text_has_crate_root_forbid_unsafe("use std::fmt;\n#![forbid(unsafe_code)]\n"),
        "attribute after an item is not crate-root",
    )

    # --- app source scanning: aliases, whitespace, strings/comments, build.rs ---
    def app_errors(files: dict[str, str]) -> list[str]:
        with tempfile.TemporaryDirectory(prefix="boundary-selftest-app-") as tmp:
            app_dir = Path(tmp) / "app"
            (app_dir / "src").mkdir(parents=True)
            for rel, content in files.items():
                target = app_dir / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8")
            return app_source_errors(app_dir)

    check(app_errors({"src/main.rs": "pub fn ok() -> String { String::from(\"// not a comment\") }\n"}) == [], "clean app source passes")
    check(
        len(app_errors({"src/main.rs": 'let s = "http://example.com"; let db = rusqlite::Connection::open("x");\n'})) == 1,
        "string with // does not hide following rusqlite call",
    )
    check(app_errors({"src/main.rs": 'const S: &str = "reqwest::get is just docs";\n'}) == [], "banned word inside string ignored")
    check(app_errors({"src/main.rs": "// rusqlite::Connection::open(\"x\")\n"}) == [], "banned word in line comment ignored")
    check(app_errors({"src/main.rs": "/* reqwest::get */\n"}) == [], "banned word in block comment ignored")
    check(app_errors({"src/main.rs": "use zip as z;\nfn f() { let _ = z::read(); }\n"}) != [], "use zip as alias rejected")
    check(app_errors({"src/main.rs": "extern crate zip as z;\n"}) != [], "extern crate zip as alias rejected")
    check(app_errors({"src/main.rs": "fn f() { let _ = zip :: ZipArchive::new(); }\n"}) != [], "zip :: with whitespace rejected")
    check(app_errors({"src/main.rs": "fn f() { let _ = reqwest :: blocking :: get(\"u\"); }\n"}) != [], "reqwest spaced path rejected")
    check(app_errors({"src/main.rs": "use ::zip::ZipArchive;\n"}) != [], "leading ::zip:: import rejected")
    check(app_errors({"src/main.rs": "use {zip as z};\nfn f() { let _ = z::read(); }\n"}) != [], "brace-grouped use zip alias rejected")
    check(app_errors({"src/main.rs": "use std::{fs, zip as z};\n"}) != [], "nested brace-grouped use zip alias rejected")
    check(app_errors({"src/main.rs": "use std::zipcode::Thing;\n"}) == [], "unrelated identifier containing zip is not flagged")
    check(
        len(app_errors({"src/main.rs": "const Q: char = '\"';\nlet db = rusqlite::Connection::open(\"x\");\n"})) == 1,
        "char literal containing a double quote cannot hide following rusqlite call",
    )
    check(
        len(app_errors({"src/main.rs": "const Q: char = '\\'';\nfn f() { let _ = reqwest :: get(\"u\"); }\n"})) == 1,
        "escaped quote char literal cannot hide following reqwest call",
    )
    check(
        len(app_errors({"src/main.rs": "const B: u8 = b'\"';\nfn f() { let _ = zip::read(); }\n"})) == 1,
        "byte-char literal containing a double quote cannot hide zip path",
    )
    check(
        len(app_errors({"src/main.rs": "const U: char = '\\u{1F600}';\nlet db = rusqlite::Connection::open(\"x\");\n"})) == 1,
        "unicode-escape char literal cannot hide following rusqlite call",
    )
    check(
        len(app_errors({"src/main.rs": "fn f<'a>(s: &'a str) -> &'a str { let _ = rusqlite::Connection::open(s); s }\n"})) == 1,
        "lifetime tokens do not disable the scanner",
    )
    check(app_errors({"build.rs": 'fn main() { let _ = reqwest::blocking::get("http://x"); }\n'}) != [], "build.rs forbidden reference rejected")
    check(
        app_errors({"build.rs": 'fn main() { println!("cargo:rerun-if-changed=http://x"); }\n'}) == [],
        "clean build.rs with URL string passes",
    )

    # --- dependency kind policy (synthetic cargo metadata) ---
    def pkg(name: str, deps: list[tuple[str, str | None]] | None = None) -> dict:
        return {"name": name, "dependencies": [{"name": n, "kind": k} for n, k in (deps or [])]}

    def base_pkgs() -> dict:
        return {
            "english-core": pkg("english-core", [("serde", None)]),
            "english-storage": pkg("english-storage", [("rusqlite", None), ("zip", None)]),
            "english-ai": pkg("english-ai", [("reqwest", None)]),
            "english-audio": pkg("english-audio", [("rune", None), ("symphonia", None), ("zip", None)]),
            "english-app": pkg(
                "english-app",
                [
                    ("english-storage", None),
                    ("english-ai", None),
                    ("english-audio", None),
                    ("winresource", "build"),
                    ("zip", "dev"),
                    ("rusqlite", "dev"),
                ],
            ),
        }

    check(metadata_errors(base_pkgs()) == [], "clean metadata passes")

    def with_dep(crate: str, dep: str, kind: str | None) -> list[str]:
        pkgs = base_pkgs()
        pkgs[crate]["dependencies"].append({"name": dep, "kind": kind})
        return metadata_errors(pkgs)

    check(with_dep("english-app", "zip", None) != [], "app normal zip rejected")
    check(with_dep("english-app", "rusqlite", None) != [], "app normal rusqlite rejected")
    check(with_dep("english-app", "zip", "build") != [], "app build zip rejected")
    check(with_dep("english-app", "reqwest", "build") != [], "app build reqwest rejected")
    check(with_dep("english-app", "reqwest", "dev") != [], "app dev reqwest rejected")
    check(with_dep("english-app", "reqwest", None) != [], "app normal reqwest rejected")
    check(with_dep("english-core", "rune", None) != [], "core normal rune rejected")
    check(with_dep("english-core", "rune", "dev") != [], "core dev rune rejected")
    check(with_dep("english-storage", "antd-rune", "build") != [], "storage build antd-rune rejected")
    check(with_dep("english-audio", "libloading", None) != [], "audio libloading rejected")
    check(with_dep("english-audio", "ffmpeg-sys-next", None) != [], "audio ffmpeg-sys-next rejected")
    check(with_dep("english-audio", "alsa-sys", "build") != [], "audio build *-sys rejected")
    check(with_dep("english-audio", "cc", "build") != [], "audio build cc rejected")
    check(with_dep("english-audio", "bindgen", "build") != [], "audio build bindgen rejected")
    check(with_dep("english-audio", "windows-sys", None) == [], "audio windows-sys allowlisted")
    check(with_dep("english-audio", "libloading", "dev") == [], "audio dev libloading not a shipped binding")
    check(with_dep("english-audio", "symphonia", None) == [], "audio pure-Rust dependency allowed")
    check(with_dep("english-audio", "serde", None) == [], "audio general dependency allowed")

    # --- cargo tree parsing ---
    sample_tree = """english-core v0.1.0 (/repo/crates/core)
├── serde v1.0.0
│   └── rune v0.0.1 (https://example/rune)
└── zip v9.10.1
"""
    names = pkg_tree_names(sample_tree)
    check("rune" in names and "zip" in names and "english-core" in names, "pkg_tree_names parses nested UI crate")
    depth1 = """english-app v0.1.0 (/repo/crates/app)
├── antd-rune v0.1.0
├── english-storage v0.1.0 (/repo/crates/storage)
│   └── rusqlite v0.44.0
├── reqwest v0.12.28
[build-dependencies]
└── zip v9.10.1
"""
    top = top_level_tree_rows(depth1)
    check("antd-rune" in top and "english-storage" in top and "reqwest" in top and "zip" in top, "top_level_tree_rows keeps direct/build rows")
    check("rusqlite" not in top, "top_level_tree_rows ignores nested rows")

    # --- fixture targets: module-level attr and missing bin target both caught end-to-end ---
    with tempfile.TemporaryDirectory(prefix="boundary-selftest-unsafe-") as tmp:
        root = Path(tmp)
        pkgs: dict = {}
        for crate in UNSAFE_FORBID_CRATES:
            src = root / "crates" / crate / "src"
            src.mkdir(parents=True)
            lib = src / "lib.rs"
            lib.write_text("#![forbid(unsafe_code)]\n", encoding="utf-8")
            targets = [{"kind": ["lib"], "src_path": str(lib)}]
            if crate == "app":
                main = src / "main.rs"
                main.write_text("#![forbid(unsafe_code)]\n", encoding="utf-8")
                targets.append({"kind": ["bin"], "src_path": str(main)})
            pkgs[f"english-{crate}"] = {"name": f"english-{crate}", "targets": targets}
        check(unsafe_attr_errors(pkgs) == [], "clean unsafe target fixtures pass")
        (root / "crates" / "audio" / "src" / "lib.rs").write_text(
            "mod fake { #![forbid(unsafe_code)] }\n", encoding="utf-8"
        )
        errs = unsafe_attr_errors(pkgs)
        check(len(errs) == 1 and "audio" in errs[0], "module-level forbid in fixture crate caught")
        (root / "crates" / "audio" / "src" / "lib.rs").write_text("#![forbid(unsafe_code)]\n", encoding="utf-8")
        (root / "crates" / "app" / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
        errs = unsafe_attr_errors(pkgs)
        check(len(errs) == 1 and "main.rs" in errs[0], "missing bin target forbid in fixture caught")

    # --- fixture: orphaned / commented / mismatched / duplicate integration tests caught ---
    with tempfile.TemporaryDirectory(prefix="boundary-selftest-tests-") as tmp:
        root = Path(tmp)
        tests_dir = root / "crates" / "core" / "tests"
        (tests_dir / "common").mkdir(parents=True)
        (tests_dir / "common" / "mod.rs").write_text("pub fn helper() {}\n", encoding="utf-8")
        (tests_dir / "sub").mkdir(parents=True)
        (tests_dir / "sub" / "foo.rs").write_text("#[test]\nfn sub_ok() {}\n", encoding="utf-8")
        suite = tests_dir / "suite_core.rs"
        suite.write_text('mod common;\n#[path = "a.rs"]\nmod a;\n', encoding="utf-8")
        (tests_dir / "a.rs").write_text("#[test]\nfn ok() {}\n", encoding="utf-8")
        pkgs = {
            "english-core": {
                "name": "english-core",
                "manifest_path": str(root / "crates" / "core" / "Cargo.toml"),
                "targets": [{"name": "suite_core", "kind": ["test"], "src_path": str(suite)}],
            }
        }
        check(integration_test_registration_errors(pkgs) == [], "registered umbrella test passes")

        # 1. Plain unregistered orphan file.
        (tests_dir / "orphan.rs").write_text("#[test]\nfn lost() {}\n", encoding="utf-8")
        errs = integration_test_registration_errors(pkgs)
        check(len(errs) == 1 and "orphan.rs" in errs[0], "unregistered orphan test file caught")

        # 2. Line-commented and nested block-commented `#[path]` / `mod` must NOT bypass guard.
        suite.write_text(
            'mod common;\n#[path = "a.rs"]\nmod a;\n'
            '// #[path = "orphan.rs"]\n// mod orphan;\n'
            '/* outer /* inner */ #[path = "orphan.rs"] mod orphan; */\n',
            encoding="utf-8",
        )
        errs = integration_test_registration_errors(pkgs)
        check(len(errs) == 1 and "orphan.rs" in errs[0], "commented-out mod/path rejected")

        # 3. `#[path = "a.rs"] mod orphan;` must bind ONLY `a.rs`, NOT `orphan.rs`.
        suite.write_text('mod common;\n#[path = "a.rs"]\nmod orphan;\n', encoding="utf-8")
        errs = integration_test_registration_errors(pkgs)
        check(len(errs) == 1 and "orphan.rs" in errs[0], "mismatched path+mod does not cover orphan.rs")

        # 4. `#[path = "sub/foo.rs"] mod foo;` must NOT cover top-level `tests/foo.rs`.
        (tests_dir / "orphan.rs").unlink()
        (tests_dir / "foo.rs").write_text("#[test]\nfn top_foo() {}\n", encoding="utf-8")
        suite.write_text(
            'mod common;\n#[path = "a.rs"]\nmod a;\n#[path = "sub/foo.rs"]\nmod foo;\n',
            encoding="utf-8",
        )
        errs = integration_test_registration_errors(pkgs)
        check(len(errs) == 1 and "foo.rs" in errs[0], "subdir #[path] does not cover top-level foo.rs")
        (tests_dir / "foo.rs").unlink()

        # 5. Duplicate mounting across two umbrella suites must be rejected.
        suite.write_text('mod common;\n#[path = "a.rs"]\nmod a;\n', encoding="utf-8")
        suite2 = tests_dir / "suite_extra.rs"
        suite2.write_text('#[path = "a.rs"]\nmod a;\n', encoding="utf-8")
        pkgs["english-core"]["targets"].append(
            {"name": "suite_extra", "kind": ["test"], "src_path": str(suite2)}
        )
        errs = integration_test_registration_errors(pkgs)
        check(
            any("a.rs" in e and "multiple times" in e for e in errs),
            "duplicate mounting across two umbrella suites caught",
        )

    if failures:
        print("BOUNDARY SELF-TEST FAILED:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("Workspace boundary script self-tests OK (disable bypasses, alias/string/tree/cargo-metadata fixtures).")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run built-in regression fixtures and exit")
    parser.add_argument("--repo", type=Path, default=REPO, help="repository root (defaults to this script's parent)")
    args = parser.parse_args()
    repo = args.repo.resolve()
    if args.self_test:
        return run_self_tests()

    self_test_rc = run_self_tests()
    if self_test_rc != 0:
        return self_test_rc
    errors = verify_repo(repo)
    if errors:
        print("WORKSPACE BOUNDARY CHECK FAILED:")
        for e in errors:
            print(f"  - {e}")
        return 1
    print(
        "Workspace boundaries OK: core/storage UI-free (all targets), app normal/build deps clean "
        "(no rusqlite/reqwest/zip), app tests/build.rs clean (no reqwest), audio free of C bindings, "
        "real forbid(unsafe_code) headers present."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
