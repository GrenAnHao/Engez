#!/usr/bin/env python3
"""Builds offline phonetics assets for Engez (English Studio):

1. assets/phonetics/cmudict_core.tsv.gz
   Compact pronunciation index extracted from BSD-2-Clause CMUdict intersected
   with the built-in ECDICT core lexicon (assets/lexicon/ecdict_core.tsv.gz) and
   core_lexicon.json, preserving 0/1/2 stress markers and dropping proper nouns.

2. assets/phonetics/phoneme_audio.zip
   All 48 English phoneme human audio recordings sourced from Creative Commons /
   Public Domain files on Wikimedia Commons, normalized via ffmpeg to mono 24 kHz
   64 kbps MP3 (-16 LUFS), plus manifest.json with SHA-256 checksums.

3. assets/phonetics/NOTICE.md
   Full CMUdict BSD-2-Clause license text and per-clip Wikimedia Commons attribution.

Usage:
    python scripts/build_phonetics_assets.py           # download & build all assets
    python scripts/build_phonetics_assets.py --verify  # verify existing generated assets
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import html
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = REPO_ROOT / "assets" / "phonetics"
PHONEMES_JSON = OUT_DIR / "phonemes.json"
PACKS_JSON = OUT_DIR / "minimal_pair_packs.json"
CMUDICT_OUT = OUT_DIR / "cmudict_core.tsv.gz"
AUDIO_ZIP_OUT = OUT_DIR / "phoneme_audio.zip"
NOTICE_OUT = OUT_DIR / "NOTICE.md"

ECDICT_GZ = REPO_ROOT / "assets" / "lexicon" / "ecdict_core.tsv.gz"
CORE_LEXICON_JSON = REPO_ROOT / "assets" / "lexicon" / "core_lexicon.json"

CMUDICT_URL = "https://raw.githubusercontent.com/cmusphinx/cmudict/master/cmudict.dict"
COMMONS_API = "https://commons.wikimedia.org/w/api.php"
USER_AGENT = "EngezPhoneticsBuilder/1.0 (https://github.com/GrenAnHao/Engez)"

MAX_ZIP_BYTES = 4 * 1024 * 1024
MIN_CMUDICT_ENTRIES = 15_000
CACHE_DIR = Path(tempfile.gettempdir()) / "engez_phonetics_build_cache"

WORD_RE = re.compile(r"^[a-z]{2,14}$")
STRESS_RE = re.compile(r"[0-2]$")
HTML_TAG_RE = re.compile(r"<[^>]+>")

# 46 direct Wikimedia Commons human recordings + 2 explicit CC-BY-SA derivative pairs (tr, dr).
AUDIO_SOURCES: dict[str, dict[str, object]] = {
    # 12 Monophthongs
    "iy": {"file": "Close_front_unrounded_vowel.ogg"},
    "ih": {"file": "Near-close_near-front_unrounded_vowel.ogg"},
    "eh": {"file": "Open-mid_front_unrounded_vowel.ogg"},
    "ae": {"file": "Near-open_front_unrounded_vowel.ogg"},
    "aa": {"file": "Open_back_unrounded_vowel.ogg"},
    "ao_short": {"file": "Open_back_rounded_vowel.ogg"},
    "ao": {"file": "Open-mid_back_rounded_vowel.ogg"},
    "uh": {"file": "Near-close_near-back_rounded_vowel.ogg"},
    "uw": {"file": "Close_back_rounded_vowel.ogg"},
    "ah": {"file": "Open-mid_back_unrounded_vowel.ogg"},
    "er": {"file": "En-us-er.ogg", "note": "General American rhotic vowel /ɝː/"},
    "ax": {"file": "Mid-central_vowel.ogg"},
    # 8 Diphthongs
    "ey": {"file": "En-us-A.ogg", "note": "Isolated spoken English letter 'A' (/eɪ/)"},
    "ay": {"file": "En-us-eye.ogg", "note": "Isolated spoken English word 'eye' (/aɪ/)"},
    "oy": {"file": "En-uk-oi.ogg", "note": "Isolated spoken English 'oi' (/ɔɪ/)"},
    "ow": {"file": "En-us-O.ogg", "note": "Isolated spoken English letter 'O' (/oʊ/)"},
    "aw": {"file": "LL-Q1860 (eng)-Pvanp7-aʊ (diphthong).wav", "note": "Lingua Libre isolated /aʊ/"},
    "ir": {"file": "En-us-ear.ogg", "note": "Isolated spoken English word 'ear' (/ɪr/)"},
    "er_diph": {"file": "En-us-air.ogg", "note": "Isolated spoken English word 'air' (/er/)"},
    "ur": {"file": "LL-Q1860 (eng)-Pvanp7-ʊə (diphthong).wav", "note": "Lingua Libre isolated /ʊə/"},
    # 24 Core consonants
    "p": {"file": "Voiceless_bilabial_plosive.ogg"},
    "b": {"file": "Voiced_bilabial_plosive.ogg"},
    "t": {"file": "Voiceless_alveolar_plosive.ogg"},
    "d": {"file": "Voiced_alveolar_plosive.ogg"},
    "k": {"file": "Voiceless_velar_plosive.ogg"},
    "g": {"file": "Voiced_velar_plosive.ogg"},
    "f": {"file": "Voiceless_labiodental_fricative.ogg"},
    "v": {"file": "Voiced_labiodental_fricative.ogg"},
    "th": {"file": "Voiceless_dental_fricative.ogg"},
    "dh": {"file": "Voiced_dental_fricative.ogg"},
    "s": {"file": "Voiceless_alveolar_sibilant.ogg"},
    "z": {"file": "Voiced_alveolar_sibilant.ogg"},
    "sh": {"file": "Voiceless_palato-alveolar_sibilant.ogg"},
    "zh": {"file": "Voiced_palato-alveolar_sibilant.ogg"},
    "hh": {"file": "Voiceless_glottal_fricative.ogg"},
    "ch": {"file": "Voiceless_palato-alveolar_affricate.ogg"},
    "jh": {"file": "Voiced_palato-alveolar_affricate.ogg"},
    "m": {"file": "Bilabial_nasal.ogg"},
    "n": {"file": "Alveolar_nasal.ogg"},
    "ng": {"file": "Velar_nasal.ogg"},
    "l": {"file": "Alveolar_lateral_approximant.ogg"},
    "r": {"file": "Alveolar_approximant.ogg"},
    "w": {"file": "Voiced_labio-velar_approximant.ogg"},
    "y": {"file": "Palatal_approximant.ogg"},
    # 4 Pedagogical clusters
    "tr": {
        "concat": ["Voiceless_alveolar_plosive.ogg", "Alveolar_approximant.ogg"],
        "note": "Derivative concatenation of Wikimedia CC /t/ + /r/ human recordings",
    },
    "dr": {
        "concat": ["Voiced_alveolar_plosive.ogg", "Alveolar_approximant.ogg"],
        "note": "Derivative concatenation of Wikimedia CC /d/ + /r/ human recordings",
    },
    "ts": {"file": "Voiceless_alveolar_sibilant_affricate.oga"},
    "dz": {"file": "Voiced_alveolar_sibilant_affricate.oga"},
}


def find_ffmpeg() -> str:
    exe = shutil.which("ffmpeg")
    if exe:
        return exe
    fallback = Path(os.environ.get("LOCALAPPDATA", "")) / "Microsoft" / "WinGet" / "Links" / "ffmpeg.exe"
    if fallback.is_file():
        return str(fallback)
    raise RuntimeError("ffmpeg not found on PATH or WinGet Links directory")


def find_ffprobe(ffmpeg_exe: str) -> str | None:
    exe = shutil.which("ffprobe")
    if exe:
        return exe
    sibling = Path(ffmpeg_exe).with_name("ffprobe.exe" if os.name == "nt" else "ffprobe")
    if sibling.is_file():
        return str(sibling)
    return None


def http_get(url: str, timeout: int = 30, retries: int = 3) -> bytes:
    last_err: Exception | None = None
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read()
        except Exception as exc:
            last_err = exc
            time.sleep(1.0 + attempt * 1.5)
    raise RuntimeError(f"Failed to fetch {url}: {last_err}")


def strip_html(raw: str) -> str:
    return re.sub(r"\s+", " ", html.unescape(HTML_TAG_RE.sub("", raw or ""))).strip()


def load_lexicon_words() -> dict[str, str]:
    words: dict[str, str] = {}
    with gzip.open(ECDICT_GZ, "rt", encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\r\n").split("\t")
            if len(parts) < 4:
                continue
            lemma = parts[0].strip().lower()
            zh = parts[3].strip()
            if lemma and zh:
                words[lemma] = zh
    with open(CORE_LEXICON_JSON, encoding="utf-8") as f:
        for entry in json.load(f):
            lemma = entry.get("lemma", "").strip().lower()
            zh = entry.get("zh_meaning", "").strip()
            if lemma and zh:
                words[lemma] = zh
    return words


def is_proper_noun_only(zh: str) -> bool:
    s = zh.strip()
    if "人名" in s and not any(tag in s for tag in ("vt.", "vi.", "adj.", "adv.", "prep.", "conj.")):
        # Drop pure person-name glosses like "n. (Aaron)人名；..."
        if re.match(r"^(n\.\s*)?(\([A-Za-z]+\)|（.*）|.*男子名|.*女子名).*人名", s):
            return True
        if s.count("；") == 0 and s.count(",") <= 1 and "人名" in s:
            return True
    return False


def build_cmudict() -> int:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    cached = CACHE_DIR / "cmudict.dict"
    if not cached.is_file() or cached.stat().st_size < 1_000_000:
        print(f"Downloading CMUdict from {CMUDICT_URL}...")
        data = http_get(CMUDICT_URL, timeout=60)
        cached.write_bytes(data)
    else:
        data = cached.read_bytes()

    lexicon = load_lexicon_words()
    entries: dict[str, str] = {}

    for raw_line in data.decode("utf-8", errors="replace").splitlines():
        line = raw_line.strip()
        if not line or line.startswith(";;;"):
            continue
        # Strip inline comments if any
        if "#" in line:
            line = line.split("#", 1)[0].strip()
        parts = line.split()
        if len(parts) < 2:
            continue
        word_raw = parts[0]
        # Keep only primary pronunciation (no "(2)" variant marker)
        if "(" in word_raw:
            continue
        word = word_raw.lower()
        if not WORD_RE.match(word):
            continue
        if word not in lexicon:
            continue
        if is_proper_noun_only(lexicon[word]):
            continue
        phones = [p.upper() for p in parts[1:]]
        if not phones:
            continue
        entries[word] = " ".join(phones)

    # Ensure every example word in phonemes.json and every word in minimal_pair_packs.json
    # present in CMUdict is preserved even if missing from ECDICT core.
    extra_words: set[str] = set()
    with open(PHONEMES_JSON, encoding="utf-8") as f:
        for ph in json.load(f):
            for ex in ph["examples"]:
                extra_words.add(ex["word"].lower())
    with open(PACKS_JSON, encoding="utf-8") as f:
        for pk in json.load(f):
            for pr in pk["pairs"]:
                extra_words.add(pr["word_a"].lower())
                extra_words.add(pr["word_b"].lower())

    for raw_line in data.decode("utf-8", errors="replace").splitlines():
        line = raw_line.strip()
        if not line or line.startswith(";;;"):
            continue
        if "#" in line:
            line = line.split("#", 1)[0].strip()
        parts = line.split()
        if len(parts) < 2 or "(" in parts[0]:
            continue
        word = parts[0].lower()
        if word in extra_words and word not in entries:
            entries[word] = " ".join(p.upper() for p in parts[1:])

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    with gzip.open(CMUDICT_OUT, "wt", encoding="utf-8", compresslevel=9, newline="\n") as out:
        for word in sorted(entries.keys()):
            out.write(f"{word}\t{entries[word]}\n")

    print(f"Wrote {CMUDICT_OUT} ({len(entries)} entries, {CMUDICT_OUT.stat().st_size:,} bytes)")
    return len(entries)


def query_commons_metadata(filenames: list[str]) -> dict[str, dict[str, str]]:
    meta: dict[str, dict[str, str]] = {}
    unique = sorted(set(filenames))
    chunk_size = 25
    for i in range(0, len(unique), chunk_size):
        chunk = unique[i : i + chunk_size]
        params = {
            "action": "query",
            "titles": "|".join(f"File:{name}" for name in chunk),
            "prop": "imageinfo",
            "iiprop": "url|extmetadata",
            "format": "json",
        }
        url = f"{COMMONS_API}?{urllib.parse.urlencode(params)}"
        payload = json.loads(http_get(url, timeout=30).decode("utf-8"))
        for page in payload.get("query", {}).get("pages", {}).values():
            title = page.get("title", "").removeprefix("File:").replace(" ", "_")
            ii = page.get("imageinfo")
            if not ii:
                continue
            info = ii[0]
            ext = info.get("extmetadata", {})
            artist = strip_html(ext.get("Artist", {}).get("value", "")) or "Wikimedia Commons contributor"
            lic = strip_html(ext.get("LicenseShortName", {}).get("value", "")) or "CC / Public Domain"
            meta[title] = {
                "filename": title,
                "url": info.get("url", ""),
                "page_url": info.get("descriptionurl", f"https://commons.wikimedia.org/wiki/File:{urllib.parse.quote(title)}"),
                "author": artist,
                "license": lic,
            }
        time.sleep(0.25)
    return meta


def probe_duration(ffprobe_exe: str | None, path: Path) -> float:
    if not ffprobe_exe:
        return 0.5
    out = subprocess.check_output(
        [
            ffprobe_exe,
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            str(path),
        ],
        text=True,
    ).strip()
    return float(out)


def normalize_to_mp3(ffmpeg_exe: str, ffprobe_exe: str | None, src: Path, dst: Path) -> float:
    # First try gentle silence trim; fall back without silenceremove if clip becomes too short.
    af_trimmed = (
        "highpass=f=70,"
        "silenceremove=start_periods=1:start_threshold=-42dB:start_silence=0.04,"
        "areverse,silenceremove=start_periods=1:start_threshold=-42dB:start_silence=0.06,areverse,"
        "loudnorm=I=-16:TP=-1.5:LRA=11,"
        "apad=pad_dur=0.04"
    )
    af_plain = "highpass=f=70,loudnorm=I=-16:TP=-1.5:LRA=11,apad=pad_dur=0.04"

    for af in (af_trimmed, af_plain):
        cmd = [
            ffmpeg_exe,
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            str(src),
            "-ac",
            "1",
            "-ar",
            "24000",
            "-af",
            af,
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
            "-map_metadata",
            "-1",
            str(dst),
        ]
        subprocess.check_call(cmd)
        dur = probe_duration(ffprobe_exe, dst)
        if dur >= 0.22:
            return dur
    return probe_duration(ffprobe_exe, dst)


def concat_to_mp3(
    ffmpeg_exe: str,
    ffprobe_exe: str | None,
    src_a: Path,
    src_b: Path,
    dst: Path,
    trim_a_end: float = 0.20,
) -> float:
    # Extract onset burst of plosive src_a and blend seamlessly into approximant src_b.
    cmd = [
        ffmpeg_exe,
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        str(src_a),
        "-i",
        str(src_b),
        "-filter_complex",
        (
            f"[0:a]aresample=24000,aformat=channel_layouts=mono,"
            f"silenceremove=start_periods=1:start_threshold=-40dB:start_silence=0.01,"
            f"atrim=0:{trim_a_end:.2f},asetpts=PTS-STARTPTS[a0];"
            f"[1:a]aresample=24000,aformat=channel_layouts=mono,"
            f"silenceremove=start_periods=1:start_threshold=-40dB:start_silence=0.01,"
            f"atrim=0:0.42,asetpts=PTS-STARTPTS[a1];"
            f"[a0][a1]acrossfade=d=0.03:c1=tri:c2=tri,"
            f"highpass=f=70,loudnorm=I=-16:TP=-1.5:LRA=11,apad=pad_dur=0.04[out]"
        ),
        "-map",
        "[out]",
        "-ac",
        "1",
        "-ar",
        "24000",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "64k",
        "-map_metadata",
        "-1",
        str(dst),
    ]
    subprocess.check_call(cmd)
    return probe_duration(ffprobe_exe, dst)


def build_audio_and_notice() -> tuple[int, list[dict[str, object]]]:
    ffmpeg_exe = find_ffmpeg()
    ffprobe_exe = find_ffprobe(ffmpeg_exe)

    with open(PHONEMES_JSON, encoding="utf-8") as f:
        phonemes = json.load(f)
    phoneme_ids = [p["id"] for p in phonemes]
    if len(phoneme_ids) != 48:
        raise RuntimeError(f"Expected 48 phonemes in {PHONEMES_JSON}, got {len(phoneme_ids)}")
    missing_map = [pid for pid in phoneme_ids if pid not in AUDIO_SOURCES]
    if missing_map:
        raise RuntimeError(f"Missing AUDIO_SOURCES entries: {missing_map}")

    needed_files: list[str] = []
    for spec in AUDIO_SOURCES.values():
        if "file" in spec:
            needed_files.append(str(spec["file"]).replace(" ", "_"))
        elif "concat" in spec:
            for item in spec["concat"]:  # type: ignore[union-attr]
                needed_files.append(str(item).replace(" ", "_"))

    print(f"Querying Wikimedia Commons metadata for {len(set(needed_files))} source clips...")
    meta = query_commons_metadata(needed_files)
    missing_remote = [f for f in sorted(set(needed_files)) if f not in meta]
    if missing_remote:
        raise RuntimeError(f"Files not found on Wikimedia Commons: {missing_remote}")

    raw_cache = CACHE_DIR / "commons_raw"
    mp3_dir = CACHE_DIR / "normalized_mp3"
    raw_cache.mkdir(parents=True, exist_ok=True)
    mp3_dir.mkdir(parents=True, exist_ok=True)

    for fname in sorted(set(needed_files)):
        dst = raw_cache / fname
        if not dst.is_file() or dst.stat().st_size < 500:
            print(f"  Downloading {fname}...")
            dst.write_bytes(http_get(meta[fname]["url"], timeout=45))
            time.sleep(0.25)

    manifest_files: list[dict[str, object]] = []
    notice_rows: list[str] = []

    for ph in phonemes:
        pid = ph["id"]
        ipa = ph["ipa_us"]
        spec = AUDIO_SOURCES[pid]
        mp3_path = mp3_dir / f"{pid}.mp3"

        if "file" in spec:
            fname = str(spec["file"]).replace(" ", "_")
            dur = normalize_to_mp3(ffmpeg_exe, ffprobe_exe, raw_cache / fname, mp3_path)
            m = meta[fname]
            source_label = m["filename"]
            author = m["author"]
            lic = m["license"]
            page_url = m["page_url"]
            note = str(spec.get("note", "Normalized mono 24 kHz MP3"))
        else:
            fa, fb = [str(x).replace(" ", "_") for x in spec["concat"]]  # type: ignore[misc]
            dur = concat_to_mp3(ffmpeg_exe, ffprobe_exe, raw_cache / fa, raw_cache / fb, mp3_path)
            ma, mb = meta[fa], meta[fb]
            source_label = f"{ma['filename']} + {mb['filename']}"
            author = f"{ma['author']}; {mb['author']}"
            lic = f"{ma['license']} / {mb['license']}"
            page_url = f"{ma['page_url']} , {mb['page_url']}"
            note = str(spec.get("note", "Derivative concatenation"))

        raw_bytes = mp3_path.read_bytes()
        if not raw_bytes or dur < 0.15 or dur > 4.0:
            raise RuntimeError(f"Clip {pid} out of bounds: {len(raw_bytes)} bytes, {dur:.2f}s")

        sha = hashlib.sha256(raw_bytes).hexdigest()
        manifest_files.append(
            {
                "id": pid,
                "file": f"{pid}.mp3",
                "bytes": len(raw_bytes),
                "duration_sec": round(dur, 3),
                "sha256": sha,
            }
        )
        notice_rows.append(
            f"| `{pid}` | `{ipa}` | `{source_label}` | {author} | {lic} | {page_url} | {note} |"
        )
        print(f"  Built {pid}.mp3 ({dur:.2f}s, {len(raw_bytes):,} bytes)")

    manifest_hash = hashlib.sha256(
        json.dumps(manifest_files, sort_keys=True).encode("utf-8")
    ).hexdigest()
    manifest = {
        "version": "1",
        "sha256": manifest_hash,
        "count": len(manifest_files),
        "files": manifest_files,
    }

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(AUDIO_ZIP_OUT, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        zf.writestr("manifest.json", json.dumps(manifest, indent=2, ensure_ascii=False))
        for item in manifest_files:
            fname = str(item["file"])
            zf.write(mp3_dir / fname, arcname=fname)

    zip_size = AUDIO_ZIP_OUT.stat().st_size
    print(f"Wrote {AUDIO_ZIP_OUT} ({zip_size:,} bytes)")
    if zip_size > MAX_ZIP_BYTES:
        raise RuntimeError(f"phoneme_audio.zip exceeds 4 MB budget: {zip_size} bytes")

    notice_text = f"""# 音标与发音离线资源授权清单（NOTICE）

本目录包含 Engez（English Studio）「音标与辨音」模块内置的离线发音数据与真人孤立音素音频归档。所有上游资源均遵循宽松开源协议或 Creative Commons 授权协议。

## 1. CMU Pronouncing Dictionary (`cmudict_core.tsv.gz`)

`cmudict_core.tsv.gz` 由 `scripts/build_phonetics_assets.py` 从官方 [cmusphinx/cmudict](https://github.com/cmusphinx/cmudict) 筛选与内置 ECDICT 高频词典交集并压缩生成（保留 `0/1/2` 重音标记）。

### BSD-2-Clause License

```text
Copyright (c) 1993-2015 Carnegie Mellon University. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice,
   this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
```

## 2. 真人孤立音素音频归档 (`phoneme_audio.zip`)

48 条音素示范音频均源自 Wikimedia Commons 公开 Creative Commons / Public Domain 真人录音，并经 `ffmpeg` 统一转码为单声道 `24 kHz / 64 kbps MP3`、高通滤波与 `-16 LUFS` 响度归一化。其中 `tr` 与 `dr` 两条教学连缀由对应的 Wikimedia `/t/ + /r/` 与 `/d/ + /r/` 真人音频衍生拼接而成。

> 完整原始音频及各文件 CC 协议细节见下表：

| ID | IPA | 原始文件名 | 作者 / 贡献者 | 协议 | 来源页面 | 备注 |
| --- | --- | --- | --- | --- | --- | --- |
{chr(10).join(notice_rows)}
"""
    NOTICE_OUT.write_text(notice_text, encoding="utf-8")
    print(f"Wrote {NOTICE_OUT}")
    return zip_size, manifest_files


def verify_assets() -> None:
    print("Verifying offline phonetics assets...")
    with open(PHONEMES_JSON, encoding="utf-8") as f:
        phonemes = json.load(f)
    assert len(phonemes) == 48, f"Expected 48 phonemes, got {len(phonemes)}"
    ids = [p["id"] for p in phonemes]
    assert len(set(ids)) == 48, "Duplicate phoneme IDs found"

    with open(PACKS_JSON, encoding="utf-8") as f:
        packs = json.load(f)
    assert len(packs) == 8, f"Expected 8 packs, got {len(packs)}"

    assert CMUDICT_OUT.is_file(), f"Missing {CMUDICT_OUT}"
    cmu_map: dict[str, list[str]] = {}
    with gzip.open(CMUDICT_OUT, "rt", encoding="utf-8") as f:
        for line in f:
            w, ph = line.rstrip("\r\n").split("\t")
            cmu_map[w] = [STRESS_RE.sub("", t) for t in ph.split()]
    assert len(cmu_map) >= MIN_CMUDICT_ENTRIES, (
        f"Expected >= {MIN_CMUDICT_ENTRIES} CMUdict entries, got {len(cmu_map)}"
    )

    ph_arpabet = {p["id"]: p["arpabet"] for p in phonemes}
    for pk in packs:
        assert len(pk["pairs"]) >= 8, f"Pack {pk['id']} has fewer than 8 pairs"
        for pr in pk["pairs"]:
            wa, wb = pr["word_a"].lower(), pr["word_b"].lower()
            pa, pb = pr["phoneme_a"], pr["phoneme_b"]
            assert wa in cmu_map and wb in cmu_map, f"Pair {wa}/{wb} missing in cmudict_core"
            sa, sb = ph_arpabet[pa], ph_arpabet[pb]
            a_ph, b_ph = cmu_map[wa], cmu_map[wb]
            # Verify strict single-substitution difference between a_ph and b_ph
            matched = False
            for i in range(len(a_ph) - len(sa) + 1):
                if a_ph[i : i + len(sa)] == sa:
                    if a_ph[:i] + sb + a_ph[i + len(sa) :] == b_ph:
                        matched = True
                        break
            assert matched, f"Pair {wa} ({a_ph}) vs {wb} ({b_ph}) is not a strict {pa}/{pb} minimal pair"

    assert AUDIO_ZIP_OUT.is_file(), f"Missing {AUDIO_ZIP_OUT}"
    zip_size = AUDIO_ZIP_OUT.stat().st_size
    assert zip_size <= MAX_ZIP_BYTES, f"phoneme_audio.zip exceeds 4 MB: {zip_size}"
    with zipfile.ZipFile(AUDIO_ZIP_OUT, "r") as zf:
        names = set(zf.namelist())
        assert "manifest.json" in names, "manifest.json missing from zip"
        for pid in ids:
            fname = f"{pid}.mp3"
            assert fname in names, f"{fname} missing from zip"
            raw = zf.read(fname)
            assert len(raw) > 500, f"{fname} is unexpectedly tiny ({len(raw)} bytes)"
        manifest = json.loads(zf.read("manifest.json").decode("utf-8"))
        assert manifest["count"] == 48, "manifest count != 48"

    assert NOTICE_OUT.is_file() and "BSD-2-Clause" in NOTICE_OUT.read_text(encoding="utf-8")

    total_dir = sum(p.stat().st_size for p in OUT_DIR.iterdir() if p.is_file())
    print(
        f"VERIFIED OK: 48 phonemes, 8 packs (all CMUdict-verified), "
        f"{len(cmu_map):,} CMUdict entries ({CMUDICT_OUT.stat().st_size:,} B), "
        f"phoneme_audio.zip ({zip_size:,} B), total assets/phonetics = {total_dir:,} B "
        f"({total_dir / (1024 * 1024):.2f} MiB)"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Build or verify Engez offline phonetics assets.")
    parser.add_argument("--verify", action="store_true", help="Only verify already-generated assets.")
    args = parser.parse_args()

    if args.verify:
        verify_assets()
        return 0

    build_cmudict()
    build_audio_and_notice()
    verify_assets()
    return 0


if __name__ == "__main__":
    sys.exit(main())
