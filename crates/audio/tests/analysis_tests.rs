use std::path::Path;

use english_audio::{
    AudioError, MAX_PITCH_CONTOUR_POINTS, PhonemeAudioStore, PitchPoint, analyze_audio_file,
    analyze_samples, compare_contours, decimate_pitch_contour, decode_audio_mono,
};
use tempfile::tempdir;

fn write_wav_f0(path: &Path, sample_rate: u32, duration_secs: f32, f0_start: f32, f0_end: f32) {
    let n = (duration_secs * sample_rate as f32).round() as usize;
    let data_bytes = (n * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    let mut phase = 0.0f32;
    for i in 0..n {
        let t = i as f32 / n.max(1) as f32;
        let f0 = f0_start + (f0_end - f0_start) * t;
        phase += std::f32::consts::TAU * f0 / sample_rate as f32;
        let s = (phase.sin() * 0.45 * i16::MAX as f32) as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).unwrap();
}

#[test]
fn yin_estimates_220hz_and_440hz_within_two_percent() {
    let dir = tempdir().unwrap();
    for target in [220.0f32, 440.0f32] {
        let wav = dir.path().join(format!("tone_{target}.wav"));
        write_wav_f0(&wav, 16_000, 0.8, target, target);
        let a = analyze_audio_file(&wav, None).unwrap();
        let med = a.median_f0_hz.expect("expected voiced pitch");
        let err_pct = ((med - target) / target).abs() * 100.0;
        assert!(
            err_pct <= 2.0,
            "target={target} med={med} err={err_pct:.2}%"
        );
        assert_eq!(a.waveform_bins.len(), 96);
        assert!(a.waveform_bins.iter().all(|v| (0.0..=1.0).contains(v)));
        for pt in &a.pitch_contour {
            if let Some(st) = pt.semitone_rel {
                assert!(st.is_finite());
                assert!(st.abs() < 0.5, "flat tone semitone={st}");
            }
        }
    }
}

#[test]
fn octave_shifted_rising_contours_achieve_high_similarity() {
    let dir = tempdir().unwrap();
    let ref_wav = dir.path().join("ref.wav");
    let usr_wav = dir.path().join("usr_octave.wav");
    let opp_wav = dir.path().join("usr_falling.wav");
    write_wav_f0(&ref_wav, 16_000, 0.9, 130.0, 180.0);
    write_wav_f0(&usr_wav, 16_000, 0.9, 260.0, 360.0);
    write_wav_f0(&opp_wav, 16_000, 0.9, 180.0, 130.0);

    let r = analyze_audio_file(&ref_wav, None).unwrap();
    let u = analyze_audio_file(&usr_wav, None).unwrap();
    let opp = analyze_audio_file(&opp_wav, None).unwrap();

    let cmp_same = compare_contours(&r, &u);
    let cmp_opp = compare_contours(&r, &opp);
    let s_same = cmp_same.score.expect("expected score for octave match");
    let s_opp = cmp_opp.score.expect("expected score for opposite contour");
    assert!(
        s_same >= 85,
        "expected high octave-normalized score, got {s_same}"
    );
    assert!(s_same > s_opp + 30, "same={s_same} opp={s_opp}");
}

#[test]
fn silence_slicing_and_error_handling_are_safe() {
    let silence = vec![0.0f32; 8_000];
    let a = analyze_samples(&silence, 16_000);
    assert_eq!(a.voiced_ratio, 0.0);
    assert_eq!(a.median_f0_hz, None);
    assert!(a.waveform_bins.iter().all(|v| v.is_finite()));

    let dir = tempdir().unwrap();
    let wav = dir.path().join("two_sec.wav");
    write_wav_f0(&wav, 16_000, 2.0, 220.0, 220.0);
    let sliced = decode_audio_mono(&wav, Some((500, 1_000))).unwrap();
    assert!(
        (480..=520).contains(&sliced.duration_ms),
        "dur={}",
        sliced.duration_ms
    );

    assert!(matches!(
        decode_audio_mono(&dir.path().join("missing.wav"), None).unwrap_err(),
        AudioError::FileNotFound(_)
    ));
    let bad = dir.path().join("notes.xyz");
    std::fs::write(&bad, b"not audio").unwrap();
    assert!(matches!(
        decode_audio_mono(&bad, None).unwrap_err(),
        AudioError::AnalysisUnsupported(_)
    ));
}

#[test]
fn decodes_real_bundled_phoneme_mp3_clip() {
    let dir = tempdir().unwrap();
    PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
    let mp3 = PhonemeAudioStore::clip_path(dir.path(), "iy");
    let decoded = decode_audio_mono(&mp3, None).unwrap();
    assert!(decoded.sample_rate > 0);
    assert!(!decoded.samples.is_empty());
    assert!(decoded.samples.iter().all(|s| s.is_finite()));
}

#[test]
fn high_rate_44100_decimation_and_click_spike_gate_preserve_pitch() {
    let dir = tempdir().unwrap();
    let wav = dir.path().join("wasapi_44100_click.wav");
    let sr = 44_100u32;
    let total_samples = (0.8 * sr as f32).round() as usize;
    let data_bytes = (total_samples * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    let click_start = (0.76 * sr as f32) as usize;
    let click_end = click_start + (0.002 * sr as f32) as usize;
    for i in 0..total_samples {
        let val = if (click_start..click_end).contains(&i) {
            0.98
        } else {
            let t = i as f32 / sr as f32;
            (t * 220.0 * std::f32::consts::TAU).sin() * 0.15
        };
        let s = (val * i16::MAX as f32) as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(&wav, buf).unwrap();

    let a = analyze_audio_file(&wav, None).unwrap();
    assert_eq!(a.sample_rate, sr);
    assert_eq!(a.waveform_bins.len(), 96);
    let med = a
        .median_f0_hz
        .expect("expected voiced pitch for 44.1 kHz speech");
    let err_pct = ((med - 220.0) / 220.0).abs() * 100.0;
    assert!(err_pct <= 2.0, "med={med} err={err_pct:.2}%");
    assert!(
        a.voiced_ratio >= 0.7,
        "p95 gate should keep speech frames despite click spike, voiced_ratio={}",
        a.voiced_ratio
    );
}

#[test]
fn wav_bounded_range_decode_matches_full_slice_with_extra_riff_chunks() {
    let dir = tempdir().unwrap();
    let wav = dir.path().join("stereo_with_junk.wav");
    let sr = 16_000u32;
    let channels = 2u16;
    let total_frames = (sr as usize) * 5; // 5 seconds: 5 distinct 1-second tones
    let freqs = [150.0f32, 220.0, 330.0, 440.0, 180.0];
    let mut pcm = Vec::with_capacity(total_frames * 4);
    for (seg_idx, &f0) in freqs.iter().enumerate() {
        for i in 0..sr as usize {
            let t = i as f32 / sr as f32;
            let l = ((t * f0 * std::f32::consts::TAU).sin() * 0.4 * i16::MAX as f32) as i16;
            let r = (((t * f0 * std::f32::consts::TAU + 0.3).sin()) * 0.3 * i16::MAX as f32) as i16;
            pcm.extend_from_slice(&l.to_le_bytes());
            pcm.extend_from_slice(&r.to_le_bytes());
            let _ = seg_idx;
        }
    }

    // Include an odd-sized JUNK chunk before fmt and a trailing LIST chunk after data.
    let junk = b"odd1234"; // 7 bytes -> requires 1 pad byte
    let list = b"INFOTEST";
    let data_bytes = pcm.len() as u32;
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    let riff_size_pos = buf.len();
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"JUNK");
    buf.extend_from_slice(&(junk.len() as u32).to_le_bytes());
    buf.extend_from_slice(junk);
    buf.push(0u8); // odd chunk pad byte
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 4).to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.extend_from_slice(&pcm);
    buf.extend_from_slice(b"LIST");
    buf.extend_from_slice(&(list.len() as u32).to_le_bytes());
    buf.extend_from_slice(list);
    let riff_size = (buf.len() - 8) as u32;
    buf[riff_size_pos..riff_size_pos + 4].copy_from_slice(&riff_size.to_le_bytes());
    std::fs::write(&wav, buf).unwrap();

    let full = decode_audio_mono(&wav, None).unwrap();
    let sliced = decode_audio_mono(&wav, Some((2_000, 3_000))).unwrap();
    let reversed = decode_audio_mono(&wav, Some((3_000, 2_000))).unwrap();
    let expected_start = (2_000u64 * sr as u64 / 1000) as usize;
    let expected_end = (3_000u64 * sr as u64 / 1000) as usize;
    assert_eq!(sliced.samples, full.samples[expected_start..expected_end]);
    assert_eq!(reversed.samples, sliced.samples);
    assert_eq!(sliced.duration_ms, 1_000);

    let analyzed = analyze_samples(&sliced.samples, sliced.sample_rate);
    let med = analyzed.median_f0_hz.expect("expected 330 Hz tone");
    assert!(
        ((med - 330.0) / 330.0).abs() <= 0.02,
        "expected ~330 Hz in [2s, 3s], got {med}"
    );

    assert!(matches!(
        decode_audio_mono(&wav, Some((1_000, 1_000))).unwrap_err(),
        AudioError::AnalysisFailed(_)
    ));
    assert!(matches!(
        decode_audio_mono(&wav, Some((9_000, 10_000))).unwrap_err(),
        AudioError::AnalysisFailed(_)
    ));
}

#[test]
fn mp3_bounded_range_decode_seeks_accurately_and_rejects_out_of_range() {
    let dir = tempdir().unwrap();
    PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
    let single_mp3 = PhonemeAudioStore::clip_path(dir.path(), "iy");
    let single_bytes = std::fs::read(&single_mp3).unwrap();

    // Concatenate raw MPEG frames (stripping any leading ID3v2 tag on repeats) to form a
    // multi-second MP3 long enough to exercise `SeekMode::Accurate` past the 100 ms warm-up.
    let frame_start = if single_bytes.len() >= 10 && &single_bytes[0..3] == b"ID3" {
        let size = (((single_bytes[6] & 0x7f) as usize) << 21)
            | (((single_bytes[7] & 0x7f) as usize) << 14)
            | (((single_bytes[8] & 0x7f) as usize) << 7)
            | ((single_bytes[9] & 0x7f) as usize);
        (10 + size).min(single_bytes.len())
    } else {
        0
    };
    let frames = &single_bytes[frame_start..];
    let long_mp3 = dir.path().join("long_concat.mp3");
    let mut concat = Vec::with_capacity(frames.len() * 8);
    for _ in 0..8 {
        concat.extend_from_slice(frames);
    }
    std::fs::write(&long_mp3, concat).unwrap();

    let full = decode_audio_mono(&long_mp3, None).unwrap();
    assert!(
        full.duration_ms >= 1_500,
        "concatenated mp3 should be >= 1.5s, got {}ms",
        full.duration_ms
    );

    let lo_ms = 600u64;
    let hi_ms = 1_200u64;
    let sliced = decode_audio_mono(&long_mp3, Some((lo_ms, hi_ms))).unwrap();
    let s = ((lo_ms * full.sample_rate as u64) / 1000) as usize;
    let e = ((hi_ms * full.sample_rate as u64) / 1000) as usize;
    let expected = &full.samples[s..e];
    assert_eq!(sliced.sample_rate, full.sample_rate);
    assert_eq!(
        sliced.samples.len(),
        expected.len(),
        "seeked MP3 sample count must match full slice"
    );

    let max_diff = sliced
        .samples
        .iter()
        .zip(expected.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_diff < 0.02,
        "seeked MP3 with warm-up should closely match full decode slice, max_diff={max_diff}"
    );

    assert!(matches!(
        decode_audio_mono(
            &long_mp3,
            Some((full.duration_ms + 2_000, full.duration_ms + 3_000))
        )
        .unwrap_err(),
        AudioError::AnalysisFailed(_)
    ));
}

#[test]
fn long_pitch_contour_is_decimated_while_preserving_voiced_ratio_and_unvoiced_gaps() {
    // 18 seconds at 16 kHz = ~1,800 raw 10 ms YIN frames (> MAX_PITCH_CONTOUR_POINTS = 1,200),
    // with a 2-second silent pause in the middle [8s..10s].
    let sr = 16_000u32;
    let total = (sr as usize) * 18;
    let mut samples = vec![0.0f32; total];
    let mut phase = 0.0f32;
    for (i, slot) in samples.iter_mut().enumerate() {
        let sec = i as f32 / sr as f32;
        if !(8.0..10.0).contains(&sec) {
            phase += std::f32::consts::TAU * 220.0 / sr as f32;
            *slot = phase.sin() * 0.4;
        }
    }

    let analysis = analyze_samples(&samples, sr);
    assert_eq!(analysis.pitch_contour.len(), MAX_PITCH_CONTOUR_POINTS);
    assert!(
        (0.75..=0.95).contains(&analysis.voiced_ratio),
        "voiced_ratio should stay accurate on full resolution, got {}",
        analysis.voiced_ratio
    );
    let mid_unvoiced = analysis
        .pitch_contour
        .iter()
        .filter(|p| (0.45..=0.55).contains(&p.time_ratio) && p.semitone_rel.is_none())
        .count();
    assert!(
        mid_unvoiced >= 20,
        "decimated contour must preserve the middle unvoiced gap, found {mid_unvoiced}"
    );

    // Direct 60,000-point synthetic contour decimation (10-minute 10 ms contour).
    let huge: Vec<PitchPoint> = (0..60_000)
        .map(|i| {
            let r = i as f32 / 59_999.0;
            if (25_000..35_000).contains(&i) {
                PitchPoint {
                    time_ratio: r,
                    hz: None,
                    semitone_rel: None,
                    confidence: 0.0,
                }
            } else {
                PitchPoint {
                    time_ratio: r,
                    hz: Some(200.0),
                    semitone_rel: Some(1.5),
                    confidence: 0.9,
                }
            }
        })
        .collect();
    let dec = decimate_pitch_contour(&huge, MAX_PITCH_CONTOUR_POINTS);
    assert_eq!(dec.len(), MAX_PITCH_CONTOUR_POINTS);
    assert!(dec.iter().any(|p| p.semitone_rel.is_none()));
    assert!(dec.iter().any(|p| p.semitone_rel.is_some()));
}
