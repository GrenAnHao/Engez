use english_audio::{AudioAnalysis, ContourComparison, analyze_audio_file, compare_contours};
use english_core::{
    DictationDiff, IntonationGuide, Mistake, MistakeErrorTag, MistakeSource, ShadowingAttempt,
    ShadowingSourceKind, WeakPhonemeHint, build_intonation_guide, canonical_pair_key,
    compare_dictation, extract_weak_phonemes_for_words,
};
use english_storage::seeds;
use rune::{FakeMicrophone, TextEdit};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use uuid::Uuid;

use crate::events::AppEvent;
use crate::practice::PracticeEvent;
use crate::state::{AppState, NavRoute, PracticeTab, now_utc_ms};
use crate::state_mistakes::new_mistake;
use crate::state_phonetics::PhoneticsSubTab;

pub const AB_GAP_MS: i64 = 350;
pub const SHADOW_DELAY_MS: i64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadowingTriggerMode {
    #[default]
    AfterRef,
    Overlap,
}

impl ShadowingTriggerMode {
    pub const fn key(self) -> &'static str {
        match self {
            Self::AfterRef => "after_ref",
            Self::Overlap => "overlap",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::AfterRef => "播完 0.5s 后录",
            Self::Overlap => "起播 0.5s 同步跟读",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadowingPhase {
    #[default]
    Idle,
    PlayingRefForAb,
    AbGap {
        until_ms: i64,
    },
    PlayingUserForAb,
    /// Waiting for reference audio to finish before starting the 0.5s `AfterRef` countdown.
    WaitingRefEndForShadow,
    WaitingShadowDelay {
        start_at_ms: i64,
        mode: ShadowingTriggerMode,
    },
    Recording,
}

#[derive(Debug, Clone)]
pub enum ShadowingAsrStatus {
    Idle,
    OfflineSelfCheck,
    Loading,
    Ready {
        transcript: String,
        diff: DictationDiff,
        weak_phonemes: Vec<WeakPhonemeHint>,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ShadowingState {
    pub source_kind: ShadowingSourceKind,
    pub target_text: String,
    pub target_translation: Option<String>,
    pub custom_text_edit: TextEdit,
    pub ref_audio_path: Option<PathBuf>,
    pub ref_bounds_ms: Option<(u64, u64)>,
    pub rate: f64,
    pub shadow_mode_enabled: bool,
    pub shadow_trigger_mode: ShadowingTriggerMode,
    pub phase: ShadowingPhase,
    pub active_attempt_id: Option<Uuid>,
    pub last_user_audio_path: Option<PathBuf>,
    pub ref_analysis: Option<AudioAnalysis>,
    pub user_analysis: Option<AudioAnalysis>,
    pub(crate) ref_waveform_cache: Arc<[f32]>,
    pub(crate) user_waveform_cache: Arc<[f32]>,
    pub(crate) ref_pitch_plot_cache: Arc<[(f32, Option<f32>)]>,
    pub(crate) user_pitch_plot_cache: Arc<[(f32, Option<f32>)]>,
    pub comparison: Option<ContourComparison>,
    pub intonation_guide: Option<IntonationGuide>,
    pub asr_status: ShadowingAsrStatus,
    pub saved_missed_words: HashSet<String>,
    pub recent_attempts: Vec<ShadowingAttempt>,
    pub analysis_loading: bool,
    pub ref_notice: Option<String>,
    pub recording_elapsed_ms: u64,
}

impl Default for ShadowingState {
    fn default() -> Self {
        Self {
            source_kind: ShadowingSourceKind::Unit,
            target_text: String::new(),
            target_translation: None,
            custom_text_edit: TextEdit::default(),
            ref_audio_path: None,
            ref_bounds_ms: None,
            rate: 1.0,
            shadow_mode_enabled: false,
            shadow_trigger_mode: ShadowingTriggerMode::AfterRef,
            phase: ShadowingPhase::Idle,
            active_attempt_id: None,
            last_user_audio_path: None,
            ref_analysis: None,
            user_analysis: None,
            ref_waveform_cache: Arc::from([]),
            user_waveform_cache: Arc::from([]),
            ref_pitch_plot_cache: Arc::from([]),
            user_pitch_plot_cache: Arc::from([]),
            comparison: None,
            intonation_guide: None,
            asr_status: ShadowingAsrStatus::Idle,
            saved_missed_words: HashSet::new(),
            recent_attempts: Vec::new(),
            analysis_loading: false,
            ref_notice: None,
            recording_elapsed_ms: 0,
        }
    }
}

impl ShadowingState {
    pub fn set_analyses(
        &mut self,
        ref_analysis: Option<AudioAnalysis>,
        user_analysis: Option<AudioAnalysis>,
    ) {
        self.ref_waveform_cache = ref_analysis
            .as_ref()
            .map(|a| Arc::from(a.waveform_bins.as_slice()))
            .unwrap_or_else(|| Arc::from([]));
        self.user_waveform_cache = user_analysis
            .as_ref()
            .map(|a| Arc::from(a.waveform_bins.as_slice()))
            .unwrap_or_else(|| Arc::from([]));
        self.ref_pitch_plot_cache = ref_analysis
            .as_ref()
            .map(|a| {
                Arc::from(crate::views::shadowing_charts::decimate_pitch_for_plot(
                    &a.pitch_contour,
                    crate::views::shadowing_charts::CANVAS_PITCH_POINT_BUDGET,
                ))
            })
            .unwrap_or_else(|| Arc::from([]));
        self.user_pitch_plot_cache = user_analysis
            .as_ref()
            .map(|a| {
                Arc::from(crate::views::shadowing_charts::decimate_pitch_for_plot(
                    &a.pitch_contour,
                    crate::views::shadowing_charts::CANVAS_PITCH_POINT_BUDGET,
                ))
            })
            .unwrap_or_else(|| Arc::from([]));
        self.ref_analysis = ref_analysis;
        self.user_analysis = user_analysis;
    }

    pub fn clear_analyses(&mut self) {
        self.set_analyses(None, None);
    }
}

impl AppState {
    pub fn ensure_shadowing_default_target(&mut self) {
        if !self.practice.shadowing.target_text.trim().is_empty() {
            if self.practice.shadowing.intonation_guide.is_none() {
                self.practice.shadowing.intonation_guide = Some(build_intonation_guide(
                    &self.practice.shadowing.target_text,
                    seeds::cmudict_map(),
                ));
            }
            return;
        }
        if let Some(unit) = self
            .recommended_unit()
            .or_else(|| self.curriculum.curriculum_units.first())
            && let Some(line) = unit.payload.lines.first()
        {
            self.set_shadowing_target(
                ShadowingSourceKind::Unit,
                line.text.clone(),
                Some(line.translation.clone()),
                None,
                None,
            );
        }
    }

    pub fn set_shadowing_target(
        &mut self,
        source_kind: ShadowingSourceKind,
        text: String,
        translation: Option<String>,
        ref_audio_path: Option<PathBuf>,
        ref_bounds_ms: Option<(u64, u64)>,
    ) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        if self.practice.shadowing.phase == ShadowingPhase::Recording {
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.audio_mut().cancel_recording();
            }
            self.recorder_starting = false;
            self.recording_level = 0.0;
            self.recording_owner = None;
        }
        self.practice.shadowing.source_kind = source_kind;
        self.practice.shadowing.intonation_guide =
            Some(build_intonation_guide(&trimmed, seeds::cmudict_map()));
        self.practice.shadowing.target_text = trimmed;
        self.practice.shadowing.target_translation = translation.filter(|t| !t.trim().is_empty());
        self.practice.shadowing.ref_audio_path =
            ref_audio_path.filter(|p| !p.as_os_str().is_empty());
        self.practice.shadowing.ref_bounds_ms = ref_bounds_ms;
        self.practice.shadowing.phase = ShadowingPhase::Idle;
        self.practice.shadowing.clear_analyses();
        self.practice.shadowing.comparison = None;
        self.practice.shadowing.ref_notice = None;
        self.practice.shadowing.last_user_audio_path = None;
        self.practice.shadowing.active_attempt_id = None;
        self.practice.shadowing.asr_status = ShadowingAsrStatus::Idle;
        self.practice.shadowing.saved_missed_words.clear();
        self.practice.shadowing.recording_elapsed_ms = 0;
    }

    pub fn open_shadowing_with_target(
        &mut self,
        source_kind: ShadowingSourceKind,
        text: String,
        translation: Option<String>,
        ref_audio_path: Option<PathBuf>,
        ref_bounds_ms: Option<(u64, u64)>,
    ) {
        self.set_shadowing_target(
            source_kind,
            text,
            translation,
            ref_audio_path,
            ref_bounds_ms,
        );
        self.practice.phonetics.sub_tab = PhoneticsSubTab::Shadowing;
        self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
    }

    fn resolve_effective_ref_audio_path(&self) -> Option<PathBuf> {
        if let Some(p) = self.practice.shadowing.ref_audio_path.as_ref()
            && p.is_file()
        {
            return Some(p.clone());
        }
        // Reuse neutral-speed cached OpenAI neural TTS MP3 if present on disk (played at shadowing.rate).
        let cached = self.openai_tts_cached_path(&self.practice.shadowing.target_text);
        if cached.is_file() {
            return Some(cached);
        }
        None
    }

    pub fn shadowing_play_reference(&mut self) {
        let target = self.practice.shadowing.target_text.clone();
        if target.trim().is_empty() {
            return;
        }
        self.play_shadowing_reference_audio_only(&target);

        if self.practice.shadowing.shadow_mode_enabled {
            let now_ms = now_utc_ms();
            self.practice.shadowing.phase = match self.practice.shadowing.shadow_trigger_mode {
                ShadowingTriggerMode::Overlap => ShadowingPhase::WaitingShadowDelay {
                    start_at_ms: now_ms + SHADOW_DELAY_MS,
                    mode: ShadowingTriggerMode::Overlap,
                },
                ShadowingTriggerMode::AfterRef => ShadowingPhase::WaitingRefEndForShadow,
            };
        }
    }

    fn play_shadowing_reference_audio_only(&mut self, target: &str) {
        if let Some(ref_path) = self.resolve_effective_ref_audio_path() {
            self.stop_local_tts();
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                let audio = hybrid.audio_mut();
                if audio.load_audio(&ref_path).is_ok() {
                    audio.set_rate(self.practice.shadowing.rate);
                    if let Some((lo, hi)) = self.practice.shadowing.ref_bounds_ms {
                        audio.play_segment(lo, hi, false);
                    } else {
                        audio.play();
                    }
                    self.practice.listening_is_playing = true;
                    return;
                }
            }
        }
        self.speak_english_at_rate(target, self.practice.shadowing.rate);
    }

    pub fn shadowing_start_recording(&mut self) -> Result<PathBuf, String> {
        self.shadowing_start_recording_inner(None)
    }

    pub fn shadowing_start_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.shadowing_start_recording_inner(Some(mic))
    }

    fn shadowing_start_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        self.paths.ensure_dirs().map_err(|e| e.to_string())?;
        let out = self.paths.next_recording_path();
        let keep_ref_playing = matches!(
            self.practice.shadowing.phase,
            ShadowingPhase::WaitingShadowDelay {
                mode: ShadowingTriggerMode::Overlap,
                ..
            }
        );
        if !keep_ref_playing {
            self.stop_local_tts();
        }
        let starting = {
            let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
            if !keep_ref_playing {
                hybrid.audio_mut().pause();
            }
            let audio = hybrid.audio_mut();
            let res = match fake {
                Some(mic) => audio.start_recording_with_fake(&out, mic),
                None => audio.start_recording(&out),
            };
            res.map_err(|e| match e {
                english_audio::AudioError::AlreadyRecording => {
                    "当前正在录音，请先停止现有录音".to_owned()
                }
                other => other.to_string(),
            })?;
            audio.is_recorder_starting()
        };
        self.recorder_starting = starting;
        self.recording_owner = Some(crate::state::RecordingOwner::Shadowing);
        self.practice.shadowing.phase = ShadowingPhase::Recording;
        self.practice.shadowing.recording_elapsed_ms = 0;
        self.practice.shadowing.analysis_loading = false;
        self.practice.shadowing.asr_status = ShadowingAsrStatus::Idle;
        self.practice.shadowing.saved_missed_words.clear();
        self.recording_level = 0.0;
        Ok(out)
    }

    pub fn shadowing_stop_recording(&mut self) -> Result<PathBuf, String> {
        let stop_res = self
            .hybrid_audio
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut h| h.audio_mut().stop_recording().map_err(|e| e.to_string()));
        self.recording_owner = None;
        self.practice.shadowing.phase = ShadowingPhase::Idle;
        self.practice.shadowing.recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        self.recorder_starting = false;
        let user_wav = stop_res?;
        self.finalize_shadowing_recording(user_wav);
        Ok(self
            .practice
            .shadowing
            .last_user_audio_path
            .clone()
            .expect("set by finalize_shadowing_recording"))
    }

    pub(crate) fn finalize_shadowing_recording(&mut self, user_wav: PathBuf) {
        let attempt_id = Uuid::new_v4();
        self.practice.shadowing.active_attempt_id = Some(attempt_id);
        self.practice.shadowing.last_user_audio_path = Some(user_wav.clone());
        self.practice.shadowing.analysis_loading = true;
        self.practice.shadowing.ref_notice = None;

        let ref_path = self.resolve_effective_ref_audio_path();
        let ref_bounds = self.practice.shadowing.ref_bounds_ms;
        let target_text = self.practice.shadowing.target_text.clone();
        let source_kind = self.practice.shadowing.source_kind;
        let has_asr = self.ai.has_asr_backend();

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let user_wav_for_analysis = user_wav.clone();
        let user_wav_for_cleanup = user_wav.clone();
        let ref_path_for_db = ref_path.as_ref().map(|p| p.to_string_lossy().into_owned());
        let now_ms = now_utc_ms();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let user_analysis =
                    analyze_audio_file(&user_wav_for_analysis, None).map_err(|e| e.to_string())?;
                let mut ref_notice = None;
                let ref_analysis = match ref_path {
                    Some(rp) => match analyze_audio_file(&rp, ref_bounds) {
                        Ok(a) => Some(a),
                        Err(e) => {
                            ref_notice =
                                Some(format!("参考音频未能解析：{e}（已展示你的真实声学曲线）"));
                            None
                        }
                    },
                    None => None,
                };
                let comparison = ref_analysis
                    .as_ref()
                    .map(|r| compare_contours(r, &user_analysis));

                let attempt = ShadowingAttempt {
                    id: attempt_id,
                    source_kind,
                    target_text,
                    ref_audio_path: ref_path_for_db,
                    ref_start_ms: ref_bounds.map(|b| b.0 as i64),
                    ref_end_ms: ref_bounds.map(|b| b.1 as i64),
                    user_audio_path: user_wav_for_analysis.to_string_lossy().into_owned(),
                    contour_score: comparison.as_ref().and_then(|c| c.score.map(i32::from)),
                    duration_ratio: comparison.as_ref().map(|c| c.duration_ratio),
                    voiced_ratio: Some(user_analysis.voiced_ratio),
                    transcript: None,
                    missed_words: Vec::new(),
                    created_at: now_ms,
                };
                let st = storage.lock().map_err(|e| format!("数据库锁异常：{e}"))?;
                st.insert_shadowing_attempt(&attempt)
                    .map_err(|e| format!("跟读记录写入数据库失败（{e}）"))?;
                Ok((ref_analysis, user_analysis, comparison, ref_notice, attempt))
            })
            .await;

            match res {
                Ok(Ok((ref_analysis, user_analysis, comparison, ref_notice, attempt))) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::ShadowingAnalysisReady {
                        attempt_id,
                        ref_analysis: ref_analysis.map(Box::new),
                        user_analysis: Box::new(user_analysis),
                        comparison: comparison.map(Box::new),
                        ref_notice,
                    }));
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::ShadowingAttemptSaved(
                        Box::new(attempt),
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Practice(
                        PracticeEvent::ShadowingRecordingCleanup {
                            attempt_id,
                            audio_path: user_wav_for_cleanup,
                        },
                    ));
                    let _ = tx.send(AppEvent::Error {
                        scope: crate::events::ErrorScope::Speaking,
                        message: format!("跟读音频分析失败：{message}"),
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Practice(
                        PracticeEvent::ShadowingRecordingCleanup {
                            attempt_id,
                            audio_path: user_wav_for_cleanup,
                        },
                    ));
                    let _ = tx.send(AppEvent::Error {
                        scope: crate::events::ErrorScope::Speaking,
                        message: format!("跟读音频分析异常：{e}"),
                        retryable: false,
                    });
                }
            }
            if let Some(w) = &waker {
                w();
            }
        });

        if has_asr {
            self.practice.shadowing.asr_status = ShadowingAsrStatus::Loading;
            let (asr_seq, asr_flag) = self.practice.asr_shadowing.begin();
            let ai = Arc::clone(&self.ai);
            let tx2 = self.event_tx.clone();
            let waker2 = self.waker.clone();
            self.runtime.spawn(async move {
                match ai
                    .transcribe_with_cancel(&user_wav, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(transcript) if !asr_flag.load(Ordering::SeqCst) => {
                        let _ = tx2.send(AppEvent::Practice(PracticeEvent::ShadowingTranscribed {
                            attempt_id,
                            transcript,
                        }));
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        let _ = tx2.send(AppEvent::Practice(
                            PracticeEvent::ShadowingAsrSoftFallback {
                                attempt_id,
                                seq: asr_seq,
                                message: None,
                            },
                        ));
                    }
                    Err(e @ english_ai::AiError::Timeout { .. }) => {
                        let _ = tx2.send(AppEvent::Practice(
                            PracticeEvent::ShadowingAsrSoftFallback {
                                attempt_id,
                                seq: asr_seq,
                                message: Some(format!(
                                    "本地转写超时（{e}），已切换离线波形与语调自评"
                                )),
                            },
                        ));
                    }
                    Err(e) => {
                        let _ = tx2.send(AppEvent::Practice(PracticeEvent::ShadowingAsrFailed {
                            attempt_id,
                            seq: asr_seq,
                            message: format!("转写未完成：{e}"),
                        }));
                    }
                }
                if let Some(w) = waker2 {
                    w();
                }
            });
        } else {
            self.practice.asr_shadowing.cancel();
            self.practice.shadowing.asr_status = ShadowingAsrStatus::OfflineSelfCheck;
        }
    }

    pub fn shadowing_replay_user(&mut self) {
        let Some(path) = self.practice.shadowing.last_user_audio_path.clone() else {
            return;
        };
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if let Err(e) = audio.load_audio(&path) {
                self.messages.warning(format!("无法回放录音：{e}"));
                return;
            }
            audio.set_rate(1.0);
            audio.play();
            self.practice.listening_is_playing = true;
        }
    }

    pub fn shadowing_replay_attempt(&mut self, user_audio_path: &str) {
        let path = PathBuf::from(user_audio_path);
        if !path.is_file() {
            self.messages.warning("录音文件不存在或已被清理");
            return;
        }
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if audio.load_audio(&path).is_ok() {
                audio.set_rate(1.0);
                audio.play();
                self.practice.listening_is_playing = true;
            }
        }
    }

    pub fn shadowing_start_ab_compare(&mut self) {
        if self.practice.shadowing.target_text.trim().is_empty()
            || self.practice.shadowing.last_user_audio_path.is_none()
        {
            self.messages.info("请先完成一次录音后再做 A/B 对比播放");
            return;
        }
        let target = self.practice.shadowing.target_text.clone();
        self.play_shadowing_reference_audio_only(&target);
        self.practice.shadowing.phase = ShadowingPhase::PlayingRefForAb;
    }

    /// Deterministic non-blocking timer tick driven by `AppState::poll`.
    /// Returns `true` if any visible shadowing phase changed.
    pub fn tick_shadowing_at(
        &mut self,
        now_ms: i64,
        playing: bool,
        recording: bool,
        tts_active: bool,
    ) -> bool {
        let ref_active = playing || tts_active;
        match self.practice.shadowing.phase {
            ShadowingPhase::Idle => false,
            ShadowingPhase::PlayingRefForAb => {
                if !ref_active {
                    self.practice.shadowing.phase = ShadowingPhase::AbGap {
                        until_ms: now_ms + AB_GAP_MS,
                    };
                    true
                } else {
                    false
                }
            }
            ShadowingPhase::AbGap { until_ms } => {
                if now_ms >= until_ms {
                    self.shadowing_replay_user();
                    self.practice.shadowing.phase = ShadowingPhase::PlayingUserForAb;
                    true
                } else {
                    false
                }
            }
            ShadowingPhase::PlayingUserForAb => {
                if !playing {
                    self.practice.shadowing.phase = ShadowingPhase::Idle;
                    true
                } else {
                    false
                }
            }
            ShadowingPhase::WaitingRefEndForShadow => {
                if !ref_active {
                    self.practice.shadowing.phase = ShadowingPhase::WaitingShadowDelay {
                        start_at_ms: now_ms + SHADOW_DELAY_MS,
                        mode: ShadowingTriggerMode::AfterRef,
                    };
                    true
                } else {
                    false
                }
            }
            ShadowingPhase::WaitingShadowDelay { start_at_ms, .. } => {
                if now_ms >= start_at_ms {
                    if let Err(e) = self.shadowing_start_recording() {
                        self.practice.shadowing.phase = ShadowingPhase::Idle;
                        self.messages.warning(format!("无法自动开始录音：{e}"));
                    }
                    true
                } else {
                    false
                }
            }
            ShadowingPhase::Recording => {
                if !recording {
                    self.practice.shadowing.phase = ShadowingPhase::Idle;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn cancel_shadowing_transcription(&mut self) {
        self.practice.asr_shadowing.cancel();
        if matches!(
            self.practice.shadowing.asr_status,
            ShadowingAsrStatus::Loading
        ) {
            self.practice.shadowing.asr_status = ShadowingAsrStatus::OfflineSelfCheck;
            self.messages
                .info("已取消本次转写，可对照波形与语调引导自评");
        }
    }

    pub(crate) fn apply_shadowing_asr_soft_fallback(
        &mut self,
        attempt_id: Uuid,
        seq: u64,
        message: Option<String>,
    ) {
        if !self.practice.asr_shadowing.is_current(seq)
            || self.practice.shadowing.active_attempt_id != Some(attempt_id)
        {
            return;
        }
        self.practice.shadowing.asr_status = ShadowingAsrStatus::OfflineSelfCheck;
        if let Some(msg) = message {
            self.messages.info(msg);
        }
    }

    pub(crate) fn apply_shadowing_asr_failed(
        &mut self,
        attempt_id: Uuid,
        seq: u64,
        message: String,
    ) {
        if self.practice.asr_shadowing.is_current(seq)
            && self.practice.shadowing.active_attempt_id == Some(attempt_id)
            && matches!(
                self.practice.shadowing.asr_status,
                ShadowingAsrStatus::Loading
            )
        {
            self.practice.shadowing.asr_status = ShadowingAsrStatus::Error(message);
        }
    }

    pub fn apply_shadowing_transcript(&mut self, attempt_id: Uuid, transcript: String) {
        if self.practice.shadowing.active_attempt_id != Some(attempt_id) {
            return;
        }
        let diff = compare_dictation(&self.practice.shadowing.target_text, &transcript);
        let weak_phonemes = extract_weak_phonemes_for_words(
            &diff.missing_words,
            seeds::cmudict_map(),
            self.phoneme_catalog(),
            self.minimal_pair_packs(),
        );
        let missed_words = diff.missing_words.clone();
        self.practice.shadowing.asr_status = ShadowingAsrStatus::Ready {
            transcript: transcript.clone(),
            diff,
            weak_phonemes,
        };

        for a in self.practice.shadowing_attempts.iter_mut() {
            if a.id == attempt_id {
                a.transcript = Some(transcript.clone());
                a.missed_words = missed_words.clone();
            }
        }
        for a in self.practice.shadowing.recent_attempts.iter_mut() {
            if a.id == attempt_id {
                a.transcript = Some(transcript.clone());
                a.missed_words = missed_words.clone();
            }
        }

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.update_shadowing_attempt_transcript(
                    attempt_id,
                    Some(transcript.as_str()),
                    &missed_words,
                )
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: crate::events::ErrorScope::Global,
                        message: format!("跟读转写文本保存到数据库失败：{e}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: crate::events::ErrorScope::Global,
                        message: format!("跟读转写落库后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn shadowing_save_missed_words_to_mistakes(&mut self) {
        let missed: Vec<String> = match &self.practice.shadowing.asr_status {
            ShadowingAsrStatus::Ready { diff, .. } => diff.missing_words.clone(),
            _ => Vec::new(),
        };
        if missed.is_empty() {
            return;
        }
        let hints = match &self.practice.shadowing.asr_status {
            ShadowingAsrStatus::Ready { weak_phonemes, .. } => weak_phonemes.clone(),
            _ => Vec::new(),
        };
        let now_ms = now_utc_ms();
        let mut to_save: Vec<(String, Mistake)> = Vec::new();
        for w in missed {
            let key = w.to_ascii_lowercase();
            // Insert into `saved_missed_words` now as an in-flight placeholder so rapid repeat
            // clicks do not submit duplicates; failed keys are released when results arrive.
            if !self
                .practice
                .shadowing
                .saved_missed_words
                .insert(key.clone())
            {
                continue;
            }
            let pair_key = hints
                .iter()
                .find(|h| h.example_words.iter().any(|ew| ew == &key))
                .and_then(|h| {
                    self.find_phoneme(&h.phoneme_id)
                        .and_then(|p| p.pair_id.as_deref())
                        .map(|partner| canonical_pair_key(&h.phoneme_id, partner))
                });
            let m = new_mistake(
                self.practice.shadowing.target_text.clone(),
                w,
                Some("跟读漏读".to_owned()),
                MistakeSource::Pronunciation,
                None,
                Some(MistakeErrorTag::SPEAKING_MISSED_WORD.to_owned()),
                pair_key,
                None,
                now_ms,
            );
            to_save.push((key, m));
        }
        if to_save.is_empty() {
            return;
        }

        let total_count = to_save.len();
        let all_keys: Vec<String> = to_save.iter().map(|(k, _)| k.clone()).collect();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let mut saved_count = 0usize;
                let mut failed_keys = Vec::new();
                match storage.lock() {
                    Ok(st) => {
                        for (key, m) in &to_save {
                            match st.record_or_bump_mistake(m) {
                                Ok(_) => saved_count += 1,
                                Err(_) => failed_keys.push(key.clone()),
                            }
                        }
                    }
                    Err(_) => {
                        failed_keys.extend(to_save.iter().map(|(k, _)| k.clone()));
                    }
                }
                (saved_count, failed_keys)
            })
            .await;

            let (saved_count, failed_keys) = match res {
                Ok(outcome) => outcome,
                Err(_) => (0, all_keys),
            };
            let _ = tx.send(AppEvent::Practice(
                PracticeEvent::ShadowingMissedWordsCaptureFinished {
                    requested: total_count,
                    saved_count,
                    failed_keys,
                },
            ));
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn apply_shadowing_missed_words_finished(
        &mut self,
        requested: usize,
        saved_count: usize,
        failed_keys: Vec<String>,
    ) {
        for key in &failed_keys {
            self.practice.shadowing.saved_missed_words.remove(key);
        }
        self.refresh_mistakes();

        let failed_count = failed_keys.len();
        if failed_count == 0 {
            if saved_count > 0 {
                self.logger.info(&format!(
                    "漏读词加入错题本完成：请求 {requested} 个，成功 {saved_count} 个"
                ));
                self.messages
                    .success(format!("已将 {saved_count} 个漏读/误读词加入错题本"));
            } else {
                self.logger.info(&format!(
                    "漏读词加入错题本完成：请求 {requested} 个，无新增写入"
                ));
                self.messages.info("所选漏读词已在错题本中");
            }
        } else if saved_count == 0 {
            self.logger.error(&format!(
                "漏读词加入错题本全部失败：请求 {requested} 个，成功 0 个，失败 {failed_count} 个"
            ));
            self.messages.error(format!(
                "将漏读词加入错题本失败（{failed_count} 个未写入，请重试）"
            ));
        } else {
            self.logger.error(&format!(
                "漏读词加入错题本部分失败：请求 {requested} 个，成功 {saved_count} 个，失败 {failed_count} 个"
            ));
            self.messages.warning(format!(
                "漏读词部分加入错题本：成功 {saved_count} 个，失败 {failed_count} 个（可重试）"
            ));
        }
    }

    pub fn shadowing_open_weak_phoneme_drill(&mut self, hint: &WeakPhonemeHint) {
        if let Some(pack_id) = hint.pack_id.as_deref() {
            self.start_minimal_pair_pack(pack_id);
        } else {
            self.practice.phonetics.selected_phoneme_id = hint.phoneme_id.clone();
            self.practice.phonetics.sub_tab = PhoneticsSubTab::Chart;
            self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
        }
    }
}

impl AppState {
    pub(crate) fn apply_shadowing_recording_cleanup(
        &mut self,
        attempt_id: Uuid,
        audio_path: PathBuf,
    ) {
        if self.practice.shadowing.active_attempt_id == Some(attempt_id) {
            self.practice.shadowing.analysis_loading = false;
            if self.practice.shadowing.last_user_audio_path.as_ref() == Some(&audio_path) {
                self.practice.shadowing.last_user_audio_path = None;
            }
            self.practice.asr_shadowing.cancel();
        }
        self.reclaim_unreferenced_owned_recordings([audio_path]);
    }

    pub(crate) fn apply_shadowing_analysis_ready(
        &mut self,
        attempt_id: Uuid,
        ref_analysis: Option<english_audio::AudioAnalysis>,
        user_analysis: english_audio::AudioAnalysis,
        comparison: Option<english_audio::ContourComparison>,
        ref_notice: Option<String>,
    ) {
        if self.practice.shadowing.active_attempt_id == Some(attempt_id) {
            self.practice.shadowing.analysis_loading = false;
            self.practice
                .shadowing
                .set_analyses(ref_analysis, Some(user_analysis));
            self.practice.shadowing.comparison = comparison;
            self.practice.shadowing.ref_notice = ref_notice;
        }
    }

    pub(crate) fn apply_shadowing_attempt_saved(&mut self, attempt: ShadowingAttempt) {
        self.practice.shadowing_attempts.insert(0, attempt.clone());
        self.practice.shadowing.recent_attempts.insert(0, attempt);
        self.practice.shadowing.recent_attempts.truncate(12);
    }
}
