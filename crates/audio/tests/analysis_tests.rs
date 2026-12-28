use std::path::Path;

use english_audio::{
    AudioError, PhonemeAudioStore, analyze_audio_file, analyze_samples, compare_contours,
    decode_audio_mono,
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
