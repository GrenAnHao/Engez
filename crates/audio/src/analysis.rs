use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, CodecParameters, Decoder, DecoderOptions};
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use crate::{AudioError, Result};

pub const WAVEFORM_BIN_COUNT: usize = 96;
/// Upper bound on stored `AudioAnalysis::pitch_contour` points (covers <= 12 s at full 10 ms YIN
/// hop resolution without dropping a single frame, while capping multi-minute recordings so UI
/// rendering and memory stay bounded).
pub const MAX_PITCH_CONTOUR_POINTS: usize = 1_200;
const SYMPHONIA_SEEK_WARMUP_MS: u64 = 100;
const MAX_PREALLOC_SAMPLES: usize = 16_000 * 600;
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

fn normalize_bounds_ms(bounds_ms: Option<(u64, u64)>) -> Option<(u64, u64)> {
    bounds_ms.map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
}

fn ms_to_frame(ms: u64, sample_rate: u32) -> u64 {
    ((u128::from(ms) * u128::from(sample_rate)) / 1000) as u64
}

fn ts_to_frame(ts: u64, time_base: Option<TimeBase>, sample_rate: u32) -> u64 {
    match time_base {
        Some(tb) if tb.numer == 1 && tb.denom == sample_rate => ts,
        Some(tb) if sample_rate > 0 => {
            let t = tb.calc_time(ts);
            let secs = (t.seconds as f64) + t.frac;
            if secs.is_finite() && secs >= 0.0 {
                (secs * sample_rate as f64).round() as u64
            } else {
                0
            }
        }
        _ => ts,
    }
}

enum WavFastError {
    /// Definite semantic error (e.g. empty audio or out-of-range slice) that does not warrant
    /// falling back to a full symphonia decode.
    Definite(AudioError),
    /// Container/codec detail unsupported by the fast PCM reader; let symphonia try.
    Fallback,
}

/// Decodes a local WAV (seek-bounded pure-Rust fast path) or MP3 (seek-bounded pure-Rust
/// `symphonia`) audio file into mono `f32` samples in `[-1.0, 1.0]`, reading/decoding only the
/// requested `[start_ms, end_ms]` window when `bounds_ms` is supplied.
pub fn decode_audio_mono(path: &Path, bounds_ms: Option<(u64, u64)>) -> Result<DecodedAudio> {
    if !path.is_file() {
        return Err(AudioError::FileNotFound(path.to_path_buf()));
    }

    let bounds = normalize_bounds_ms(bounds_ms);
    if let Some((lo, hi)) = bounds
        && lo == hi
    {
        return Err(AudioError::AnalysisFailed(
            "指定的音频片段区间为空".to_owned(),
        ));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let decoded = if ext == "wav" {
        match decode_pcm_wav_file(path, bounds) {
            Ok(d) => d,
            Err(WavFastError::Definite(err)) => return Err(err),
            Err(WavFastError::Fallback) => decode_with_symphonia(path, &ext, bounds)?,
        }
    } else if ext == "mp3" || ext == "wave" {
        decode_with_symphonia(path, &ext, bounds)?
    } else {
        return Err(AudioError::AnalysisUnsupported(format!(
            "暂不支持分析 .{ext} 格式（支持 WAV / MP3）"
        )));
    };

    if decoded.sample_rate == 0 || decoded.samples.is_empty() {
        return Err(AudioError::AnalysisFailed(if bounds.is_some() {
            "指定的音频片段区间为空".to_owned()
        } else {
            "音频文件为空或缺少有效采样".to_owned()
        }));
    }

    Ok(decoded)
}

fn decode_pcm_wav_file(
    path: &Path,
    bounds_ms: Option<(u64, u64)>,
) -> std::result::Result<DecodedAudio, WavFastError> {
    let mut file = File::open(path).map_err(|e| WavFastError::Definite(AudioError::Io(e)))?;
    let file_len = file
        .metadata()
        .map_err(|e| WavFastError::Definite(AudioError::Io(e)))?
        .len();
    if file_len < 44 {
        return Err(WavFastError::Fallback);
    }

    let mut riff_hdr = [0u8; 12];
    file.read_exact(&mut riff_hdr)
        .map_err(|_| WavFastError::Fallback)?;
    if &riff_hdr[0..4] != b"RIFF" || &riff_hdr[8..12] != b"WAVE" {
        return Err(WavFastError::Fallback);
    }

    let mut offset = 12u64;
    let mut fmt_found = false;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_range: Option<(u64, u64)> = None;

    while offset.saturating_add(8) <= file_len {
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| WavFastError::Fallback)?;
        let mut ch_hdr = [0u8; 8];
        file.read_exact(&mut ch_hdr)
            .map_err(|_| WavFastError::Fallback)?;
        let chunk_id = &ch_hdr[0..4];
        let chunk_size = u32::from_le_bytes([ch_hdr[4], ch_hdr[5], ch_hdr[6], ch_hdr[7]]) as u64;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(chunk_size).min(file_len);
        let payload_len = payload_end.saturating_sub(payload_start);

        if chunk_id == b"fmt " && payload_len >= 16 {
            let mut fmt_buf = [0u8; 16];
            file.read_exact(&mut fmt_buf)
                .map_err(|_| WavFastError::Fallback)?;
            audio_format = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            fmt_found = true;
        } else if chunk_id == b"data" {
            data_range = Some((payload_start, payload_len));
        }

        if fmt_found && data_range.is_some() {
            break;
        }

        // RIFF chunks are padded to even byte boundaries.
        let next_offset = payload_end.saturating_add(chunk_size & 1);
        if next_offset <= offset {
            break;
        }
        offset = next_offset;
    }

    let Some((data_start, data_len)) = data_range else {
        return Err(WavFastError::Fallback);
    };
    if !fmt_found || channels == 0 || sample_rate == 0 {
        return Err(WavFastError::Fallback);
    }
    if !matches!(
        (audio_format, bits_per_sample),
        (1, 8) | (1, 16) | (1, 24) | (1, 32) | (3, 32)
    ) {
        return Err(WavFastError::Fallback);
    }

    let bps = (bits_per_sample / 8) as usize;
    let frame_bytes = bps.saturating_mul(channels as usize);
    if bps == 0 || frame_bytes == 0 {
        return Err(WavFastError::Fallback);
    }

    let total_frames = data_len / frame_bytes as u64;
    if total_frames == 0 {
        return Err(WavFastError::Definite(AudioError::AnalysisFailed(
            "音频文件为空或缺少有效采样".to_owned(),
        )));
    }

    let (start_frame, end_frame) = match bounds_ms {
        Some((lo_ms, hi_ms)) => {
            let s = ms_to_frame(lo_ms, sample_rate).min(total_frames);
            let e = ms_to_frame(hi_ms, sample_rate).min(total_frames);
            if e <= s {
                return Err(WavFastError::Definite(AudioError::AnalysisFailed(
                    "指定的音频片段区间为空".to_owned(),
                )));
            }
            (s, e)
        }
        None => (0, total_frames),
    };

    let frames_to_read = (end_frame - start_frame) as usize;
    let byte_offset = data_start.saturating_add(start_frame.saturating_mul(frame_bytes as u64));
    file.seek(SeekFrom::Start(byte_offset))
        .map_err(|e| WavFastError::Definite(AudioError::Io(e)))?;

    let mut mono = Vec::with_capacity(frames_to_read.min(MAX_PREALLOC_SAMPLES));
    let chunk_frames = (65_536 / frame_bytes).max(1).min(frames_to_read.max(1));
    let mut raw = vec![0u8; chunk_frames * frame_bytes];
    let ch_f = channels as f32;
    let mut remaining_frames = frames_to_read;

    while remaining_frames > 0 {
        let want_frames = remaining_frames.min(chunk_frames);
        let want_bytes = want_frames * frame_bytes;
        let mut filled = 0usize;
        while filled < want_bytes {
            let n = file
                .read(&mut raw[filled..want_bytes])
                .map_err(|e| WavFastError::Definite(AudioError::Io(e)))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let read_frames = filled / frame_bytes;
        if read_frames == 0 {
            break;
        }
        for f in 0..read_frames {
            let base = f * frame_bytes;
            let mut sum = 0.0f32;
            for c in 0..channels as usize {
                let s = &raw[base + c * bps..base + (c + 1) * bps];
                let v = match (audio_format, bits_per_sample) {
                    (1, 8) => (s[0] as f32 - 128.0) / 128.0,
                    (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                    (1, 24) => {
                        let sign = if s[2] & 0x80 != 0 { 0xFF } else { 0x00 };
                        let raw_i32 = i32::from_le_bytes([s[0], s[1], s[2], sign]);
                        raw_i32 as f32 / 8_388_608.0
                    }
                    (1, 32) => {
                        i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0
                    }
                    (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                    _ => unreachable!("validated above"),
                };
                sum += if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
            mono.push(sum / ch_f);
        }
        remaining_frames -= read_frames;
        if filled < want_bytes {
            break;
        }
    }

    let duration_ms = ((mono.len() as u64).saturating_mul(1000)) / (sample_rate as u64).max(1);
    Ok(DecodedAudio {
        sample_rate,
        samples: mono,
        duration_ms,
    })
}

struct SymphoniaStream {
    format: Box<dyn FormatReader>,
    track_id: u32,
    codec_params: CodecParameters,
    decoder: Box<dyn Decoder>,
}

fn open_symphonia_stream(path: &Path, ext: &str) -> Result<SymphoniaStream> {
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
    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::AnalysisFailed("未找到有效音频轨".to_owned()))?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::AnalysisUnsupported(format!("无法创建解码器：{e}")))?;
    Ok(SymphoniaStream {
        format,
        track_id,
        codec_params,
        decoder,
    })
}

fn decode_with_symphonia(
    path: &Path,
    ext: &str,
    bounds_ms: Option<(u64, u64)>,
) -> Result<DecodedAudio> {
    let mut stream = open_symphonia_stream(path, ext)?;
    let mut sample_rate = stream.codec_params.sample_rate.unwrap_or(0);
    let mut time_base = stream.codec_params.time_base;
    let mut cur_frame = 0u64;

    if let Some((lo_ms, _)) = bounds_ms
        && lo_ms > SYMPHONIA_SEEK_WARMUP_MS
        && sample_rate > 0
    {
        // Seek a few MPEG frames (~100 ms) before `lo_ms` so the MP3 bit reservoir and IMDCT
        // overlap-add synthesis filterbank warm up cleanly before we start keeping samples.
        let seek_ms = lo_ms - SYMPHONIA_SEEK_WARMUP_MS;
        let target_time = Time::new(seek_ms / 1000, (seek_ms % 1000) as f64 / 1000.0);
        match stream.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: target_time,
                track_id: Some(stream.track_id),
            },
        ) {
            Ok(seeked) => {
                stream.decoder.reset();
                cur_frame = ts_to_frame(seeked.actual_ts, time_base, sample_rate);
            }
            Err(SymphoniaError::SeekError(SeekErrorKind::OutOfRange)) => {
                return Err(AudioError::AnalysisFailed(
                    "指定的音频片段区间为空".to_owned(),
                ));
            }
            Err(SymphoniaError::IoError(ref io_err))
                if io_err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return Err(AudioError::AnalysisFailed(
                    "指定的音频片段区间为空".to_owned(),
                ));
            }
            Err(_) => {
                // Reopen from byte 0 when seeking isn't supported so stream position stays clean;
                // the loop below still discards frames before `lo_ms` and stops at `hi_ms`.
                stream = open_symphonia_stream(path, ext)?;
                sample_rate = stream.codec_params.sample_rate.unwrap_or(0);
                time_base = stream.codec_params.time_base;
                cur_frame = 0;
            }
        }
    }
    let SymphoniaStream {
        mut format,
        track_id,
        mut decoder,
        ..
    } = stream;

    let mut frame_bounds = bounds_ms.and_then(|(lo_ms, hi_ms)| {
        if sample_rate > 0 {
            Some((
                ms_to_frame(lo_ms, sample_rate),
                ms_to_frame(hi_ms, sample_rate),
            ))
        } else {
            None
        }
    });
    if let Some((start_f, end_f)) = frame_bounds
        && end_f <= start_f
    {
        return Err(AudioError::AnalysisFailed(
            "指定的音频片段区间为空".to_owned(),
        ));
    }

    let prealloc = frame_bounds
        .map(|(s, e)| (e.saturating_sub(s) as usize).min(MAX_PREALLOC_SAMPLES))
        .unwrap_or(0);
    let mut mono = Vec::with_capacity(prealloc);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        if let Some((_, end_f)) = frame_bounds
            && cur_frame >= end_f
        {
            break;
        }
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
                    if let Some((lo_ms, hi_ms)) = bounds_ms {
                        let s = ms_to_frame(lo_ms, sample_rate);
                        let e = ms_to_frame(hi_ms, sample_rate);
                        if e <= s {
                            return Err(AudioError::AnalysisFailed(
                                "指定的音频片段区间为空".to_owned(),
                            ));
                        }
                        frame_bounds = Some((s, e));
                    }
                }
                let pkt_frames = decoded.frames() as u64;
                let pkt_start = cur_frame;
                let pkt_end = pkt_start.saturating_add(pkt_frames);
                cur_frame = pkt_end;

                let (keep_start, keep_end) = match frame_bounds {
                    Some((start_f, end_f)) => {
                        if pkt_end <= start_f {
                            continue;
                        }
                        let ks = start_f.saturating_sub(pkt_start).min(pkt_frames) as usize;
                        let ke = end_f.saturating_sub(pkt_start).min(pkt_frames) as usize;
                        (ks, ke)
                    }
                    None => (0, pkt_frames as usize),
                };

                if keep_end > keep_start {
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
                    let slice = &interleaved[keep_start * channels..keep_end * channels];
                    for frame in slice.chunks_exact(channels) {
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

                if let Some((_, end_f)) = frame_bounds
                    && cur_frame >= end_f
                {
                    break;
                }
            }
            Err(SymphoniaError::DecodeError(_)) => {
                if sample_rate > 0 {
                    cur_frame =
                        cur_frame.saturating_add(ts_to_frame(packet.dur(), time_base, sample_rate));
                }
                continue;
            }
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
    let pitch_contour = decimate_pitch_contour(&pitch_contour, MAX_PITCH_CONTOUR_POINTS);

    AudioAnalysis {
        duration_ms,
        sample_rate: sr,
        waveform_bins,
        pitch_contour,
        median_f0_hz,
        voiced_ratio,
    }
}

/// Decimates a raw pitch contour down to at most `max_points` bucketed samples while preserving
/// unvoiced pauses (buckets where fewer than half of the frames are voiced emit an unvoiced break).
/// Short contours with `points.len() <= max_points` are returned unchanged.
pub fn decimate_pitch_contour(points: &[PitchPoint], max_points: usize) -> Vec<PitchPoint> {
    if max_points == 0 || points.len() <= max_points {
        return points.to_vec();
    }
    let n = points.len();
    let mut out = Vec::with_capacity(max_points);
    for b in 0..max_points {
        let start = (b * n) / max_points;
        let end = (((b + 1) * n) / max_points).max(start + 1).min(n);
        let slice = &points[start..end];
        let mut voiced_count = 0usize;
        let mut hz_sum = 0.0f32;
        let mut st_sum = 0.0f32;
        let mut conf_sum = 0.0f32;
        let mut ratio_sum = 0.0f32;
        for pt in slice {
            if let (Some(hz), Some(st)) = (pt.hz, pt.semitone_rel)
                && hz.is_finite()
                && st.is_finite()
            {
                voiced_count += 1;
                hz_sum += hz;
                st_sum += st;
                conf_sum += pt.confidence;
                ratio_sum += pt.time_ratio;
            }
        }
        let mid_ratio = slice[slice.len() / 2].time_ratio;
        if voiced_count > 0 && voiced_count * 2 >= slice.len() {
            let denom = voiced_count as f32;
            out.push(PitchPoint {
                time_ratio: ratio_sum / denom,
                hz: Some(hz_sum / denom),
                semitone_rel: Some(st_sum / denom),
                confidence: (conf_sum / denom).clamp(0.0, 1.0),
            });
        } else {
            out.push(PitchPoint {
                time_ratio: mid_ratio,
                hz: None,
                semitone_rel: None,
                confidence: 0.0,
            });
        }
    }
    out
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
