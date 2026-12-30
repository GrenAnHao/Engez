use std::path::{Path, PathBuf};
use std::sync::Arc;

use antd_rune::prelude::NoticeKind;
use english_ai::{DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE, tts_cache_key, tts_cache_path};
use english_audio::{LocalTtsFailure, SpeakOrigin, TtsWorkerEvent};
use english_core::TtsMode;

use crate::events::AppEvent;
use crate::settings::{ActiveTtsPlayback, SettingsEvent, TtsInflightMap};
use crate::state::{AppState, now_utc_ms};

/// Converts low-level OpenAI TTS errors (which may embed raw JSON bodies with request IDs) into a
/// concise actionable Chinese reason plus a cooldown duration. Only unrecoverable endpoint/auth
/// errors (404 / 401 / 403) enter the long 10-minute cooldown; transient failures (429, timeout,
/// 5xx, network) were already retried automatically inside `AiClient` and return a 0 cooldown so
/// the next click can try again instead of falling back to local speech for a minute. Never
/// includes raw JSON braces.
pub fn friendly_tts_fallback_reason(err_text: &str) -> (String, i64) {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("404") || lower.contains("not_found_error") {
        (
            "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned(),
            10 * 60 * 1000,
        )
    } else if lower.contains("401")
        || lower.contains("403")
        || lower.contains("invalid_api_key")
        || lower.contains("unauthorized")
    {
        (
            "在线语音鉴权失败（请检查 API Key 与 TTS 权限），已自动回退本地语音".to_owned(),
            10 * 60 * 1000,
        )
    } else if lower.contains("429") || lower.contains("rate_limit") {
        (
            "在线语音请求过于频繁（限流），已自动回退本地语音".to_owned(),
            0,
        )
    } else if lower.contains("timeout") || lower.contains("timed out") || err_text.contains("超时")
    {
        ("在线语音请求超时，已自动回退本地语音".to_owned(), 0)
    } else if err_text.contains('{') {
        ("在线语音服务返回异常响应，已自动回退本地语音".to_owned(), 0)
    } else {
        let cleaned = err_text
            .split("({")
            .next()
            .unwrap_or(err_text)
            .split('{')
            .next()
            .unwrap_or("")
            .trim();
        let short: String = cleaned.chars().take(48).collect();
        if short.is_empty() {
            ("在线语音暂不可用，已自动回退本地语音".to_owned(), 0)
        } else {
            (
                format!("在线语音暂不可用（{short}），已自动回退本地语音"),
                0,
            )
        }
    }
}

impl AppState {
    // ─── Hybrid TTS (User-Triggered Only) ─────────────────────────────────

    pub fn speak_english(&mut self, text: &str) {
        self.speak_english_opt(text, None);
    }

    pub fn speak_english_line(&mut self, text: &str, line_idx: usize) {
        self.speak_english_opt(text, Some(line_idx));
    }

    pub(crate) fn openai_tts_voice_key(&self) -> String {
        let v = self.profile.openai_tts_voice.trim();
        if v.is_empty() {
            DEFAULT_TTS_VOICE.to_owned()
        } else {
            v.to_owned()
        }
    }

    pub(crate) fn openai_tts_model_key(&self) -> String {
        let m = self.profile.openai_tts_model.trim();
        if m.is_empty() {
            DEFAULT_TTS_MODEL.to_owned()
        } else {
            m.to_owned()
        }
    }

    /// Single neutral-speed cache path for OpenAI-compatible neural TTS.
    ///
    /// Both online playback and the shadowing reference player resolve cached files here so
    /// a cached MP3 is always synthesized at `speed = 1.0` and sped up only by the local player.
    pub(crate) fn openai_tts_cached_path(&self, text: &str) -> PathBuf {
        let mode_tag = format!("openai:{}", self.openai_tts_model_key());
        let key = tts_cache_key(&mode_tag, &self.openai_tts_voice_key(), 1.0, text);
        tts_cache_path(&self.paths.tts_cache_dir, &key)
    }

    fn speak_english_opt(&mut self, text: &str, line_idx: Option<usize>) {
        self.speak_english_opt_with_rate(text, line_idx, None);
    }

    /// Speaks English TTS at an explicit temporary rate without mutating profile `tts_rate` or material rate.
    pub fn speak_english_at_rate(&mut self, text: &str, rate: f64) {
        self.speak_english_opt_with_rate(text, None, Some(rate));
    }

    /// Returns `true` while an online neural TTS synthesis request for `cache_path` is already
    /// in flight.
    pub fn is_tts_inflight(&self, cache_path: &Path) -> bool {
        self.settings
            .tts_inflight
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(cache_path))
    }

    /// Handles an asynchronous `PlayerState::Failed` transition (or synchronous playback load error).
    ///
    /// When the failed file lives directly inside `cache/tts/` (non-symlink regular file), it is
    /// removed asynchronously so the broken cache cannot permanently silence that sentence, and
    /// playback falls back immediately to local TTS when fallback is still allowed. Files outside
    /// `cache/tts/` (e.g. user materials or recordings) are NEVER deleted.
    pub fn handle_audio_player_failure(&mut self, failed_path: PathBuf, err_msg: String) {
        self.practice.listening_is_playing = false;
        let is_tts_cache_file = is_owned_tts_cache_file(&self.paths.tts_cache_dir, &failed_path);
        if is_tts_cache_file {
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.audio_mut().unload_if_matches(&failed_path);
            }
            self.logger.warn(&format!(
                "corrupt TTS cache failed playback ({err_msg}): {}; removing and falling back to local TTS",
                failed_path.display()
            ));
            // Only spawn async removal if no fresh synthesis is already in flight for this exact
            // path (an in-flight synthesis will atomically overwrite it via `rename`).
            if !self.is_tts_inflight(&failed_path)
                && self
                    .settings
                    .tts_bad_cache_pending_delete
                    .insert(failed_path.clone())
            {
                let path_to_del = failed_path.clone();
                let tx = self.event_tx.clone();
                let waker = self.waker.clone();
                self.runtime.spawn(async move {
                    let path_for_io = path_to_del.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = std::fs::remove_file(&path_for_io);
                    })
                    .await;
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::TtsBadCacheCleaned(
                        path_to_del,
                    )));
                    if let Some(w) = waker {
                        w();
                    }
                });
            }

            let matched_active = self.settings.active_tts_playback.take().filter(|active| {
                active.cache_path == failed_path
                    || match (active.cache_path.canonicalize(), failed_path.canonicalize()) {
                        (Ok(a), Ok(b)) => a == b,
                        _ => false,
                    }
            });
            let base_notice = "检测到损坏的在线语音缓存，已自动清理并切换为本地语音".to_owned();
            self.settings.tts_state.notice = Some(base_notice.clone());
            self.toast_keyed("tts-bad-cache", NoticeKind::Warning, base_notice.clone());
            if let Some(active) = matched_active
                && self.settings.tts_fallback_allowed
            {
                let _ = self.speak_local_with_origin(
                    &active.text,
                    active.rate,
                    active.line_idx,
                    SpeakOrigin::BadCacheFallback { base_notice },
                );
            }
        } else {
            self.logger.warn(&format!(
                "audio playback failed for {} ({err_msg})",
                failed_path.display()
            ));
            self.messages.warning(format!("音频播放失败：{err_msg}"));
        }
    }

    fn speak_english_opt_with_rate(
        &mut self,
        text: &str,
        line_idx: Option<usize>,
        rate_override: Option<f64>,
    ) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let rate = rate_override
            .unwrap_or(self.profile.tts_rate)
            .clamp(0.5, 1.5);
        self.settings.tts_fallback_allowed = true;
        let tts_gen = self.settings.tts_play_guard.begin();

        match self.profile.tts_mode {
            TtsMode::Local => {
                self.speak_local_now(trimmed, rate, line_idx);
            }
            TtsMode::OpenAi => {
                let cache_path = self.openai_tts_cached_path(trimmed);
                let pending_delete = self
                    .settings
                    .tts_bad_cache_pending_delete
                    .contains(&cache_path);
                // While async bad-cache deletion is still in flight, fall back directly to local
                // TTS instead of launching a concurrent synthesis whose freshly written file could
                // be unlinked by the lagging `remove_file`.
                if pending_delete {
                    self.speak_local_now(trimmed, rate, line_idx);
                    return;
                }
                let on_cooldown = now_utc_ms() < self.settings.openai_tts_cooldown_until_ms;
                if cache_path.is_file() {
                    let file_len = std::fs::metadata(&cache_path).map(|m| m.len()).unwrap_or(0);
                    if file_len == 0 {
                        if on_cooldown {
                            if self
                                .settings
                                .tts_bad_cache_pending_delete
                                .insert(cache_path.clone())
                            {
                                let path_to_del = cache_path.clone();
                                let tx = self.event_tx.clone();
                                let waker = self.waker.clone();
                                self.runtime.spawn(async move {
                                    let path_for_io = path_to_del.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        if std::fs::metadata(&path_for_io)
                                            .is_ok_and(|m| m.len() == 0)
                                        {
                                            let _ = std::fs::remove_file(&path_for_io);
                                        }
                                    })
                                    .await;
                                    let _ = tx.send(AppEvent::Settings(
                                        SettingsEvent::TtsBadCacheCleaned(path_to_del),
                                    ));
                                    if let Some(w) = waker {
                                        w();
                                    }
                                });
                            }
                            self.speak_local_now(trimmed, rate, line_idx);
                            return;
                        }
                    } else {
                        self.stop_local_tts();
                        let play_res = self
                            .hybrid_audio
                            .lock()
                            .map_err(|e| e.to_string())
                            .and_then(|mut hybrid| {
                                hybrid.set_rate(rate);
                                hybrid
                                    .play_cached_file_with_line(&cache_path, line_idx)
                                    .map_err(|e| e.to_string())
                            });
                        match play_res {
                            Ok(_) => {
                                self.settings.active_tts_playback = Some(ActiveTtsPlayback {
                                    cache_path,
                                    text: trimmed.to_owned(),
                                    line_idx,
                                    rate,
                                });
                                self.settings.tts_state.notice = None;
                                self.settings.tts_state.active_line_idx = line_idx;
                                self.practice.listening_is_playing = true;
                            }
                            Err(e) => {
                                self.settings.active_tts_playback = Some(ActiveTtsPlayback {
                                    cache_path: cache_path.clone(),
                                    text: trimmed.to_owned(),
                                    line_idx,
                                    rate,
                                });
                                self.handle_audio_player_failure(cache_path, e);
                            }
                        }
                        return;
                    }
                }

                if on_cooldown {
                    self.speak_local_now(trimmed, rate, line_idx);
                    return;
                }

                // Deduplicate rapid repeat clicks for the exact same uncached sentence so we never
                // fire duplicate paid online synthesis requests, while keeping the latest
                // `(line_idx, play_gen)` for both success and fallback events.
                let already_inflight =
                    self.settings
                        .tts_inflight
                        .lock()
                        .ok()
                        .is_some_and(|mut map| {
                            map.insert(cache_path.clone(), (line_idx, tts_gen))
                                .is_some()
                        });
                if already_inflight {
                    return;
                }

                let inflight_map = Arc::clone(&self.settings.tts_inflight);
                let ai = Arc::clone(&self.ai);
                let tx = self.event_tx.clone();
                let waker = self.waker.clone();
                let text_owned = trimmed.to_owned();
                let voice_owned = self.openai_tts_voice_key();
                let model_owned = self.openai_tts_model_key();
                self.runtime.spawn(async move {
                    struct TtsInflightGuard {
                        map: Arc<std::sync::Mutex<TtsInflightMap>>,
                        key: PathBuf,
                        released: bool,
                    }
                    impl TtsInflightGuard {
                        fn take(&mut self) -> Option<(Option<usize>, u64)> {
                            self.released = true;
                            self.map.lock().ok().and_then(|mut m| m.remove(&self.key))
                        }
                    }
                    impl Drop for TtsInflightGuard {
                        fn drop(&mut self) {
                            if !self.released
                                && let Ok(mut guard) = self.map.lock()
                            {
                                guard.remove(&self.key);
                            }
                        }
                    }
                    let mut inflight_guard = TtsInflightGuard {
                        map: inflight_map,
                        key: cache_path.clone(),
                        released: false,
                    };

                    // Synthesize at neutral speed = 1.0 so cached MP3 works at every playback rate;
                    // local AudioController applies `rate` exactly once on playback.
                    let res = ai
                        .synthesize_speech_openai(
                            &text_owned,
                            Some(&voice_owned),
                            Some(&model_owned),
                            1.0,
                        )
                        .await;
                    match res {
                        Ok(bytes) => {
                            let path_for_write = cache_path.clone();
                            let write_ok = tokio::task::spawn_blocking(move || {
                                crate::paths::write_tts_cache_atomic(&path_for_write, &bytes)
                            })
                            .await
                            .is_ok_and(|r| r.is_ok());
                            // Release inflight slot before notifying UI so the file is already
                            // visible on disk (or failed cleanly) and latest `(line_idx, gen)` is
                            // atomically consumed on both success and failure.
                            let (eff_line_idx, eff_gen) =
                                inflight_guard.take().unwrap_or((line_idx, tts_gen));
                            if write_ok {
                                let _ =
                                    tx.send(AppEvent::Settings(SettingsEvent::TtsAudioCached {
                                        path: cache_path,
                                        text: text_owned,
                                        line_idx: eff_line_idx,
                                        play_gen: eff_gen,
                                    }));
                            } else {
                                let _ =
                                    tx.send(AppEvent::Settings(SettingsEvent::TtsFallbackLocal {
                                        text: text_owned,
                                        reason: "TTS 缓存写入失败，已自动切换为本地语音".to_owned(),
                                        line_idx: eff_line_idx,
                                    }));
                            }
                        }
                        Err(e) => {
                            let (eff_line_idx, _eff_gen) =
                                inflight_guard.take().unwrap_or((line_idx, tts_gen));
                            let (reason, _cooldown_ms) =
                                friendly_tts_fallback_reason(&e.to_string());
                            let _ = tx.send(AppEvent::Settings(SettingsEvent::TtsFallbackLocal {
                                text: text_owned,
                                reason,
                                line_idx: eff_line_idx,
                            }));
                        }
                    }
                    if let Some(w) = waker {
                        w();
                    }
                });
            }
        }
    }

    /// Requests a background refresh of the OS local TTS voice catalog, bypassing the 30s
    /// negative availability cooldown.
    pub fn refresh_local_tts_voices(&mut self) {
        self.settings.local_tts.client().refresh_voices(true);
    }

    pub(crate) fn stop_local_tts(&mut self) {
        let seq = self.settings.local_tts.client().stop();
        self.settings.local_tts_intent_seq = self.settings.local_tts_intent_seq.max(seq);
        self.settings.tts_state.local_tts_is_active = false;
        self.settings.tts_state.active_line_idx = None;
        self.settings.tts_state.active_word = None;
        self.settings.tts_state.active_sentence = None;
    }

    pub(crate) fn speak_local_with_origin(
        &mut self,
        text: &str,
        rate: f64,
        line_idx: Option<usize>,
        origin: SpeakOrigin,
    ) -> u64 {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return 0;
        }
        self.settings.active_tts_playback = None;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.pause_for_tts();
        }
        self.practice.listening_is_playing = false;
        match origin {
            SpeakOrigin::Single
            | SpeakOrigin::OnlineFallback { .. }
            | SpeakOrigin::BadCacheFallback { .. } => {
                self.settings.tts_state.active_line_idx = line_idx;
            }
            SpeakOrigin::Lines => {
                self.settings.tts_state.active_line_idx = Some(0);
            }
            SpeakOrigin::Drill => {}
        }
        let seq = self.settings.local_tts.client().speak(
            trimmed,
            line_idx,
            rate.clamp(0.5, 1.5),
            self.profile.local_tts_voice.clone(),
            origin,
        );
        self.settings.local_tts_intent_seq = self.settings.local_tts_intent_seq.max(seq);
        self.settings.tts_state.local_tts_is_active = true;
        self.settings.tts_state.active_word = None;
        self.settings.tts_state.active_sentence = None;
        seq
    }

    pub(crate) fn speak_lines_with_origin(
        &mut self,
        lines: &[String],
        rate: f64,
        origin: SpeakOrigin,
    ) -> u64 {
        if lines.is_empty() || !lines.iter().any(|l| !l.trim().is_empty()) {
            return 0;
        }
        self.settings.active_tts_playback = None;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.pause_for_tts();
        }
        self.practice.listening_is_playing = false;
        if matches!(origin, SpeakOrigin::Lines) {
            self.settings.tts_state.active_line_idx = Some(0);
        }
        let seq = self.settings.local_tts.client().enqueue_lines(
            lines.to_vec(),
            rate.clamp(0.5, 1.5),
            self.profile.local_tts_voice.clone(),
            origin,
        );
        self.settings.local_tts_intent_seq = self.settings.local_tts_intent_seq.max(seq);
        self.settings.tts_state.local_tts_is_active = true;
        self.settings.tts_state.active_word = None;
        self.settings.tts_state.active_sentence = None;
        seq
    }

    pub fn speak_local_now(&mut self, text: &str, rate: f64, line_idx: Option<usize>) {
        let _ = self.speak_local_with_origin(text, rate, line_idx, SpeakOrigin::Single);
    }

    pub fn speak_lines_queue(&mut self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        self.settings.tts_fallback_allowed = true;
        let _ = self.settings.tts_play_guard.begin();
        let rate = self.profile.tts_rate.clamp(0.5, 1.5);
        let _ = self.speak_lines_with_origin(lines, rate, SpeakOrigin::Lines);
    }

    fn format_single_local_tts_error(failure: &LocalTtsFailure) -> String {
        match failure {
            LocalTtsFailure::NoEnglishVoice => {
                "未检测到系统英文语音包。可在 Windows 设置 → 时间和语言 → 语音 中添加 English (US)，或在「成长与设置」切换 OpenAI 兼容神经语音。"
                    .to_owned()
            }
            LocalTtsFailure::SpeechUnavailable => {
                "本地系统语音合成服务不可用，可在「成长与设置」切换在线神经语音。".to_owned()
            }
            LocalTtsFailure::Failed(e) => format!("语音播报失败：{e}"),
        }
    }

    pub fn apply_local_tts_worker_event(&mut self, ev: TtsWorkerEvent) {
        match ev {
            TtsWorkerEvent::CatalogUpdated {
                available,
                english_voices,
            } => {
                self.settings.tts_state.local_tts_available = Some(available);
                self.settings.tts_state.local_tts_voices = english_voices;
                self.settings.tts_state.local_tts_voices_ready = true;
            }
            TtsWorkerEvent::PlaybackState {
                seq,
                active_line_idx,
                active_word,
                active_sentence,
                is_active,
            } => {
                if seq < self.settings.local_tts_intent_seq
                    || seq < self.settings.local_tts_last_applied_seq
                {
                    return;
                }
                self.settings.local_tts_last_applied_seq = seq;
                self.settings.tts_state.local_tts_is_active = is_active;
                self.settings.tts_state.active_word = active_word;
                self.settings.tts_state.active_sentence = active_sentence;
                if active_line_idx.is_some() || !self.practice.listening_is_playing {
                    self.settings.tts_state.active_line_idx = active_line_idx;
                }
            }
            TtsWorkerEvent::SpeakOutcome {
                seq,
                origin,
                result,
            } => {
                if seq < self.settings.local_tts_intent_seq {
                    return;
                }
                match result {
                    Ok(()) => {
                        if seq < self.settings.local_tts_notice_watermark_seq {
                            return;
                        }
                        match origin {
                            SpeakOrigin::Lines => {
                                self.settings.tts_state.notice = None;
                            }
                            SpeakOrigin::OnlineFallback { online_reason } => {
                                if self.settings.tts_state.notice.as_deref()
                                    != Some(online_reason.as_str())
                                {
                                    self.settings.tts_state.notice = Some(online_reason);
                                }
                            }
                            SpeakOrigin::BadCacheFallback { base_notice } => {
                                if self.settings.tts_state.notice.as_deref()
                                    != Some(base_notice.as_str())
                                {
                                    self.settings.tts_state.notice = Some(base_notice);
                                }
                            }
                            SpeakOrigin::Single | SpeakOrigin::Drill => {}
                        }
                    }
                    Err(failure) => {
                        self.settings.tts_state.local_tts_is_active = false;
                        self.settings.tts_state.active_word = None;
                        self.settings.tts_state.active_sentence = None;
                        if !self.practice.listening_is_playing {
                            self.settings.tts_state.active_line_idx = None;
                        }
                        if seq < self.settings.local_tts_notice_watermark_seq {
                            return;
                        }
                        match origin {
                            SpeakOrigin::OnlineFallback { online_reason } => {
                                let shown = format!("{online_reason}（本地语音引擎当前也不可用）");
                                if self.settings.tts_state.notice.as_deref() != Some(shown.as_str())
                                {
                                    self.settings.tts_state.notice = Some(shown.clone());
                                }
                                self.toast_keyed("tts-fallback", NoticeKind::Warning, shown);
                            }
                            SpeakOrigin::BadCacheFallback { base_notice } => {
                                let local_err = Self::format_single_local_tts_error(&failure);
                                let shown = format!("{base_notice}（{local_err}）");
                                if self.settings.tts_state.notice.as_deref() != Some(shown.as_str())
                                {
                                    self.settings.tts_state.notice = Some(shown.clone());
                                }
                                self.toast_keyed("tts-bad-cache", NoticeKind::Warning, shown);
                            }
                            SpeakOrigin::Lines => {
                                let msg = match failure {
                                    LocalTtsFailure::NoEnglishVoice
                                    | LocalTtsFailure::SpeechUnavailable => {
                                        "未检测到可用系统英文语音包，请安装 English 语音包或在设置中开启在线 TTS。"
                                            .to_owned()
                                    }
                                    LocalTtsFailure::Failed(e) => {
                                        format!("朗读队列启动失败：{e}")
                                    }
                                };
                                if self.settings.tts_state.notice.as_deref() != Some(msg.as_str()) {
                                    self.settings.tts_state.notice = Some(msg);
                                }
                            }
                            SpeakOrigin::Single | SpeakOrigin::Drill => {
                                let msg = Self::format_single_local_tts_error(&failure);
                                if self.settings.tts_state.notice.as_deref() != Some(msg.as_str()) {
                                    self.settings.tts_state.notice = Some(msg);
                                }
                            }
                        }
                    }
                }
            }
            TtsWorkerEvent::PlaybackFailed { seq, message } => {
                if seq < self.settings.local_tts_intent_seq {
                    return;
                }
                self.settings.tts_state.local_tts_is_active = false;
                self.settings.tts_state.active_word = None;
                self.settings.tts_state.active_sentence = None;
                if !self.practice.listening_is_playing {
                    self.settings.tts_state.active_line_idx = None;
                }
                if seq < self.settings.local_tts_notice_watermark_seq {
                    return;
                }
                let msg = format!("语音播报异常：{message}");
                if self.settings.tts_state.notice.as_deref() != Some(msg.as_str()) {
                    self.settings.tts_state.notice = Some(msg);
                }
            }
        }
    }

    pub fn stop_all_audio(&mut self) {
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.stop_all();
        }
        self.practice.listening_is_playing = false;
        self.settings.active_tts_playback = None;
        self.settings.tts_state.active_line_idx = None;
        self.settings.tts_state.active_word = None;
        self.settings.tts_state.active_sentence = None;
        self.settings.tts_fallback_allowed = false;
        self.settings.tts_play_guard.invalidate();
    }
}

/// Returns `true` iff `candidate` is an existing non-symlink regular file directly inside
/// `tts_cache_dir`. Ensures bad-cache self-healing can never delete user recordings, materials,
/// or symlink targets, and does not misreport already-deleted (`ENOENT`) cache files as corrupt.
fn is_owned_tts_cache_file(tts_cache_dir: &Path, candidate: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(candidate) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    match (tts_cache_dir.canonicalize(), candidate.canonicalize()) {
        (Ok(dir_c), Ok(file_c)) => file_c.parent() == Some(dir_c.as_path()),
        _ => candidate.parent() == Some(tts_cache_dir),
    }
}

#[cfg(test)]
mod local_tts_unit_tests {
    use std::rc::Rc;

    use antd_rune::prelude::DesktopHost;
    use english_ai::AiConfig;
    use english_audio::{LocalTtsFailure, SpeakOrigin, TtsWorkerEvent};

    use crate::paths::AppPaths;
    use crate::state::AppState;

    #[test]
    fn local_tts_worker_events_respect_intent_seq_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);

        state.settings.local_tts_intent_seq = 10;
        state.settings.local_tts_last_applied_seq = 10;
        state.settings.tts_state.active_line_idx = Some(2);
        state.settings.tts_state.local_tts_is_active = true;
        state.settings.tts_state.notice = None;

        // Stale PlaybackState / SpeakOutcome / PlaybackFailed with seq < intent_seq must be dropped.
        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackState {
            seq: 9,
            active_line_idx: Some(0),
            active_word: Some(0..4),
            active_sentence: Some(0..10),
            is_active: false,
        });
        assert_eq!(state.settings.tts_state.active_line_idx, Some(2));
        assert!(state.settings.tts_state.local_tts_is_active);
        assert_eq!(state.settings.tts_state.active_word, None);

        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 9,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::SpeechUnavailable),
        });
        assert_eq!(state.settings.tts_state.notice, None);

        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackFailed {
            seq: 9,
            message: "stale failure".to_owned(),
        });
        assert_eq!(state.settings.tts_state.notice, None);

        // Matching current intent seq updates state and notice cleanly.
        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackState {
            seq: 10,
            active_line_idx: Some(4),
            active_word: Some(1..5),
            active_sentence: Some(0..12),
            is_active: true,
        });
        assert_eq!(state.settings.tts_state.active_line_idx, Some(4));
        assert_eq!(state.settings.tts_state.active_word, Some(1..5));
        assert!(state.settings.tts_state.local_tts_is_active);

        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 10,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::NoEnglishVoice),
        });
        assert!(
            state
                .settings
                .tts_state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("未检测到系统英文语音包"))
        );
        assert!(!state.settings.tts_state.local_tts_is_active);

        // Notice watermark suppresses stale notices while allowing PlaybackState completion.
        state.settings.local_tts_intent_seq = 12;
        state.settings.local_tts_last_applied_seq = 12;
        state.settings.local_tts_notice_watermark_seq = 15;
        state.settings.tts_state.local_tts_is_active = true;
        state.settings.tts_state.active_line_idx = Some(3);
        state.settings.tts_state.notice = None;
        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 12,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::SpeechUnavailable),
        });
        assert_eq!(
            state.settings.tts_state.notice, None,
            "stale notice below notice_watermark must be suppressed"
        );
        assert!(!state.settings.tts_state.local_tts_is_active);

        state.settings.tts_state.local_tts_is_active = true;
        state.settings.tts_state.active_line_idx = Some(3);
        state.settings.tts_state.active_word = Some(0..3);
        state.settings.tts_state.active_sentence = Some(0..8);
        state.stop_local_tts();
        assert!(!state.settings.tts_state.local_tts_is_active);
        assert_eq!(state.settings.tts_state.active_line_idx, None);
        assert_eq!(state.settings.tts_state.active_word, None);
        assert_eq!(state.settings.tts_state.active_sentence, None);
    }
}
