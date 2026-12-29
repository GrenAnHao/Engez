#!/usr/bin/env python3
"""Validate release version invariants and emit GitHub Actions outputs.

Release version policy (CI-5):
  * The repository is the single source of truth: a release version is bumped in
    `Cargo.toml` (`[workspace.package] version`) and `Cargo.lock` via a normal commit
    on `main` BEFORE the tag is pushed. CI never rewrites `Cargo.toml` at build time.
  * A `v*` tag must match `^vMAJOR.MINOR.PATCH(-prerelease)?$` and its version must
    equal the workspace version in both `Cargo.toml` and `Cargo.lock` (all five
    workspace crates).
  * Manual `workflow_dispatch` runs use the current `Cargo.toml` version (no tag needed).

Outputs written to `$GITHUB_OUTPUT` (or `--github-output`): `version`, `core_version`, `is_tag`.
Run with `--self-test` for pure-Python regression fixtures (no cargo needed).
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
WORKSPACE_CRATES = ("english-core", "english-storage", "english-ai", "english-audio", "english-app")
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")
TAG_RE = re.compile(r"^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")


class ReleaseVersionError(Exception):
    pass


def _load_toml(path: Path) -> dict:
    text = path.read_text(encoding="utf-8")
    try:
        import tomllib
    except ModuleNotFoundError:  # Python < 3.11 fallback (CI uses 3.11+)
        return _load_toml_fallback(path, text)
    try:
        return tomllib.loads(text)
    except Exception as exc:  # noqa: BLE001 - surface a clear message, never a traceback wall
        raise ReleaseVersionError(f"Failed to parse TOML at {path}: {exc}") from exc


def _load_toml_fallback(path: Path, text: str) -> dict:
    """Minimal fallback for the two tables we read (workspace.package + [[package]])."""
    ws_match = re.search(r"(?ms)^\[workspace\.package\]\s*\n(.*?)(?=^\[|\Z)", text)
    ws_version = None
    if ws_match:
        m = re.search(r'(?m)^version\s*=\s*"([^"]+)"', ws_match.group(1))
        if m:
            ws_version = m.group(1)
    packages = []
    for block in re.finditer(r"(?ms)^\[\[package\]\]\s*\n(.*?)(?=^\[|\Z)", text):
        name_m = re.search(r'(?m)^name\s*=\s*"([^"]+)"', block.group(1))
        ver_m = re.search(r'(?m)^version\s*=\s*"([^"]+)"', block.group(1))
        if name_m and ver_m:
            packages.append({"name": name_m.group(1), "version": ver_m.group(1)})
    data: dict = {"package": packages}
    if ws_version is not None:
        data["workspace"] = {"package": {"version": ws_version}}
    else:
        # Keep the same shape as tomllib so callers can report "missing workspace version".
        _ = path
    return data


def resolve_release_version(
    cargo_toml: Path, cargo_lock: Path, ref: str, ref_name: str, event: str = "push"
) -> dict:
    manifest = _load_toml(cargo_toml)
    ws_version = manifest.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(ws_version, str) or not ws_version:
        raise ReleaseVersionError(f"{cargo_toml} is missing [workspace.package] version")
    if not VERSION_RE.match(ws_version):
        raise ReleaseVersionError(
            f"Cargo.toml [workspace.package] version `{ws_version}` is not MAJOR.MINOR.PATCH(-prerelease)"
        )

    # Manual `workflow_dispatch` runs never publish and always use the committed manifest version,
    # even when dispatched on a tag ref (github.ref == refs/tags/vX.Y.Z). Only a real tag push is
    # validated as a release tag.
    is_tag = event != "workflow_dispatch" and ref.startswith("refs/tags/")
    tag = ""
    if is_tag:
        tag = ref_name or ref[len("refs/tags/"):]
        if not TAG_RE.match(tag):
            raise ReleaseVersionError(
                f"Release tag must match vMAJOR.MINOR.PATCH(-prerelease), got: {tag!r}"
            )
        tag_version = tag[1:]
        if ws_version != tag_version:
            raise ReleaseVersionError(
                f"Release tag {tag} does not match Cargo.toml [workspace.package] version `{ws_version}`. "
                "Bump the version in Cargo.toml and Cargo.lock in a normal commit on main before tagging "
                "(release builds no longer rewrite Cargo.toml at build time)."
            )
        version = tag_version
    else:
        version = ws_version

    lock = _load_toml(cargo_lock)
    lock_versions = {
        entry["name"]: entry["version"]
        for entry in lock.get("package", [])
        if isinstance(entry, dict) and isinstance(entry.get("name"), str) and isinstance(entry.get("version"), str)
    }
    for crate in WORKSPACE_CRATES:
        locked = lock_versions.get(crate)
        if locked is None:
            raise ReleaseVersionError(f"Cargo.lock is missing workspace crate `{crate}`")
        if locked != version:
            raise ReleaseVersionError(
                f"Cargo.lock has `{crate}` version `{locked}` but the release version is `{version}`. "
                "After bumping Cargo.toml, run `cargo metadata --format-version 1 > /dev/null` (any "
                "non---locked cargo command) so Cargo.lock is updated, then commit Cargo.lock."
            )

    return {
        "version": version,
        "core_version": version.split("-", 1)[0],
        "is_tag": "true" if is_tag else "false",
        "tag": tag,
    }


def run_self_tests() -> int:
    failures: list[str] = []
    lock_template = (
        "version = 4\n\n"
        + "".join(
            f'[[package]]\nname = "{crate}"\nversion = "0.2.0"\n\n' for crate in WORKSPACE_CRATES
        )
        + '[[package]]\nname = "serde"\nversion = "1.0.0"\n'
    )
    manifest = '[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "0.2.0"\n'

    def run(
        manifest_text: str, lock_text: str, ref: str, ref_name: str, event: str = "push"
    ) -> tuple[dict | None, str]:
        with tempfile.TemporaryDirectory(prefix="release-version-selftest-") as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(manifest_text, encoding="utf-8")
            (root / "Cargo.lock").write_text(lock_text, encoding="utf-8")
            try:
                return (
                    resolve_release_version(
                        root / "Cargo.toml", root / "Cargo.lock", ref, ref_name, event
                    ),
                    "",
                )
            except ReleaseVersionError as exc:
                return None, str(exc)

    def expect(cond: bool, label: str) -> None:
        if not cond:
            failures.append(label)

    result, err = run(manifest, lock_template, "refs/tags/v0.2.0", "v0.2.0")
    expect(result is not None and result["version"] == "0.2.0" and result["is_tag"] == "true", f"matching tag accepted ({err})")
    result, err = run(manifest, lock_template, "refs/tags/v0.2.0-rc.1", "v0.2.0-rc.1")
    expect(result is None and "does not match" in err, "prerelease tag mismatch rejected")
    result, err = run(
        manifest.replace('version = "0.2.0"', 'version = "0.3.0-rc.1"'),
        lock_template.replace('version = "0.2.0"', 'version = "0.3.0-rc.1"'),
        "refs/tags/v0.3.0-rc.1",
        "v0.3.0-rc.1",
    )
    expect(result is not None and result["core_version"] == "0.3.0", "prerelease tag accepted with core version")
    result, err = run(manifest, lock_template, "refs/tags/v1.2", "v1.2")
    expect(result is None and "must match vMAJOR" in err, "malformed tag rejected")
    result, err = run(manifest, lock_template, "refs/tags/v0.2.1", "v0.2.1")
    expect(result is None and "does not match Cargo.toml" in err, "tag/manifest mismatch rejected")
    result, err = run(manifest, lock_template, "refs/heads/main", "main")
    expect(result is not None and result["is_tag"] == "false" and result["version"] == "0.2.0", "manual dispatch uses manifest version")
    # workflow_dispatch on a tag ref must be a dry-run: no tag-equality/publish semantics.
    result, err = run(manifest, lock_template, "refs/tags/v0.2.0", "v0.2.0", "workflow_dispatch")
    expect(result is not None and result["is_tag"] == "false", "dispatch on tag ref stays dry-run")
    result, err = run(manifest, lock_template, "refs/tags/v9.9.9", "v9.9.9", "workflow_dispatch")
    expect(result is not None and result["is_tag"] == "false" and result["version"] == "0.2.0", "dispatch on mismatched tag ref still uses manifest version")
    result, err = run(manifest, lock_template.replace('name = "english-app"\nversion = "0.2.0"', 'name = "english-app"\nversion = "0.1.0"'), "refs/heads/main", "main")
    expect(result is None and "Cargo.lock" in err, "stale Cargo.lock workspace version rejected")
    result, err = run(manifest, lock_template.replace('name = "english-audio"\n', ""), "refs/heads/main", "main")
    expect(result is None and "missing workspace crate" in err, "missing workspace crate in Cargo.lock rejected")

    if failures:
        print("RELEASE VERSION SELF-TEST FAILED:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("Release version script self-tests OK (tag/manifest/lock invariants).")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run built-in regression fixtures and exit")
    parser.add_argument("--repo", type=Path, default=REPO, help="repository root")
    parser.add_argument("--event", default=os.environ.get("GITHUB_EVENT_NAME", "push"), help="GitHub event name (defaults to $GITHUB_EVENT_NAME or push)")
    parser.add_argument("--ref", default=os.environ.get("GITHUB_REF", ""), help="GitHub ref (defaults to $GITHUB_REF)")
    parser.add_argument("--ref-name", default=os.environ.get("GITHUB_REF_NAME", ""), help="GitHub ref name (defaults to $GITHUB_REF_NAME)")
    parser.add_argument("--github-output", default=os.environ.get("GITHUB_OUTPUT", ""), help="file to append step outputs to")
    args = parser.parse_args()

    if args.self_test:
        return run_self_tests()

    repo = args.repo.resolve()
    try:
        result = resolve_release_version(
            repo / "Cargo.toml", repo / "Cargo.lock", args.ref, args.ref_name, args.event
        )
    except ReleaseVersionError as exc:
        print(f"Release version check FAILED: {exc}", file=sys.stderr)
        return 1

    kind = f"tag {result['tag']}" if result["is_tag"] == "true" else "manual dispatch (no tag)"
    print(f"Release version OK: {result['version']} (core {result['core_version']}, {kind})")
    if args.github_output:
        with open(args.github_output, "a", encoding="utf-8") as fh:
            for key in ("version", "core_version", "is_tag"):
                fh.write(f"{key}={result[key]}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
