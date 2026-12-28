#!/usr/bin/env python3
"""Builds the compact built-in offline English-Chinese core lexicon from ECDICT.

Downloads skywind3000/ECDICT's ecdict.csv (MIT License) into a temporary directory,
filters high-frequency and exam vocabulary (Oxford 3000, Collins 1-5, zk/gk/cet4/
cet6/ky/ielts/toefl/gre, BNC/COCA top 25,000), drops pure inflection cross-references,
and writes a gzip-9 compressed 7-column TSV to assets/lexicon/ecdict_core.tsv.gz.
"""

from __future__ import annotations

import argparse
import csv
import gzip
import sqlite3
import os
import re
import sys
import tempfile
import urllib.request
from pathlib import Path

ECDICT_CSV_URL = "https://raw.githubusercontent.com/skywind3000/ECDICT/master/ecdict.csv"
EXAM_TAGS = {"zk", "gk", "cet4", "cet6", "ky", "ielts", "toefl", "gre"}
WORD_RE = re.compile(r"^[a-z][a-z'-]*$")
POS_PREFIX_RE = re.compile(r"^\s*([a-z]{1,5}\.)")
INFLECTION_ONLY_MARKERS = (
    "的复数",
    "的过去式",
    "的过去分词",
    "的现在分词",
    "的第三人称单数",
    "的比较级",
    "的最高级",
)

REPO_ROOT = Path(__file__).resolve().parent.parent
OUT_PATH = REPO_ROOT / "assets" / "lexicon" / "ecdict_core.tsv.gz"


def parse_positive_int(raw) -> int:
    s = str(raw if raw is not None else "").strip()
    if not s:
        return 0
    try:
        v = int(s)
        return v if v > 0 else 0
    except ValueError:
        return 0


TAG_TOKEN_RE = re.compile(r"^[a-z][a-z0-9]*$")
EXCHANGE_PART_RE = re.compile(r"^([0-9a-z]{1,2}):([A-Za-z0-9.' -]{1,28})$")


def clean_tag(raw_tag: str, max_len: int = 48) -> str:
    """Keeps clean space-separated lowercase ECDICT tags in appearance order."""
    out: list[str] = []
    seen: set[str] = set()
    for tok in (raw_tag or "").lower().split():
        if TAG_TOKEN_RE.match(tok) and tok not in seen:
            seen.add(tok)
            out.append(tok)
    joined = " ".join(out)
    return joined[:max_len].rsplit(" ", 1)[0] if len(joined) > max_len else joined


def clean_exchange(raw_ex: str, max_len: int = 140) -> str:
    """Keeps valid k:v inflection segments separated by '/', stripping tabs/newlines."""
    segs: list[str] = []
    for part in (raw_ex or "").split("/"):
        part = part.strip().replace("\t", " ").replace("\n", " ")
        m = EXCHANGE_PART_RE.match(part)
        if m:
            key, val = m.group(1), m.group(2).strip()
            segs.append(f"{key}:{val}")
    joined = "/".join(segs)
    if len(joined) <= max_len:
        return joined
    # Trim whole segments to fit max_len without cutting a segment in half.
    acc: list[str] = []
    cur_len = 0
    for seg in segs:
        add = len(seg) if not acc else len(seg) + 1
        if cur_len + add > max_len:
            break
        acc.append(seg)
        cur_len += add
    return "/".join(acc)


def sanitize_tsv(text: str, max_len: int) -> str:
    cleaned = (
        text.replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\\r", "\n")
        .replace("\t", " ")
        .replace("\r\n", "\n")
        .replace("\r", "\n")
    )
    parts = [p.strip() for p in cleaned.split("\n") if p.strip()]
    joined = "；".join(parts)
    joined = re.sub(r"\s+", " ", joined).strip()
    if len(joined) > max_len:
        # Prefer cutting at a Chinese semicolon or ASCII semicolon/comma/space near max_len
        cut = joined[:max_len]
        for sep in ("；", "; ", ", ", " "):
            idx = cut.rfind(sep)
            if idx >= max_len // 2:
                return cut[:idx].rstrip("；; ,")
        return cut.rstrip("；; ,")
    return joined


def sanitize_en_brief(text: str, max_len: int) -> str:
    cleaned = (
        text.replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\\r", "\n")
        .replace("\t", " ")
        .replace("\r\n", "\n")
        .replace("\r", "\n")
    )
    first = ""
    for line in cleaned.split("\n"):
        s = line.strip()
        if s:
            first = s
            break
    first = re.sub(r"\s+", " ", first).strip()
    if len(first) > max_len:
        cut = first[:max_len]
        idx = cut.rfind(" ")
        if idx >= max_len // 2:
            return cut[:idx].rstrip(";, ")
        return cut.rstrip(";, ")
    return first


def is_inflection_only(translation: str, exchange: str, has_priority_meta: bool) -> bool:
    ex = (exchange or "").strip()
    if "0:" in ex and not has_priority_meta:
        return True
    norm = (
        translation.replace("\\r\\n", "\n")
        .replace("\\n", "\n")
        .replace("\\r", "\n")
        .replace("\r\n", "\n")
        .replace("\r", "\n")
    )
    lines = [l.strip() for l in norm.split("\n") if l.strip()]
    if not lines:
        return True
    # Drop if every translation line is solely describing an inflection form
    return all(any(marker in line for marker in INFLECTION_ONLY_MARKERS) and len(line) <= 24 for line in lines)


def normalize_phonetic(raw: str) -> str:
    s = (raw or "").replace("\t", " ").replace("\n", " ").replace("\r", " ").strip()
    if not s:
        return ""
    if (s.startswith("/") and s.endswith("/")) or (s.startswith("[") and s.endswith("]")):
        return s
    return f"/{s}/"


def extract_pos(raw_pos: str, translation: str) -> str:
    pos = (raw_pos or "").strip()
    if pos:
        first = pos.split("/")[0].strip()
        code = first.split(":")[0].strip().lower()
        mapping = {
            "n": "n.",
            "v": "v.",
            "a": "adj.",
            "j": "adj.",
            "r": "adv.",
            "d": "adv.",
            "p": "prep.",
            "c": "conj.",
            "i": "int.",
            "u": "pron.",
            "m": "num.",
            "t": "art.",
        }
        if code in mapping:
            return mapping[code]
    m = POS_PREFIX_RE.match(translation or "")
    if m:
        return m.group(1).lower()
    return ""


def infer_cefr(tags: set[str], oxford: bool, freq_rank: int) -> str:
    if "zk" in tags:
        return "A1"
    if "gk" in tags:
        return "A2"
    if "cet4" in tags or oxford:
        return "B1"
    if "cet6" in tags or "ky" in tags:
        return "B2"
    if "ielts" in tags or "toefl" in tags or "gre" in tags:
        return "C1"
    if freq_rank > 0:
        if freq_rank <= 1000:
            return "A1"
        if freq_rank <= 2500:
            return "A2"
        if freq_rank <= 6000:
            return "B1"
        if freq_rank <= 12000:
            return "B2"
    return ""


def priority_score(
    oxford: bool, collins: int, tags: set[str], freq_rank: int, has_phonetic: bool
) -> tuple[int, int, int, int]:
    return (
        0 if oxford else 1,
        0 if collins > 0 else 1,
        0 if tags else 1,
        freq_rank if freq_rank > 0 else 999_999,
    ) if has_phonetic else (1, 1, 1, 999_999)


def iter_sqlite_rows(sqlite_path: str):
    uri = Path(sqlite_path).resolve().as_uri() + "?mode=ro"
    conn = sqlite3.connect(uri, uri=True)
    try:
        cur = conn.execute(
            "SELECT word, phonetic, pos, definition, translation, oxford, collins, tag, bnc, frq, exchange "
            "FROM stardict"
        )
        for r in cur:
            yield {
                "word": r[0],
                "phonetic": r[1],
                "pos": r[2],
                "definition": r[3],
                "translation": r[4],
                "oxford": r[5],
                "collins": r[6],
                "tag": r[7],
                "bnc": r[8],
                "frq": r[9],
                "exchange": r[10],
            }
    finally:
        conn.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--sqlite",
        default=None,
        help="Read from a local official ECDICT stardict.sqlite instead of downloading ecdict.csv",
    )
    parser.add_argument(
        "--out",
        default=str(OUT_PATH),
        help="Output gzip TSV path (default: assets/lexicon/ecdict_core.tsv.gz)",
    )
    args = parser.parse_args()
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    csv.field_size_limit(min(sys.maxsize, 10_000_000))

    with tempfile.TemporaryDirectory() as tmp:
        if args.sqlite:
            print(f"Reading official ECDICT SQLite database from {args.sqlite} ...")
            rows_iter = iter_sqlite_rows(args.sqlite)
            source_label = f"SQLite rows from {args.sqlite}"
        else:
            csv_path = Path(tmp) / "ecdict.csv"
            print(f"Downloading {ECDICT_CSV_URL} ...")
            req = urllib.request.Request(
                ECDICT_CSV_URL,
                headers={"User-Agent": "Engez-Lexicon-Builder/1.0"},
            )
            with urllib.request.urlopen(req, timeout=120) as resp, open(csv_path, "wb") as fh:
                total = 0
                while True:
                    chunk = resp.read(256 * 1024)
                    if not chunk:
                        break
                    fh.write(chunk)
                    total += len(chunk)
            print(f"Downloaded {total:,} bytes to temp file.")
            fh = open(csv_path, "r", encoding="utf-8-sig", newline="")
            rows_iter = csv.DictReader(fh)
            source_label = "CSV rows"

        best: dict[str, tuple[tuple[int, int, int, int], tuple[str, ...]]] = {}
        seen_rows = 0
        uncompressed_bytes = 0

        try:
            for row in rows_iter:
                seen_rows += 1
                raw_word = (row.get("word") or "").strip()
                lemma = raw_word.lower()
                if not WORD_RE.match(lemma):
                    continue
                if len(lemma) == 1 and lemma not in ("a", "i"):
                    continue
                if len(lemma) > 32:
                    continue

                translation = (row.get("translation") or "").strip()
                if not translation:
                    continue
                if not any("\u4e00" <= ch <= "\u9fff" for ch in translation):
                    continue

                oxford = str(row.get("oxford") or "").strip() == "1"
                collins = parse_positive_int(row.get("collins") or "")
                collins = collins if 1 <= collins <= 5 else 0
                raw_tag = (row.get("tag") or "").strip().lower()
                tags = {t for t in raw_tag.split() if t in EXAM_TAGS}
                frq = parse_positive_int(row.get("frq") or "")
                bnc = parse_positive_int(row.get("bnc") or "")

                keep = (
                    oxford
                    or collins > 0
                    or bool(tags)
                    or (0 < frq <= 25000)
                    or (0 < bnc <= 25000)
                )
                if not keep:
                    continue

                has_priority_meta = oxford or collins > 0 or bool(tags)
                if is_inflection_only(translation, row.get("exchange") or "", has_priority_meta):
                    continue

                zh_meaning = sanitize_tsv(translation, 160)
                if not zh_meaning:
                    continue
                phonetic = normalize_phonetic(row.get("phonetic") or "")
                pos = extract_pos(row.get("pos") or "", translation)
                en_brief = sanitize_en_brief(row.get("definition") or "", 90)
                freq_rank = frq if frq > 0 else bnc
                cefr = infer_cefr(tags, oxford, freq_rank)
                freq_str = str(freq_rank) if freq_rank > 0 else ""
                tag_str = clean_tag(raw_tag)
                exchange_str = clean_exchange(row.get("exchange") or "")

                score = priority_score(oxford, collins, tags, freq_rank, bool(phonetic))
                rec = (lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_str, tag_str, exchange_str)

                prev = best.get(lemma)
                if prev is None or score < prev[0]:
                    best[lemma] = (score, rec)
        finally:
            close_fn = getattr(rows_iter, "close", None)
            if close_fn is not None and not args.sqlite:
                close_fn()
            fh_ref = locals().get("fh")
            if fh_ref is not None and not args.sqlite:
                fh_ref.close()

    sorted_keys = sorted(best.keys())
    tmp_out = out_path.with_suffix(out_path.suffix + ".tmp")
    with open(tmp_out, "wb") as raw_fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw_fh, compresslevel=9, mtime=0) as gz:
            for k in sorted_keys:
                line = "\t".join(best[k][1]) + "\n"
                line_b = line.encode("utf-8")
                uncompressed_bytes += len(line_b)
                gz.write(line_b)
    os.replace(tmp_out, out_path)

    out_size = out_path.stat().st_size
    print(f"Processed {seen_rows:,} {source_label} -> {len(sorted_keys):,} curated 9-column entries.")
    print(f"Wrote {out_path} ({out_size:,} bytes gz, {out_size / (1024 * 1024):.3f} MiB; uncompressed {uncompressed_bytes:,} bytes).")
    for probe in ("abandon", "ubiquitous", "algorithm", "study"):
        entry = best.get(probe)
        print(f"  probe[{probe}]: {entry[1] if entry else None}")
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
