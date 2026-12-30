use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use english_core::{
    Card, CardType, CurriculumUnit, DictationDiff, Item, ItemKind, ListeningCardFront,
    ListeningDrillKind, Material, MaterialSourceType, MistakeSource, Segment, compare_dictation,
    infer_card_type, normalize_tokens, parse_subtitles,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AppEvent, ErrorScope};
use crate::practice::PracticeEvent;
use crate::state::{
    AppState, MyMaterialsTab, NavRoute, PracticeTab, SegmentPracticeStatus, now_utc_ms,
};

/// Builds up to 4 distinct Chinese translation choices for a listening line and
/// deterministically shuffles them so the correct option is not fixed at index 0.
pub fn graded_listening_choice_options(
    unit: &CurriculumUnit,
    target_idx: usize,
    all_units: &[CurriculumUnit],
) -> Vec<String> {
    let Some(target_line) = unit.payload.lines.get(target_idx) else {
        return Vec::new();
    };
    let mut opts = vec![target_line.translation.clone()];
    for other in &unit.payload.lines {
        if opts.len() >= 4 {
            break;
        }
        if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
            opts.push(other.translation.clone());
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr == unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr != unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 2 {
        return opts;
    }

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in unit.id.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= u64::from(b':');
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for b in target_idx.to_le_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let mut rng = if hash == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        hash
    };
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    // Warm up xorshift state for better distribution across sequential line indices.
    let _ = next_u64();
    let _ = next_u64();
    for i in (1..opts.len()).rev() {
        let j = (next_u64() as usize) % (i + 1);
        opts.swap(i, j);
    }
    opts
}

/// Masks the middle word of a sentence while preserving outer punctuation.
/// Returns `(masked_sentence, missing_core_word)`.
pub fn graded_listening_cloze_mask(sentence: &str) -> (String, String) {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if words.len() < 3 {
        return (sentence.to_owned(), String::new());
    }
    let mask_idx = words.len() / 2;
    let mut missing = String::new();
    let masked = words
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            if i != mask_idx {
                return w.to_owned();
            }
            let start = w.find(|c: char| c.is_ascii_alphanumeric()).unwrap_or(0);
            let end = w
                .rfind(|c: char| c.is_ascii_alphanumeric())
                .map(|idx| idx + w[idx..].chars().next().map(char::len_utf8).unwrap_or(1))
                .unwrap_or(w.len());
            if start < end {
                let prefix = &w[..start];
                let core = &w[start..end];
                let suffix = &w[end..];
                missing = core.to_owned();
                format!("{prefix}_____{suffix}")
            } else {
                missing = w.to_owned();
                "_____".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (masked, missing)
}

pub fn resolve_graded_listening_target(
    drill_mode: ListeningDrillKind,
    line_text: &str,
    attempt: &str,
) -> String {
    if drill_mode != ListeningDrillKind::Cloze {
        return line_text.to_owned();
    }
    let (_, missing) = graded_listening_cloze_mask(line_text);
    if !missing.is_empty() && compare_dictation(&missing, attempt).passed {
        return missing;
    }
    if compare_dictation(line_text, attempt).passed {
        return line_text.to_owned();
    }
    if !missing.is_empty()
        && normalize_tokens(attempt).len() <= normalize_tokens(&missing).len().max(1)
    {
        return missing;
    }
    line_text.to_owned()
}

#[derive(Debug, Clone)]
pub struct GradedListeningState {
    pub unit_id: Option<String>,
    pub drill_mode: ListeningDrillKind,
    pub blind_mode: bool,
    pub active_line_idx: Option<usize>,
    pub dictation_edit: TextEdit,
    pub choice_selected: Option<String>,
    pub line_status: HashMap<usize, SegmentPracticeStatus>,
    pub last_attempt_by_line: HashMap<usize, (String, String)>,
    pub last_recording_path: Option<PathBuf>,
}

impl Default for GradedListeningState {
    fn default() -> Self {
        Self {
            unit_id: None,
            drill_mode: ListeningDrillKind::Cloze,
            blind_mode: false,
            active_line_idx: Some(0),
            dictation_edit: TextEdit::default(),
            choice_selected: None,
            line_status: HashMap::new(),
            last_attempt_by_line: HashMap::new(),
            last_recording_path: None,
        }
    }
}

impl AppState {
    pub(crate) fn apply_material_created(&mut self, mat: Material) {
        self.loading_hint = None;
        self.practice.active_material_id = Some(mat.id);
        self.practice.reader_import_open = false;
        self.practice.materials.retain(|m| m.id != mat.id);
        self.practice.materials.insert(0, mat.clone());
        self.rebuild_ordered_segments_cache();
        self.practice.material_title_edit = TextEdit::default();
        self.practice.material_paste_edit = TextEdit::default();
        self.messages.success(format!("已创建材料：{}", mat.title));
        self.invalidate_inflight_full_refreshes();
        self.refresh_all();
    }

    pub(crate) fn apply_segments_loaded(&mut self, material_id: Uuid, segments: Vec<Segment>) {
        self.practice
            .segments_by_material
            .insert(material_id, segments.clone());
        self.rebuild_ordered_segments_cache();
        if self.practice.listening_material_id == Some(material_id) {
            self.practice.listening_segments = segments;
        }
    }

    pub(crate) fn apply_listening_imported(&mut self, material: Material, segments: Vec<Segment>) {
        self.loading_hint = None;
        self.practice.listening_import_open = false;
        self.practice.listening_material_id = Some(material.id);
        self.practice.listening_segments = segments.clone();
        self.practice.materials.retain(|m| m.id != material.id);
        self.practice.materials.insert(0, material.clone());
        self.practice
            .segments_by_material
            .insert(material.id, segments);
        self.rebuild_ordered_segments_cache();
        self.practice.listening_import_title_edit = TextEdit::default();
        self.practice.listening_import_audio_path = None;
        self.practice.listening_import_sub_path = None;
        self.practice.listening_active_segment_id = None;
        self.practice.listening_dictating_segment_id = None;
        self.practice.listening_duration_ms = material.duration_ms.unwrap_or(0).max(0) as u64;
        self.messages
            .success(format!("已导入听力材料：{}", material.title));
        self.invalidate_inflight_full_refreshes();
        self.refresh_all();
    }

    pub(crate) fn apply_dictation_card_created(&mut self, segment_id: Uuid, diff: DictationDiff) {
        self.practice
            .listening_segment_status
            .insert(segment_id, SegmentPracticeStatus::Failed(diff));
        self.messages
            .warning("听写有误，已自动生成 listening 复习卡片");
        self.refresh_cards_and_stats();
    }

    pub fn create_text_material(&mut self, title: String, raw_text: String) {
        let title = title.trim().to_owned();
        let raw_text = raw_text.trim().to_owned();
        if raw_text.is_empty() {
            self.last_error = Some((ErrorScope::Reader, "正文内容不能为空".to_owned(), false));
            self.messages.warning("请先输入或粘贴文章正文");
            return;
        }
        let title = if title.is_empty() {
            "未命名文章".to_owned()
        } else {
            title
        };
        let now_ms = now_utc_ms();
        let mat = Material {
            id: Uuid::new_v4(),
            title,
            source_type: MaterialSourceType::Article,
            source_uri: None,
            raw_text: Some(raw_text),
            audio_path: None,
            duration_ms: None,
            created_at: now_ms,
            updated_at: now_ms,
        };
        self.insert_material_async(mat);
    }

    pub fn import_text_file(&mut self, path: &Path) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let path = path.to_path_buf();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Material, String> {
                let raw_text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("读取文件失败 {}: {e}", path.display()))?;
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("导入文章")
                    .to_owned();
                let now_ms = now_utc_ms();
                let mat = Material {
                    id: Uuid::new_v4(),
                    title,
                    source_type: MaterialSourceType::Article,
                    source_uri: Some(path.to_string_lossy().into_owned()),
                    raw_text: Some(raw_text),
                    audio_path: None,
                    duration_ms: None,
                    created_at: now_ms,
                    updated_at: now_ms,
                };
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_material(&mat).map_err(|e| e.to_string())?;
                Ok(mat)
            })
            .await;

            match res {
                Ok(Ok(mat)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::MaterialCreated(
                        Box::new(mat),
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: e.to_string(),
                        retryable: false,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    fn insert_material_async(&self, mat: Material) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Material, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_material(&mat).map_err(|e| e.to_string())?;
                Ok(mat)
            })
            .await;
            match res {
                Ok(Ok(mat)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::MaterialCreated(
                        Box::new(mat),
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn set_reader_selection(&mut self, text: String, context: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            self.practice.selection_popover_open = false;
            return;
        }
        let ctx = if context.trim().is_empty() {
            trimmed.clone()
        } else {
            context.trim().to_owned()
        };
        self.practice.selected_text = trimmed.clone();
        self.practice.selected_context = ctx;
        self.lexicon.draft_source_material_id = self.practice.active_material_id;
        self.lexicon.draft_card_type = infer_card_type(&trimmed);
        self.practice.selection_popover_open = true;
    }

    pub fn import_audio_and_subtitles(
        &mut self,
        title: String,
        audio_src: PathBuf,
        subtitle_src: PathBuf,
    ) {
        let storage = Arc::clone(&self.storage);
        let paths = self.paths.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.loading_hint = Some("正在导入音频与字幕...".to_owned());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(Material, Vec<Segment>, PathBuf), String> {
                    let sub_raw = std::fs::read_to_string(&subtitle_src)
                        .map_err(|e| format!("读取字幕失败 {}: {e}", subtitle_src.display()))?;
                    let mat_id = Uuid::new_v4();
                    let segments = parse_subtitles(mat_id, &sub_raw)
                        .map_err(|e| format!("字幕解析失败: {e}"))?;
                    let copied_audio = paths
                        .copy_audio_into_app_dir(&audio_src)
                        .map_err(|e| format!("复制音频失败 {}: {e}", audio_src.display()))?;
                    let duration_ms = segments.last().map(|s| s.end_ms).unwrap_or(0);
                    let final_title = if title.trim().is_empty() {
                        audio_src
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("听力材料")
                            .to_owned()
                    } else {
                        title.trim().to_owned()
                    };
                    let now_ms = now_utc_ms();
                    let mat = Material {
                        id: mat_id,
                        title: final_title,
                        source_type: MaterialSourceType::Audio,
                        source_uri: Some(audio_src.to_string_lossy().into_owned()),
                        raw_text: None,
                        audio_path: Some(copied_audio.to_string_lossy().into_owned()),
                        duration_ms: Some(duration_ms),
                        created_at: now_ms,
                        updated_at: now_ms,
                    };

                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.insert_material(&mat).map_err(|e| e.to_string())?;
                    st.replace_segments(mat_id, &segments)
                        .map_err(|e| e.to_string())?;
                    Ok((mat, segments, copied_audio))
                },
            )
            .await;

            match res {
                Ok(Ok((material, segments, copied_audio))) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::ListeningImported {
                        material: Box::new(material),
                        segments,
                        copied_audio,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message: e.to_string(),
                        retryable: false,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn select_listening_material(&mut self, material_id: Uuid) {
        // Never autoplay on selection; playback is strictly user-triggered.
        self.practice.listening_material_id = Some(material_id);
        self.practice.listening_active_segment_id = None;
        self.practice.listening_dictating_segment_id = None;
        self.practice.listening_position_ms = 0;
        self.practice.listening_is_playing = false;
        if let Some(mat) = self.practice.materials.iter().find(|m| m.id == material_id) {
            self.practice.listening_duration_ms = mat.duration_ms.unwrap_or(0).max(0) as u64;
        }
        if let Some(segs) = self.practice.segments_by_material.get(&material_id) {
            self.practice.listening_segments = segs.clone();
        } else {
            self.practice.listening_segments.clear();
            let storage = Arc::clone(&self.storage);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            self.runtime.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.segments_by_material(material_id)
                        .map_err(|e| e.to_string())
                })
                .await;
                if let Ok(Ok(segments)) = res {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::SegmentsLoaded {
                        material_id,
                        segments,
                    }));
                    if let Some(w) = waker {
                        w();
                    }
                }
            });
        }
    }

    pub fn play_listening_segment(&mut self, segment_id: Uuid) {
        let Some(mat_id) = self.practice.listening_material_id else {
            return;
        };
        let Some(mat) = self.practice.materials.iter().find(|m| m.id == mat_id) else {
            return;
        };
        let Some(audio_path) = mat.audio_path.as_deref() else {
            self.messages.warning("当前材料未关联音频文件");
            return;
        };
        let Some(seg) = self
            .practice
            .listening_segments
            .iter()
            .find(|s| s.id == segment_id)
            .cloned()
        else {
            return;
        };

        self.practice.listening_active_segment_id = Some(segment_id);
        let path = PathBuf::from(audio_path);
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            let need_load = audio.current_path() != Some(path.as_path());
            if need_load && let Err(e) = audio.load_audio(&path) {
                self.last_error = Some((ErrorScope::Listening, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(f64::from(self.practice.listening_material_rate));
            audio.play_segment(
                seg.start_ms.max(0) as u64,
                seg.end_ms.max(0) as u64,
                self.practice.listening_loop,
            );
            self.practice.listening_is_playing = true;
            self.practice.listening_position_ms = seg.start_ms.max(0) as u64;
        }
    }

    pub fn toggle_listening_play_pause(&mut self) {
        let mut started_file = false;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if audio.is_playing() {
                audio.pause();
                self.practice.listening_is_playing = false;
            } else if audio.current_path().is_some() {
                audio.play();
                self.practice.listening_is_playing = true;
                started_file = true;
            }
        }
        if started_file {
            self.stop_local_tts();
        }
    }

    /// Adjusts listening material playback rate only (never modifies TTS rate).
    pub fn set_listening_material_rate(&mut self, rate: f32) {
        let clamped = rate.clamp(0.5, 1.5);
        self.practice.listening_material_rate = clamped;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_rate(f64::from(clamped));
        }
    }

    pub fn commit_listening_material_rate_preference(&mut self, rate: f32) {
        let rounded = (rate.clamp(0.5, 1.5) * 100.0).round() / 100.0;
        self.set_listening_material_rate(rounded);
        let rounded_f64 = f64::from(rounded);
        if (self.profile.listening_material_rate - rounded_f64).abs() < 1e-4 {
            return;
        }
        let mut prof = self.profile.clone();
        prof.listening_material_rate = rounded_f64;
        prof.updated_at = now_utc_ms();
        self.profile.listening_material_rate = rounded_f64;
        self.save_learner_profile_opts(
            prof,
            false,
            Some(format!("已保存听力材料语速 {:.2}×", rounded_f64)),
            false,
        );
    }

    pub fn set_listening_loop(&mut self, looping: bool) {
        self.practice.listening_loop = looping;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_loop_segment(looping);
        }
    }

    pub fn seek_listening_ms(&mut self, ms: i64) {
        let target = ms.max(0) as u64;
        self.practice.listening_position_ms = target;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().seek(target);
        }
    }

    pub fn submit_listening_dictation(&mut self, segment_id: Uuid, attempt: String) {
        let Some(mat_id) = self.practice.listening_material_id else {
            return;
        };
        let Some(mat) = self
            .practice
            .materials
            .iter()
            .find(|m| m.id == mat_id)
            .cloned()
        else {
            return;
        };
        let Some(seg) = self
            .practice
            .listening_segments
            .iter()
            .find(|s| s.id == segment_id)
            .cloned()
        else {
            return;
        };

        self.practice
            .listening_dictation_last_attempt
            .insert(segment_id, attempt.clone());
        let diff = compare_dictation(&seg.text, &attempt);
        if diff.passed {
            self.practice
                .listening_segment_status
                .insert(segment_id, SegmentPracticeStatus::Passed);
            self.messages.success("听写正确！");
            return;
        }

        let audio_path = mat.audio_path.clone().unwrap_or_default();
        let front_json = match (ListeningCardFront {
            material_id: mat.id,
            segment_id: Some(seg.id),
            audio_path,
            start_ms: seg.start_ms.max(0) as u64,
            end_ms: seg.end_ms.max(0) as u64,
        })
        .to_json()
        {
            Ok(j) => j,
            Err(e) => {
                self.messages.error(e.to_string());
                return;
            }
        };

        let now_ms = now_utc_ms();
        let listening_mistake = crate::state_mistakes::new_mistake(
            attempt,
            seg.text.clone(),
            Some("听写错误".to_owned()),
            MistakeSource::Listening,
            Some(mat.id),
            None,
            None,
            None,
            now_ms,
        );
        self.capture_mistake_async(listening_mistake, None, Some(segment_id));

        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::ListeningClip,
            text: seg.text.clone(),
            translation: seg.translation.clone(),
            note: Some(format!("听写缺失: {}", diff.missing_words.join(", "))),
            source_material_id: Some(mat.id),
            source_segment_id: Some(seg.id),
            tags: Some("listening".to_owned()),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Listening,
            front: front_json,
            back: seg.text,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };

        self.practice
            .listening_segment_status
            .insert(segment_id, SegmentPracticeStatus::Failed(diff.clone()));

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Card, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok(card)
            })
            .await;
            match res {
                Ok(Ok(card)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::DictationCardCreated {
                        segment_id,
                        card: Box::new(card),
                        diff,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn override_listening_dictation_passed(&mut self, segment_id: Uuid) {
        self.practice
            .listening_segment_status
            .insert(segment_id, SegmentPracticeStatus::Passed);
        self.messages.success("已手动标记本句听写通过");
    }

    pub fn open_listening_from_plan(&mut self, material_id: Uuid, segment_id: Uuid) {
        self.my_materials_tab = MyMaterialsTab::Listening;
        self.navigate(NavRoute::Practice(PracticeTab::MyMaterials));
        self.select_listening_material(material_id);
        self.practice.listening_active_segment_id = Some(segment_id);
    }

    pub fn accept_graded_listening_override(&mut self, line_idx: usize) {
        self.practice
            .graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Passed);
        self.messages.success("已忽略小错并标为通过");
    }

    pub fn submit_graded_listening_attempt(
        &mut self,
        unit: &CurriculumUnit,
        line_idx: usize,
        attempt: String,
    ) {
        let Some(line) = unit.payload.lines.get(line_idx).cloned() else {
            return;
        };
        let target = resolve_graded_listening_target(
            self.practice.graded_listening.drill_mode,
            &line.text,
            &attempt,
        );
        self.practice
            .graded_listening
            .last_attempt_by_line
            .insert(line_idx, (attempt.clone(), target.clone()));
        let diff = compare_dictation(&target, &attempt);
        if diff.passed {
            self.practice
                .graded_listening
                .line_status
                .insert(line_idx, SegmentPracticeStatus::Passed);
            self.messages.success("听写准确！");
            return;
        }
        self.practice
            .graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Failed(diff.clone()));

        let now_ms = now_utc_ms();
        let listening_mistake = crate::state_mistakes::new_mistake(
            attempt,
            target,
            Some("听写错误".to_owned()),
            MistakeSource::Listening,
            None,
            None,
            None,
            None,
            now_ms,
        );
        self.capture_mistake_async(listening_mistake, Some(line_idx), None);

        let front = ListeningCardFront {
            material_id: Uuid::nil(),
            segment_id: None,
            audio_path: String::new(),
            start_ms: 0,
            end_ms: 0,
        };
        let front_json = front.to_json().unwrap_or_else(|_| "{}".to_owned());
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::ListeningClip,
            text: line.text.clone(),
            translation: Some(line.translation.clone()),
            note: Some(format!(
                "单元 {} 听写缺失: {}",
                unit.title,
                diff.missing_words.join(", ")
            )),
            source_material_id: None,
            source_segment_id: None,
            tags: Some(format!("listening,{}", unit.cefr)),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Listening,
            front: front_json,
            back: line.text,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Card, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.with_transaction(|st| {
                    st.insert_item(&item)?;
                    st.insert_card(&card)?;
                    Ok(card)
                })
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(card)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::DictationCardCreated {
                        segment_id: Uuid::nil(),
                        card: Box::new(card),
                        diff,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }
}
