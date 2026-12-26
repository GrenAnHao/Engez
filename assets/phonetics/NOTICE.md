# 音标与发音离线资源授权清单（NOTICE）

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
| `iy` | `/iː/` | `Close_front_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Close_front_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ih` | `/ɪ/` | `Near-close_near-front_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Near-close_near-front_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `eh` | `/e/` | `Open-mid_front_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Open-mid_front_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ae` | `/æ/` | `Near-open_front_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Near-open_front_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `aa` | `/ɑː/` | `Open_back_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Open_back_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ao_short` | `/ɑː/` | `Open_back_rounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Open_back_rounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ao` | `/ɔː/` | `Open-mid_back_rounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Open-mid_back_rounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `uh` | `/ʊ/` | `Near-close_near-back_rounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Near-close_near-back_rounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `uw` | `/uː/` | `Close_back_rounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Close_back_rounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ah` | `/ʌ/` | `Open-mid_back_unrounded_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Open-mid_back_unrounded_vowel.ogg | Normalized mono 24 kHz MP3 |
| `er` | `/ɝː/` | `En-us-er.ogg` | Dvortygirl | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:En-us-er.ogg | General American rhotic vowel /ɝː/ |
| `ax` | `/ə/` | `Mid-central_vowel.ogg` | No machine-readable author provided. Denelson83 assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Mid-central_vowel.ogg | Normalized mono 24 kHz MP3 |
| `ey` | `/eɪ/` | `En-us-A.ogg` | Wikimedia Commons contributor | Public domain | https://commons.wikimedia.org/wiki/File:En-us-A.ogg | Isolated spoken English letter 'A' (/eɪ/) |
| `ay` | `/aɪ/` | `En-us-eye.ogg` | No machine-readable author provided. Muke assumed (based on copyright claims). | Public domain | https://commons.wikimedia.org/wiki/File:En-us-eye.ogg | Isolated spoken English word 'eye' (/aɪ/) |
| `oy` | `/ɔɪ/` | `En-uk-oi.ogg` | No machine-readable author provided. Wonderfool~commonswiki assumed (based on copyright claims). | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:En-uk-oi.ogg | Isolated spoken English 'oi' (/ɔɪ/) |
| `ow` | `/oʊ/` | `En-us-O.ogg` | DroEsperanto | Public domain | https://commons.wikimedia.org/wiki/File:En-us-O.ogg | Isolated spoken English letter 'O' (/oʊ/) |
| `aw` | `/aʊ/` | `LL-Q1860_(eng)-Pvanp7-aʊ_(diphthong).wav` | Speaker: Pvanp7 Recorder: Pvanp7 | CC0 | https://commons.wikimedia.org/wiki/File:LL-Q1860_(eng)-Pvanp7-a%CA%8A_(diphthong).wav | Lingua Libre isolated /aʊ/ |
| `ir` | `/ɪr/` | `En-us-ear.ogg` | Dvortygirl | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:En-us-ear.ogg | Isolated spoken English word 'ear' (/ɪr/) |
| `er_diph` | `/er/` | `En-us-air.ogg` | Dvortygirl | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:En-us-air.ogg | Isolated spoken English word 'air' (/er/) |
| `ur` | `/ʊr/` | `LL-Q1860_(eng)-Pvanp7-ʊə_(diphthong).wav` | Speaker: Pvanp7 Recorder: Pvanp7 | CC0 | https://commons.wikimedia.org/wiki/File:LL-Q1860_(eng)-Pvanp7-%CA%8A%C9%99_(diphthong).wav | Lingua Libre isolated /ʊə/ |
| `p` | `/p/` | `Voiceless_bilabial_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_bilabial_plosive.ogg | Normalized mono 24 kHz MP3 |
| `b` | `/b/` | `Voiced_bilabial_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_bilabial_plosive.ogg | Normalized mono 24 kHz MP3 |
| `t` | `/t/` | `Voiceless_alveolar_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_alveolar_plosive.ogg | Normalized mono 24 kHz MP3 |
| `d` | `/d/` | `Voiced_alveolar_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_alveolar_plosive.ogg | Normalized mono 24 kHz MP3 |
| `k` | `/k/` | `Voiceless_velar_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_velar_plosive.ogg | Normalized mono 24 kHz MP3 |
| `g` | `/ɡ/` | `Voiced_velar_plosive.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_velar_plosive.ogg | Normalized mono 24 kHz MP3 |
| `f` | `/f/` | `Voiceless_labiodental_fricative.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_labiodental_fricative.ogg | Normalized mono 24 kHz MP3 |
| `v` | `/v/` | `Voiced_labiodental_fricative.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_labiodental_fricative.ogg | Normalized mono 24 kHz MP3 |
| `th` | `/θ/` | `Voiceless_dental_fricative.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_dental_fricative.ogg | Normalized mono 24 kHz MP3 |
| `dh` | `/ð/` | `Voiced_dental_fricative.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_dental_fricative.ogg | Normalized mono 24 kHz MP3 |
| `s` | `/s/` | `Voiceless_alveolar_sibilant.ogg` | Peter Isotalo | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_alveolar_sibilant.ogg | Normalized mono 24 kHz MP3 |
| `z` | `/z/` | `Voiced_alveolar_sibilant.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_alveolar_sibilant.ogg | Normalized mono 24 kHz MP3 |
| `sh` | `/ʃ/` | `Voiceless_palato-alveolar_sibilant.ogg` | Peter Isotalo | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_palato-alveolar_sibilant.ogg | Normalized mono 24 kHz MP3 |
| `zh` | `/ʒ/` | `Voiced_palato-alveolar_sibilant.ogg` | Peter Isotalo | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_palato-alveolar_sibilant.ogg | Normalized mono 24 kHz MP3 |
| `hh` | `/h/` | `Voiceless_glottal_fricative.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_glottal_fricative.ogg | Normalized mono 24 kHz MP3 |
| `ch` | `/tʃ/` | `Voiceless_palato-alveolar_affricate.ogg` | Peter Isotalo | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_palato-alveolar_affricate.ogg | Normalized mono 24 kHz MP3 |
| `jh` | `/dʒ/` | `Voiced_palato-alveolar_affricate.ogg` | The original uploader was Octane at English Wikipedia. | Public domain | https://commons.wikimedia.org/wiki/File:Voiced_palato-alveolar_affricate.ogg | Normalized mono 24 kHz MP3 |
| `m` | `/m/` | `Bilabial_nasal.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Bilabial_nasal.ogg | Normalized mono 24 kHz MP3 |
| `n` | `/n/` | `Alveolar_nasal.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Alveolar_nasal.ogg | Normalized mono 24 kHz MP3 |
| `ng` | `/ŋ/` | `Velar_nasal.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Velar_nasal.ogg | Normalized mono 24 kHz MP3 |
| `l` | `/l/` | `Alveolar_lateral_approximant.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Alveolar_lateral_approximant.ogg | Normalized mono 24 kHz MP3 |
| `r` | `/r/` | `Alveolar_approximant.ogg` | Erutuon | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Alveolar_approximant.ogg | Normalized mono 24 kHz MP3 |
| `w` | `/w/` | `Voiced_labio-velar_approximant.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_labio-velar_approximant.ogg | Normalized mono 24 kHz MP3 |
| `y` | `/j/` | `Palatal_approximant.ogg` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Palatal_approximant.ogg | Normalized mono 24 kHz MP3 |
| `tr` | `/tr/` | `Voiceless_alveolar_plosive.ogg + Alveolar_approximant.ogg` | Wikimedia Commons contributor; Erutuon | CC BY-SA 3.0 / CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_alveolar_plosive.ogg , https://commons.wikimedia.org/wiki/File:Alveolar_approximant.ogg | Derivative concatenation of Wikimedia CC /t/ + /r/ human recordings |
| `dr` | `/dr/` | `Voiced_alveolar_plosive.ogg + Alveolar_approximant.ogg` | Wikimedia Commons contributor; Erutuon | CC BY-SA 3.0 / CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_alveolar_plosive.ogg , https://commons.wikimedia.org/wiki/File:Alveolar_approximant.ogg | Derivative concatenation of Wikimedia CC /d/ + /r/ human recordings |
| `ts` | `/ts/` | `Voiceless_alveolar_sibilant_affricate.oga` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiceless_alveolar_sibilant_affricate.oga | Normalized mono 24 kHz MP3 |
| `dz` | `/dz/` | `Voiced_alveolar_sibilant_affricate.oga` | Wikimedia Commons contributor | CC BY-SA 3.0 | https://commons.wikimedia.org/wiki/File:Voiced_alveolar_sibilant_affricate.oga | Normalized mono 24 kHz MP3 |
