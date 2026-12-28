use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::{AudioError, Result};

pub const WAVEFORM_BIN_COUNT: usize = 96;
const YIN_FRAME_MS: f32 = 32.0;
const YIN_HOP_MS: f32 = 10.0;
const YIN_F0_MIN_HZ: f32 = 75.0;
const YIN_F0_MAX_HZ: f32 = 500.0;
const YIN_THRESHOLD: f32 = 0.15;
const YIN_FALLBACK_MAX: f32 = 0.35;
const COMPARE_RESAMPLE_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PitchPoint {
    pub time_ratio: f32,
    pub hz: Option<f32>,
    pub semitone_rel: Option<f32>,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioAnalysis {
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub waveform_bins: Vec<f32>,
    pub pitch_contour: Vec<PitchPoint>,
    pub median_f0_hz: Option<f32>,
    pub voiced_ratio: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContourComparison {
    pub score: Option<u8>,
    pub duration_ratio: f32,
    pub hint_zh: String,
}

/// Decodes a local WAV (pure-Rust fast path) or MP3 (via pure-Rust `symphonia`) audio file
/// into mono `f32` samples in `[-1.0, 1.0]`, optionally sliced to `[start_ms, end_ms]`.
pub fn decode_audio_mono(path: &Path, bounds_ms: Option<(u64, u64)>) -> Result<DecodedAudio> {
    if !path.is_file() {
        return Err(AudioError::FileNotFound(path.to_path_buf()));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut decoded = if ext == "wav" {
        let bytes = std::fs::read(path)?;
        match decode_pcm_wav(&bytes) {
            Ok(d) => d,
            Err(_) => decode_with_symphonia(path, &ext)?,
        }
    } else if ext == "mp3" || ext == "wave" {
        decode_with_symphonia(path, &ext)?
    } else {
        return Err(AudioError::AnalysisUnsupported(format!(
            "暂不支持分析 .{ext} 格式（支持 WAV / MP3）"
        )));
    };

    if decoded.sample_rate == 0 || decoded.samples.is_empty() {
        return Err(AudioError::AnalysisFailed(
            "音频文件为空或缺少有效采样".to_owned(),
        ));
    }

    if let Some((start_ms, end_ms)) = bounds_ms {
        let (lo, hi) = if start_ms <= end_ms {
            (start_ms, end_ms)
        } else {
            (end_ms, start_ms)
        };
        let sr = decoded.sample_rate as u64;
        let start_idx = ((lo.saturating_mul(sr)) / 1000) as usize;
        let end_idx = ((hi.saturating_mul(sr)) / 1000) as usize;
        let s = start_idx.min(decoded.samples.len());
        let e = end_idx.min(decoded.samples.len());
        if e > s {
            decoded.samples = decoded.samples[s..e].to_vec();
        } else {
            return Err(AudioError::AnalysisFailed(
                "指定的音频片段区间为空".to_owned(),
            ));
        }
    }

    decoded.duration_ms =
        ((decoded.samples.len() as u64).saturating_mul(1000)) / (decoded.sample_rate as u64).max(1);
    Ok(decoded)
}

fn decode_pcm_wav(bytes: &[u8]) -> Result<DecodedAudio> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::AnalysisFailed("无效的 RIFF/WAVE 头".to_owned()));
    }
    let mut offset = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        offset += 8;
        let chunk_end = offset.saturating_add(chunk_size).min(bytes.len());
        let payload = &bytes[offset..chunk_end];

        if chunk_id == b"fmt " && payload.len() >= 16 {
            audio_format = u16::from_le_bytes([payload[0], payload[1]]);
            channels = u16::from_le_bytes([payload[2], payload[3]]);
            sample_rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
            bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(payload);
        }

        // RIFF chunks are padded to even byte boundaries.
        offset = chunk_end + (chunk_size & 1);
    }

    let data =
        data_slice.ok_or_else(|| AudioError::AnalysisFailed("WAV 缺少 data 块".to_owned()))?;
    if channels == 0 || sample_rate == 0 || bits_per_sample == 0 {
        return Err(AudioError::AnalysisFailed("WAV fmt 参数无效".to_owned()));
    }
    if audio_format != 1 && audio_format != 3 {
        return Err(AudioError::AnalysisUnsupported(format!(
            "不支持的 WAV 编码格式 tag={audio_format}"
        )));
    }

    let bps = (bits_per_sample / 8) as usize;
    let frame_bytes = bps.saturating_mul(channels as usize);
    if bps == 0 || frame_bytes == 0 {
        return Err(AudioError::AnalysisFailed("WAV 位深无效".to_owned()));
    }

    let frame_count = data.len() / frame_bytes;
    let mut mono = Vec::with_capacity(frame_count);
    let ch_f = channels as f32;

    for f in 0..frame_count {
        let base = f * frame_bytes;
        let mut sum = 0.0f32;
        for c in 0..channels as usize {
            let s = &data[base + c * bps..base + (c + 1) * bps];
            let v = match (audio_format, bits_per_sample) {
                (1, 8) => (s[0] as f32 - 128.0) / 128.0,
                (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (1, 24) => {
                    let sign = if s[2] & 0x80 != 0 { 0xFF } else { 0x00 };
                    let raw = i32::from_le_bytes([s[0], s[1], s[2], sign]);
                    raw as f32 / 8_388_608.0
                }
                (1, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                _ => {
                    return Err(AudioError::AnalysisUnsupported(format!(
                        "不支持的 WAV 位深 format={audio_format} bits={bits_per_sample}"
                    )));
                }
            };
            sum += if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        mono.push(sum / ch_f);
    }

    let duration_ms = ((mono.len() as u64).saturating_mul(1000)) / (sample_rate as u64).max(1);
    Ok(DecodedAudio {
        sample_rate,
        samples: mono,
        duration_ms,
    })
}

fn decode_with_symphonia(path: &Path, ext: &str) -> Result<DecodedAudio> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioError::AnalysisUnsupported(format!("无法解析音频容器：{e}")))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::AnalysisFailed("未找到有效音频轨".to_owned()))?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let mut sample_rate = codec_params.sample_rate.unwrap_or(0);

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::AnalysisUnsupported(format!("无法创建解码器：{e}")))?;

    let mut mono = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref io_err))
                if io_err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(AudioError::AnalysisFailed(format!("读取音频包失败：{e}"))),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if sample_rate == 0 {
                    sample_rate = spec.rate;
                }
                let channels = spec.channels.count().max(1);
                let cap = decoded.capacity() as u64;
                let buf = match sample_buf.as_mut() {
                    Some(existing) if existing.capacity() >= decoded.frames() * channels => {
                        existing
                    }
                    _ => {
                        sample_buf = Some(SampleBuffer::<f32>::new(cap, spec));
                        sample_buf.as_mut().expect("just assigned")
                    }
                };
                buf.copy_interleaved_ref(decoded);
                let interleaved = buf.samples();
                for frame in interleaved.chunks(channels) {
                    let sum: f32 = frame
                        .iter()
                        .map(|&v| {
                            if v.is_finite() {
                                v.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            }
                        })
                        .sum();
                    mono.push(sum / channels as f32);
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(AudioError::AnalysisFailed(format!("解码失败：{e}"))),
        }
    }

    if sample_rate == 0 {
        sample_rate = 24_000;
    }
    let duration_ms = ((mono.len() as u64).saturating_mul(1000)) / (sample_rate as u64).max(1);
    Ok(DecodedAudio {
        sample_rate,
        samples: mono,
        duration_ms,
    })
}

/// Decodes and runs full waveform + YIN F0 analysis on an audio file.
pub fn analyze_audio_file(path: &Path, bounds_ms: Option<(u64, u64)>) -> Result<AudioAnalysis> {
    let decoded = decode_audio_mono(path, bounds_ms)?;
    Ok(analyze_samples(&decoded.samples, decoded.sample_rate))
}

/// Computes normalized 96-bin waveform envelope and speaker-normalized YIN F0 pitch contour.
pub fn analyze_samples(samples: &[f32], sample_rate: u32) -> AudioAnalysis {
    let sr = sample_rate.max(1);
    if samples.is_empty() {
        return AudioAnalysis {
            duration_ms: 0,
            sample_rate: sr,
            waveform_bins: vec![0.0; WAVEFORM_BIN_COUNT],
            pitch_contour: Vec::new(),
            median_f0_hz: None,
            voiced_ratio: 0.0,
        };
    }

    let trimmed = trim_silence(samples, sr);
    let duration_ms = ((trimmed.len() as u64).saturating_mul(1000)) / sr as u64;
    let waveform_bins = compute_waveform_bins(trimmed, WAVEFORM_BIN_COUNT);

    // Box-filter decimate high sample-rate recordings (e.g. 44.1 / 48 kHz) toward ~16 kHz for
    // YIN pitch estimation: cuts CPU cost by ~9x with light anti-aliasing while preserving full-rate
    // waveform bins and reported `sample_rate`.
    let (yin_samples, eff_sr): (std::borrow::Cow<'_, [f32]>, f32) = if sr > 20_000 {
        let factor = ((sr as f32 / 16_000.0).round() as usize).max(1);
        if factor > 1 {
            let decimated: Vec<f32> = trimmed
                .chunks(factor)
                .map(|chunk| chunk.iter().copied().sum::<f32>() / chunk.len().max(1) as f32)
                .collect();
            (
                std::borrow::Cow::Owned(decimated),
                sr as f32 / factor as f32,
            )
        } else {
            (std::borrow::Cow::Borrowed(trimmed), sr as f32)
        }
    } else {
        (std::borrow::Cow::Borrowed(trimmed), sr as f32)
    };
    let yin_buf = yin_samples.as_ref();

    let frame_len = ((eff_sr * YIN_FRAME_MS) / 1000.0).round() as usize;
    let hop_len = ((eff_sr * YIN_HOP_MS) / 1000.0).round() as usize;
    let frame_len = frame_len.max(64);
    let hop_len = hop_len.max(16);
    let tau_min = ((eff_sr / YIN_F0_MAX_HZ).floor() as usize).max(2);
    let tau_max = ((eff_sr / YIN_F0_MIN_HZ).ceil() as usize).min(frame_len.saturating_sub(2) / 2);

    if yin_buf.len() < frame_len || tau_max <= tau_min {
        return AudioAnalysis {
            duration_ms,
            sample_rate: sr,
            waveform_bins,
            pitch_contour: Vec::new(),
            median_f0_hz: None,
            voiced_ratio: 0.0,
        };
    }

    let max_start = yin_buf.len() - frame_len;
    let total_steps = max_start / hop_len + 1;

    // 95th-percentile RMS gate so a single click transient (e.g. mouse click when stopping) never
    // raises the floor enough to discard quieter voiced speech frames.
    let mut frame_rms_vals = Vec::with_capacity(total_steps);
    for step in 0..total_steps {
        let start = step * hop_len;
        frame_rms_vals.push(frame_rms(&yin_buf[start..start + frame_len]));
    }
    let mut sorted_rms = frame_rms_vals.clone();
    sorted_rms.sort_by(|a, b| a.total_cmp(b));
    let p95_rms = if sorted_rms.is_empty() {
        0.0
    } else {
        sorted_rms[((sorted_rms.len() - 1) * 95) / 100]
    };
    let energy_gate = (p95_rms * 0.10).max(0.005);

    let mut raw_hz: Vec<Option<f32>> = Vec::with_capacity(total_steps);
    let mut confidences: Vec<f32> = Vec::with_capacity(total_steps);
    let mut ratios: Vec<f32> = Vec::with_capacity(total_steps);

    let mut diff = vec![0.0f32; tau_max + 2];
    let mut cmndf = vec![0.0f32; tau_max + 2];

    for (step, &rms) in frame_rms_vals.iter().enumerate() {
        let start = step * hop_len;
        let frame = &yin_buf[start..start + frame_len];
        let time_ratio = if total_steps > 1 {
            step as f32 / (total_steps - 1) as f32
        } else {
            0.0
        };
        ratios.push(time_ratio);

        if rms < energy_gate {
            raw_hz.push(None);
            confidences.push(0.0);
            continue;
        }

        let (hz_opt, conf) =
            yin_estimate_frame(frame, eff_sr, tau_min, tau_max, &mut diff, &mut cmndf);
        raw_hz.push(hz_opt);
        confidences.push(conf);
    }

    // 3-point median filter across neighboring voiced frames to suppress octave jumps.
    let mut smoothed_hz = raw_hz.clone();
    for i in 1..raw_hz.len().saturating_sub(1) {
        if let (Some(a), Some(b), Some(c)) = (raw_hz[i - 1], raw_hz[i], raw_hz[i + 1]) {
            let mut tri = [a, b, c];
            tri.sort_by(|x, y| x.total_cmp(y));
            smoothed_hz[i] = Some(tri[1]);
        }
    }

    let mut voiced_vals: Vec<f32> = smoothed_hz
        .iter()
        .filter_map(|v| *v)
        .filter(|v| v.is_finite() && *v >= YIN_F0_MIN_HZ * 0.9 && *v <= YIN_F0_MAX_HZ * 1.1)
        .collect();
    voiced_vals.sort_by(|a, b| a.total_cmp(b));

    let median_f0_hz = if voiced_vals.is_empty() {
        None
    } else {
        let mid = voiced_vals.len() / 2;
        if voiced_vals.len() % 2 == 1 {
            Some(voiced_vals[mid])
        } else {
            Some((voiced_vals[mid - 1] + voiced_vals[mid]) * 0.5)
        }
    };

    let mut voiced_count = 0usize;
    let mut pitch_contour = Vec::with_capacity(smoothed_hz.len());
    for ((ratio, hz_opt), conf) in ratios.into_iter().zip(smoothed_hz).zip(confidences) {
        let (hz, semitone_rel) = match (hz_opt, median_f0_hz) {
            (Some(f0), Some(med)) if med > 0.0 && f0.is_finite() => {
                let st = 12.0 * (f0 / med).log2();
                if st.is_finite() {
                    voiced_count += 1;
                    (Some(f0), Some(st.clamp(-12.0, 12.0)))
                } else {
                    (None, None)
                }
            }
            _ => (None, None),
        };
        pitch_contour.push(PitchPoint {
            time_ratio: ratio,
            hz,
            semitone_rel,
            confidence: if hz.is_some() { conf } else { 0.0 },
        });
    }

    let voiced_ratio = if pitch_contour.is_empty() {
        0.0
    } else {
        (voiced_count as f32 / pitch_contour.len() as f32).clamp(0.0, 1.0)
    };

    AudioAnalysis {
        duration_ms,
        sample_rate: sr,
        waveform_bins,
        pitch_contour,
        median_f0_hz,
        voiced_ratio,
    }
}

fn trim_silence(samples: &[f32], sr: u32) -> &[f32] {
    let chunk = ((sr as f32 * 0.01) as usize).max(16);
    let mut peak_rms = 0.0f32;
    for c in samples.chunks(chunk) {
        let r = frame_rms(c);
        if r > peak_rms {
            peak_rms = r;
        }
    }
    if peak_rms < 0.005 {
        return samples;
    }
    let thresh = (peak_rms * 0.04).max(0.003);
    let first = samples
        .chunks(chunk)
        .position(|c| frame_rms(c) >= thresh)
        .unwrap_or(0);
    let last = samples
        .chunks(chunk)
        .rposition(|c| frame_rms(c) >= thresh)
        .unwrap_or(samples.len() / chunk);
    let pad = ((sr as f32 * 0.04) as usize).max(1);
    let start = (first * chunk).saturating_sub(pad);
    let end = (((last + 1) * chunk).saturating_add(pad)).min(samples.len());
    if end > start {
        &samples[start..end]
    } else {
        samples
    }
}

fn compute_waveform_bins(samples: &[f32], bins: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; bins];
    if samples.is_empty() || bins == 0 {
        return out;
    }
    let mut max_val = 0.0f32;
    for (i, slot) in out.iter_mut().enumerate() {
        let start = (i * samples.len()) / bins;
        let end = (((i + 1) * samples.len()) / bins)
            .max(start + 1)
            .min(samples.len());
        let slice = &samples[start..end];
        let mut sq = 0.0f32;
        let mut peak = 0.0f32;
        for &s in slice {
            let v = if s.is_finite() { s } else { 0.0 };
            sq += v * v;
            let a = v.abs();
            if a > peak {
                peak = a;
            }
        }
        let rms = (sq / slice.len().max(1) as f32).sqrt();
        let blended = rms * 0.65 + peak * 0.35;
        *slot = blended;
        if blended > max_val {
            max_val = blended;
        }
    }
    if max_val > 1e-6 {
        for slot in &mut out {
            *slot = (*slot / max_val).clamp(0.0, 1.0);
        }
    }
    out
}

fn frame_rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for &s in frame {
        let v = if s.is_finite() { s } else { 0.0 };
        sum += v * v;
    }
    (sum / frame.len() as f32).sqrt()
}

fn yin_estimate_frame(
    frame: &[f32],
    sr: f32,
    tau_min: usize,
    tau_max: usize,
    diff: &mut [f32],
    cmndf: &mut [f32],
) -> (Option<f32>, f32) {
    let window = frame.len() - tau_max - 1;
    if window < 8 {
        return (None, 0.0);
    }
    diff[0] = 0.0;
    for tau in 1..=tau_max {
        let mut sum = 0.0f32;
        for i in 0..window {
            let d = frame[i] - frame[i + tau];
            sum += d * d;
        }
        diff[tau] = sum;
    }

    cmndf[0] = 1.0;
    let mut running = 0.0f32;
    for tau in 1..=tau_max {
        running += diff[tau];
        cmndf[tau] = if running > 1e-12 {
            diff[tau] * (tau as f32) / running
        } else {
            1.0
        };
    }

    // First local minimum below YIN_THRESHOLD.
    let mut best_tau: Option<usize> = None;
    let mut tau = tau_min;
    while tau < tau_max {
        if cmndf[tau] < YIN_THRESHOLD {
            while tau + 1 < tau_max && cmndf[tau + 1] < cmndf[tau] {
                tau += 1;
            }
            best_tau = Some(tau);
            break;
        }
        tau += 1;
    }

    if best_tau.is_none() {
        let mut min_val = f32::MAX;
        let mut min_idx = tau_min;
        for (i, &val) in cmndf.iter().enumerate().take(tau_max).skip(tau_min) {
            if val < min_val {
                min_val = val;
                min_idx = i;
            }
        }
        if min_val < YIN_FALLBACK_MAX {
            best_tau = Some(min_idx);
        }
    }

    let Some(t) = best_tau else {
        return (None, 0.0);
    };
    let conf = (1.0 - cmndf[t]).clamp(0.0, 1.0);

    // Parabolic interpolation around t for sub-sample frequency precision.
    let tau_interp = if t > 1 && t < tau_max {
        let s0 = cmndf[t - 1];
        let s1 = cmndf[t];
        let s2 = cmndf[t + 1];
        let denom = 2.0 * (2.0 * s1 - s2 - s0);
        if denom.abs() > 1e-6 {
            let delta = (s2 - s0) / denom;
            (t as f32 + delta.clamp(-0.5, 0.5)).max(1.0)
        } else {
            t as f32
        }
    } else {
        t as f32
    };

    let hz = sr / tau_interp;
    if hz.is_finite() && (YIN_F0_MIN_HZ * 0.9..=YIN_F0_MAX_HZ * 1.1).contains(&hz) {
        (Some(hz), conf)
    } else {
        (None, 0.0)
    }
}

/// Compares reference and learner contours in speaker-median semitone space,
/// removing pitch-register differences (e.g. male vs female / octave shifts).
pub fn compare_contours(reference: &AudioAnalysis, learner: &AudioAnalysis) -> ContourComparison {
    let duration_ratio = if reference.duration_ms > 0 {
        learner.duration_ms as f32 / reference.duration_ms as f32
    } else {
        1.0
    };

    let ref_bins = resample_semitones(&reference.pitch_contour, COMPARE_RESAMPLE_LEN);
    let usr_bins = resample_semitones(&learner.pitch_contour, COMPARE_RESAMPLE_LEN);

    let mut pairs: Vec<(f32, f32)> = Vec::new();
    let mut end_ref: Vec<f32> = Vec::new();
    let mut end_usr: Vec<f32> = Vec::new();
    let tail_start = (COMPARE_RESAMPLE_LEN * 4) / 5;

    for (i, (r, u)) in ref_bins.iter().zip(usr_bins.iter()).enumerate() {
        if let (Some(rv), Some(uv)) = (*r, *u) {
            pairs.push((rv, uv));
            if i >= tail_start {
                end_ref.push(rv);
                end_usr.push(uv);
            }
        }
    }

    if pairs.len() < 6 {
        return ContourComparison {
            score: None,
            duration_ratio,
            hint_zh: "有效发声片段较短，建议靠近麦克风完整跟读后再对比".to_owned(),
        };
    }

    let n = pairs.len() as f32;
    let mean_r: f32 = pairs.iter().map(|(r, _)| r).sum::<f32>() / n;
    let mean_u: f32 = pairs.iter().map(|(_, u)| u).sum::<f32>() / n;
    let mut cov = 0.0f32;
    let mut var_r = 0.0f32;
    let mut var_u = 0.0f32;
    let mut mae = 0.0f32;
    for &(r, u) in &pairs {
        let dr = r - mean_r;
        let du = u - mean_u;
        cov += dr * du;
        var_r += dr * dr;
        var_u += du * du;
        mae += (r - u).abs();
    }
    mae /= n;

    let corr_term = if var_r > 1e-4 && var_u > 1e-4 {
        let r = (cov / (var_r.sqrt() * var_u.sqrt())).clamp(-1.0, 1.0);
        (r + 1.0) * 0.5
    } else {
        // Nearly flat pitch on one side: fall back to L1 closeness.
        (1.0 - (mae / 6.0)).clamp(0.0, 1.0)
    };
    let mae_term = (1.0 - (mae / 6.0)).clamp(0.0, 1.0);
    let score = ((0.6 * corr_term + 0.4 * mae_term) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8;

    let end_hint = if end_ref.len() >= 2 && end_usr.len() >= 2 {
        let dr = end_ref.last().copied().unwrap_or(0.0) - end_ref[0];
        let du = end_usr.last().copied().unwrap_or(0.0) - end_usr[0];
        if dr > 1.2 && du < 0.2 {
            Some("句尾略平，示范此处有明显上扬")
        } else if dr < -1.2 && du > 0.2 {
            Some("句尾略扬，示范此处收尾下降更自然")
        } else {
            None
        }
    } else {
        None
    };

    let mut notes = Vec::new();
    if score >= 80 {
        notes.push("语调起伏与示范很接近");
    } else if score >= 60 {
        notes.push("整体起伏不错，可再贴合重读高低");
    } else {
        notes.push("语调起伏差异较大，建议放慢到 0.75× 先模仿走势");
    }
    if let Some(eh) = end_hint {
        notes.push(eh);
    }
    if duration_ratio > 1.35 {
        notes.push("语速偏慢，可尝试更连贯地收尾");
    } else if duration_ratio < 0.72 {
        notes.push("语速偏快，注意把重读音节拉饱满");
    }

    ContourComparison {
        score: Some(score),
        duration_ratio,
        hint_zh: notes.join(" · "),
    }
}

fn resample_semitones(points: &[PitchPoint], out_len: usize) -> Vec<Option<f32>> {
    let mut out = vec![None; out_len];
    if points.is_empty() || out_len == 0 {
        return out;
    }
    let mut counts = vec![0usize; out_len];
    let mut sums = vec![0.0f32; out_len];
    for p in points {
        if let Some(st) = p.semitone_rel
            && st.is_finite()
        {
            let idx = ((p.time_ratio.clamp(0.0, 1.0)) * (out_len - 1) as f32).round() as usize;
            let i = idx.min(out_len - 1);
            sums[i] += st;
            counts[i] += 1;
        }
    }
    for i in 0..out_len {
        if counts[i] > 0 {
            out[i] = Some(sums[i] / counts[i] as f32);
        }
    }

    // Bridge tiny unvoiced gaps (<= 3 bins) linearly for smooth contour comparison.
    let mut i = 0usize;
    while i < out_len {
        if out[i].is_some() {
            i += 1;
            continue;
        }
        let gap_start = i;
        while i < out_len && out[i].is_none() {
            i += 1;
        }
        let gap_len = i - gap_start;
        if gap_len <= 3
            && gap_start > 0
            && i < out_len
            && let (Some(a), Some(b)) = (out[gap_start - 1], out[i])
        {
            for (k, slot) in out.iter_mut().enumerate().take(i).skip(gap_start) {
                let t = (k - gap_start + 1) as f32 / (gap_len + 1) as f32;
                *slot = Some(a + (b - a) * t);
            }
        }
    }
    out
}
