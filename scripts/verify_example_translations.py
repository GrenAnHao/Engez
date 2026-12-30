#!/usr/bin/env python3
"""Read-only validator for assets/lexicon/example_translations.json.

Verifies:
- No duplicate JSON keys
- Every key is whitespace-normalized and comes from roleplay_scenarios.json
  offline_shadow_lines / sample_replies (12..=180 chars, >=3 words)
- Every value is non-empty, contains at least one CJK character, length <= 200,
  and does not equal the English key
- Prints any uncovered source sentences for manual curation.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCENARIOS_PATH = ROOT / "assets" / "curriculum" / "roleplay_scenarios.json"
UNITS_PATH = ROOT / "assets" / "curriculum" / "units.json"
TRANSLATIONS_PATH = ROOT / "assets" / "lexicon" / "example_translations.json"
CJK_RE = re.compile(r"[\u4e00-\u9fff]")


def normalize(text: str) -> str:
    return " ".join(text.split())


def load_json_no_dupes(path: Path) -> dict[str, str]:
    def hook(pairs: list[tuple[str, object]]) -> dict[str, str]:
        out: dict[str, str] = {}
        dupes: list[str] = []
        for k, v in pairs:
            if k in out:
                dupes.append(k)
            if not isinstance(v, str):
                raise ValueError(f"Non-string value for key {k!r}: {v!r}")
            out[k] = v
        if dupes:
            raise ValueError(f"Duplicate keys in {path}: {dupes}")
        return out

    with path.open("r", encoding="utf-8") as fh:
        data = json.load(fh, object_pairs_hook=hook)
    if not isinstance(data, dict):
        raise ValueError(f"{path} root must be a JSON object")
    return data


def main() -> int:
    units = json.loads(UNITS_PATH.read_text(encoding="utf-8"))
    scenarios = json.loads(SCENARIOS_PATH.read_text(encoding="utf-8"))

    bilingual: set[str] = set()
    for u in units:
        for line in u.get("payload", {}).get("lines", []):
            if str(line.get("translation", "")).strip():
                bilingual.add(normalize(str(line.get("text", ""))))
    for sc in scenarios:
        if str(sc.get("starter_translation", "")).strip():
            bilingual.add(normalize(str(sc.get("starter_line", ""))))

    source_sentences: set[str] = set()
    for sc in scenarios:
        for s in sc.get("offline_shadow_lines", []) + sc.get("sample_replies", []):
            cleaned = normalize(str(s))
            if 12 <= len(cleaned) <= 180 and len(cleaned.split()) >= 3:
                source_sentences.add(cleaned)

    translations = load_json_no_dupes(TRANSLATIONS_PATH)
    errors: list[str] = []

    if len(translations) < 100:
        errors.append(f"Expected >= 100 translations, got {len(translations)}")

    for k, v in translations.items():
        nk = normalize(k)
        if not nk or nk != k:
            errors.append(f"Key is empty or not whitespace-normalized: {k!r}")
        if nk not in source_sentences:
            errors.append(f"Key not in scenario source sentence pool: {k!r}")
        tv = v.strip()
        if not tv:
            errors.append(f"Empty translation for key: {k!r}")
        elif not CJK_RE.search(tv):
            errors.append(f"Translation lacks CJK characters for key {k!r}: {tv!r}")
        elif tv == nk:
            errors.append(f"Translation equals English key: {k!r}")
        elif len(tv) > 200:
            errors.append(f"Translation exceeds 200 chars for key {k!r}: len={len(tv)}")

    uncovered = sorted((source_sentences - bilingual) - set(translations.keys()))
    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    print(
        f"example_translations.json OK: {len(translations)} entries verified, "
        f"0 duplicate keys, {len(uncovered)} extra unmapped scenario sentences."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
