use std::collections::HashMap;
use std::sync::Arc;

use english_audio::PhonemeAudioStore;
use english_core::{
    DiagnosticSummary, LexiconEntry, MinimalPairDrillKind, MinimalPairPack, MinimalPairQueueMode,
    MinimalPairSession, MistakeErrorTag, MistakeSource, PhonemeConfusionStat, PhonemeEntry,
    PhonemeMasteryStatus, PhonemeProgress, PhoneticsDiagnosticEngine, PhoneticsDiagnosticRecord,
    canonical_pair_key, curated_to_item, generate_minimal_pairs,
};
use english_storage::seeds;
use uuid::Uuid;

use crate::events::{AppEvent, ErrorScope};
use crate::practice::PracticeEvent;
use crate::state::{AppState, NavRoute, PracticeTab, now_utc_ms};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhoneticsSubTab {
    #[default]
    Chart,
    MinimalPairs,
    Shadowing,
    Diagnostic,
}

impl PhoneticsSubTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Chart => "chart",
            Self::MinimalPairs => "minimal_pairs",
            Self::Shadowing => "shadowing",
            Self::Diagnostic => "diagnostic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhonemeChartTab {
    #[default]
    Vowels,
    Consonants,
}

impl PhonemeChartTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Vowels => "vowels",
            Self::Consonants => "consonants",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VowelChartMode {
    #[default]
    Monophthongs,
    Diphthongs,
}

impl VowelChartMode {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Monophthongs => "monophthongs",
            Self::Diphthongs => "diphthongs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MinimalPairSourceTab {
    #[default]
    CuratedPacks,
    CustomPair,
    WeakReview,
}

impl MinimalPairSourceTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::CuratedPacks => "packs",
            Self::CustomPair => "custom",
            Self::WeakReview => "weak",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PhoneticsState {
    pub sub_tab: PhoneticsSubTab,
    pub chart_tab: PhonemeChartTab,
    pub vowel_mode: VowelChartMode,
    pub cn_priority_only: bool,
    pub selected_phoneme_id: String,
    pub audio_extract_started: bool,
    pub audio_ready: bool,
    pub audio_notice: Option<String>,
    pub drill_rate: f64,
    pub drill_kind: MinimalPairDrillKind,
    pub pair_source_tab: MinimalPairSourceTab,
    pub custom_phoneme_a: String,
    pub custom_phoneme_b: String,
    pub custom_empty_notice: Option<String>,
    pub session: Option<MinimalPairSession>,
    pub diagnostic_engine: Option<PhoneticsDiagnosticEngine>,
    pub diagnostic_summary: Option<DiagnosticSummary>,
    pub diagnostic_full_mode: bool,
    pub kickstart_opted_in: bool,
    pub progress_by_id: HashMap<String, PhonemeProgress>,
    pub confusions: Vec<PhonemeConfusionStat>,
    pub diagnostics: Vec<PhoneticsDiagnosticRecord>,
}

impl Default for PhoneticsState {
    fn default() -> Self {
        Self {
            sub_tab: PhoneticsSubTab::Chart,
            chart_tab: PhonemeChartTab::Vowels,
            vowel_mode: VowelChartMode::Monophthongs,
            cn_priority_only: false,
            selected_phoneme_id: "ih".to_owned(),
            audio_extract_started: false,
            audio_ready: false,
            audio_notice: None,
            drill_rate: 1.0,
            drill_kind: MinimalPairDrillKind::AbChoice,
            pair_source_tab: MinimalPairSourceTab::CuratedPacks,
            custom_phoneme_a: "ih".to_owned(),
            custom_phoneme_b: "iy".to_owned(),
            custom_empty_notice: None,
            session: None,
            diagnostic_engine: None,
            diagnostic_summary: None,
            diagnostic_full_mode: false,
            kickstart_opted_in: false,
            progress_by_id: HashMap::new(),
            confusions: Vec::new(),
            diagnostics: Vec::new(),
        }
    }
}

impl PhoneticsState {
    pub fn mastered_count(&self) -> usize {
        self.progress_by_id
            .values()
            .filter(|p| p.status == PhonemeMasteryStatus::Mastered)
            .count()
    }

    pub fn practiced_count(&self) -> usize {
        self.progress_by_id
            .values()
            .filter(|p| p.status != PhonemeMasteryStatus::Unseen)
            .count()
    }

    pub fn status_of(&self, phoneme_id: &str) -> PhonemeMasteryStatus {
        self.progress_by_id
            .get(phoneme_id)
            .map(|p| p.status)
            .unwrap_or(PhonemeMasteryStatus::Unseen)
    }

    pub fn latest_weak_packs(&self) -> &[String] {
        if let Some(ref sum) = self.diagnostic_summary {
            return &sum.weak_pack_ids;
        }
        self.diagnostics
            .first()
            .map(|d| d.weak_packs.as_slice())
            .unwrap_or(&[])
    }
}

impl AppState {
    pub fn phoneme_catalog(&self) -> &'static [PhonemeEntry] {
        seeds::phoneme_catalog()
    }

    pub fn minimal_pair_packs(&self) -> &'static [MinimalPairPack] {
        seeds::minimal_pair_packs()
    }

    pub fn find_phoneme(&self, id: &str) -> Option<&'static PhonemeEntry> {
        self.phoneme_catalog().iter().find(|p| p.id == id)
    }

    pub fn ensure_phonetics_audio_extracted(&mut self) {
        if self.practice.phonetics.audio_extract_started {
            return;
        }
        self.practice.phonetics.audio_extract_started = true;
        let target = self.paths.phonetics_audio_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res =
                tokio::task::spawn_blocking(move || PhonemeAudioStore::ensure_extracted(&target))
                    .await;
            match res {
                Ok(Ok(_report)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::PhoneticsAudioReady {
                        ready: true,
                        notice: None,
                    }));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::PhoneticsAudioReady {
                        ready: false,
                        notice: Some(format!("真人音素音频准备失败，将自动回退例词朗读：{e}")),
                    }));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::PhoneticsAudioReady {
                        ready: false,
                        notice: Some(format!("音素音频解压任务异常：{e}")),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn open_phonetics_sub_tab(&mut self, sub_tab: PhoneticsSubTab) {
        self.practice.phonetics.sub_tab = sub_tab;
        self.open_practice(PracticeTab::Phonetics);
    }

    pub fn select_and_play_phoneme(&mut self, phoneme_id: &str) {
        let Some(entry) = self.find_phoneme(phoneme_id) else {
            return;
        };
        self.practice.phonetics.selected_phoneme_id = entry.id.clone();
        if entry.category.is_vowel() {
            self.practice.phonetics.chart_tab = PhonemeChartTab::Vowels;
            self.practice.phonetics.vowel_mode =
                if entry.category == english_core::PhonemeCategory::Diphthong {
                    VowelChartMode::Diphthongs
                } else {
                    VowelChartMode::Monophthongs
                };
        } else {
            self.practice.phonetics.chart_tab = PhonemeChartTab::Consonants;
        }
        self.play_phoneme_only(phoneme_id);
    }

    pub fn play_phoneme_only(&mut self, phoneme_id: &str) {
        let Some(entry) = self.find_phoneme(phoneme_id) else {
            return;
        };
        self.ensure_phonetics_audio_extracted();
        let clip_path = PhonemeAudioStore::clip_path(&self.paths.phonetics_audio_dir, &entry.id);
        let fallback_word = entry
            .examples
            .first()
            .map(|e| e.word.clone())
            .unwrap_or_else(|| entry.id.clone());

        let played_file = if clip_path.is_file()
            && let Ok(mut hybrid) = self.hybrid_audio.lock()
        {
            hybrid
                .audio_mut()
                .set_rate(self.practice.phonetics.drill_rate);
            hybrid.play_phoneme_clip_file(&clip_path)
        } else {
            false
        };
        if played_file {
            self.stop_local_tts();
            self.practice.listening_is_playing = true;
        } else {
            let rate = self.practice.phonetics.drill_rate;
            self.speak_local_with_origin(
                &fallback_word,
                rate,
                None,
                english_audio::SpeakOrigin::Drill,
            );
            self.messages
                .info(format!("音素音频暂不可用，已回退示范例词：{fallback_word}"));
        }

        // Persist play count asynchronously.
        let pid = entry.id.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.record_phoneme_play(&pid, now_utc_ms())
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(prog)) => {
                    let _ = tx.send(AppEvent::Practice(
                        PracticeEvent::PhoneticsProgressUpdated {
                            progress: vec![prog],
                            confusion: None,
                        },
                    ));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("音素播放次数保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("音素播放次数后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn set_phoneme_mastery_status(&mut self, phoneme_id: &str, status: PhonemeMasteryStatus) {
        let pid = phoneme_id.to_owned();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.set_phoneme_status(&pid, status, now_utc_ms())
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(prog)) => {
                    let _ = tx.send(AppEvent::Practice(
                        PracticeEvent::PhoneticsProgressUpdated {
                            progress: vec![prog],
                            confusion: None,
                        },
                    ));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("音素掌握度保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("音素掌握度后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn set_phonetics_rate(&mut self, rate: f64) {
        self.practice.phonetics.drill_rate = rate.clamp(0.5, 1.5);
    }

    pub fn set_minimal_pair_drill_kind(&mut self, kind: MinimalPairDrillKind) {
        self.practice.phonetics.drill_kind = kind;
        if let Some(sess) = self.practice.phonetics.session.as_ref() {
            let mode = sess.mode.clone();
            let items = sess.items();
            let seed = now_utc_ms().unsigned_abs() ^ 0x51a7_3c91;
            self.practice.phonetics.session =
                Some(MinimalPairSession::from_items(mode, kind, items, seed));
        }
    }

    fn build_lexicon_map(&self) -> HashMap<String, LexiconEntry> {
        let mut map = seeds::extended_lexicon().clone();
        for entry in &self.lexicon.builtin_lexicon {
            map.entry(entry.lemma.to_ascii_lowercase())
                .or_insert_with(|| entry.clone());
        }
        map
    }

    pub fn start_minimal_pair_pack(&mut self, pack_id: &str) {
        let Some(pack) = self.minimal_pair_packs().iter().find(|p| p.id == pack_id) else {
            return;
        };
        let items = pack
            .pairs
            .iter()
            .map(|p| curated_to_item(p, &pack.id))
            .collect();
        let seed = now_utc_ms().unsigned_abs() ^ pack_id.len() as u64;
        self.practice.phonetics.sub_tab = PhoneticsSubTab::MinimalPairs;
        self.practice.phonetics.pair_source_tab = MinimalPairSourceTab::CuratedPacks;
        self.practice.phonetics.custom_empty_notice = None;
        self.practice.phonetics.session = Some(MinimalPairSession::from_items(
            MinimalPairQueueMode::CuratedPack(pack.id.clone()),
            self.practice.phonetics.drill_kind,
            items,
            seed,
        ));
        self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
    }

    pub fn start_custom_minimal_pairs(&mut self, phoneme_a: &str, phoneme_b: &str) {
        let pa = phoneme_a.to_ascii_lowercase();
        let pb = phoneme_b.to_ascii_lowercase();
        self.practice.phonetics.custom_phoneme_a = pa.clone();
        self.practice.phonetics.custom_phoneme_b = pb.clone();
        self.practice.phonetics.sub_tab = PhoneticsSubTab::MinimalPairs;
        self.practice.phonetics.pair_source_tab = MinimalPairSourceTab::CustomPair;

        if pa == pb {
            self.practice.phonetics.session = None;
            self.practice.phonetics.custom_empty_notice =
                Some("请选择两个不同的音素进行最小对立对对比。".to_owned());
            return;
        }
        let lex_map = self.build_lexicon_map();
        let items = generate_minimal_pairs(&pa, &pb, seeds::cmudict_entries(), &lex_map, 20);
        if items.is_empty() {
            self.practice.phonetics.session = None;
            let suggestion = self
                .minimal_pair_packs()
                .iter()
                .find(|pk| {
                    pk.phoneme_pairs.iter().any(|pair| {
                        pair[0] == pa || pair[1] == pa || pair[0] == pb || pair[1] == pb
                    })
                })
                .map(|pk| format!("，推荐改练「{}」", pk.title))
                .unwrap_or_default();
            self.practice.phonetics.custom_empty_notice = Some(format!(
                "词库中暂未找到 /{pa}/ 与 /{pb}/ 的标准最小对立对{suggestion}。"
            ));
            return;
        }
        self.practice.phonetics.custom_empty_notice = None;
        let seed = now_utc_ms().unsigned_abs() ^ 0x19e3_7b21;
        self.practice.phonetics.session = Some(MinimalPairSession::from_items(
            MinimalPairQueueMode::CustomPair {
                phoneme_a: pa,
                phoneme_b: pb,
            },
            self.practice.phonetics.drill_kind,
            items,
            seed,
        ));
    }

    pub fn start_phoneme_contrast_from_chart(&mut self, phoneme_id: &str) {
        if let Some(pack) = self.minimal_pair_packs().iter().find(|pk| {
            pk.phoneme_pairs
                .iter()
                .any(|pair| pair[0] == phoneme_id || pair[1] == phoneme_id)
        }) {
            let pid = pack.id.clone();
            self.start_minimal_pair_pack(&pid);
            return;
        }
        let partner = self
            .find_phoneme(phoneme_id)
            .and_then(|p| p.pair_id.clone())
            .unwrap_or_else(|| {
                if phoneme_id == "iy" {
                    "ih".to_owned()
                } else {
                    "iy".to_owned()
                }
            });
        self.start_custom_minimal_pairs(phoneme_id, &partner);
    }

    pub fn start_weak_confusion_review(&mut self) {
        self.practice.phonetics.sub_tab = PhoneticsSubTab::MinimalPairs;
        self.practice.phonetics.pair_source_tab = MinimalPairSourceTab::WeakReview;

        let wrong_confs: Vec<PhonemeConfusionStat> = self
            .practice
            .phonetics
            .confusions
            .iter()
            .filter(|c| c.wrong > 0)
            .take(4)
            .cloned()
            .collect();
        if wrong_confs.is_empty() {
            self.practice.phonetics.session = None;
            self.practice.phonetics.custom_empty_notice = Some(
                "当前还没有混淆错题记录，建议先做一次「5 题难点快速诊断」或选择一个难点包。"
                    .to_owned(),
            );
            return;
        }
        let lex_map = self.build_lexicon_map();
        let mut items = Vec::new();
        for conf in wrong_confs {
            let curated: Vec<_> = self
                .minimal_pair_packs()
                .iter()
                .flat_map(|pk| {
                    pk.pairs
                        .iter()
                        .filter(|p| {
                            (p.phoneme_a == conf.phoneme_a && p.phoneme_b == conf.phoneme_b)
                                || (p.phoneme_a == conf.phoneme_b && p.phoneme_b == conf.phoneme_a)
                        })
                        .map(|p| curated_to_item(p, &pk.id))
                })
                .take(4)
                .collect();
            if !curated.is_empty() {
                items.extend(curated);
            } else {
                items.extend(generate_minimal_pairs(
                    &conf.phoneme_a,
                    &conf.phoneme_b,
                    seeds::cmudict_entries(),
                    &lex_map,
                    4,
                ));
            }
        }
        if items.is_empty() {
            self.practice.phonetics.session = None;
            self.practice.phonetics.custom_empty_notice =
                Some("暂未生成混淆对题组，请尝试任一难点包。".to_owned());
            return;
        }
        self.practice.phonetics.custom_empty_notice = None;
        let seed = now_utc_ms().unsigned_abs() ^ 0x7712_a9b3;
        self.practice.phonetics.session = Some(MinimalPairSession::from_items(
            MinimalPairQueueMode::WeakConfusionReview,
            self.practice.phonetics.drill_kind,
            items,
            seed,
        ));
    }

    pub fn play_current_minimal_pair_prompt(&mut self) {
        let Some(q) = self
            .practice
            .phonetics
            .session
            .as_ref()
            .and_then(|s| s.current_question())
            .cloned()
        else {
            return;
        };
        let rate = self.practice.phonetics.drill_rate;
        match q.drill_kind {
            MinimalPairDrillKind::AbChoice => {
                self.speak_local_with_origin(
                    &q.spoken_pair.0,
                    rate,
                    None,
                    english_audio::SpeakOrigin::Drill,
                );
            }
            MinimalPairDrillKind::SameDifferent => {
                self.speak_lines_with_origin(
                    &[q.spoken_pair.0, q.spoken_pair.1],
                    rate,
                    english_audio::SpeakOrigin::Drill,
                );
            }
        }
    }

    pub fn replay_minimal_pair_word(&mut self, is_b: bool) {
        let Some(word) = self
            .practice
            .phonetics
            .session
            .as_ref()
            .and_then(|s| s.current_question())
            .map(|q| {
                if is_b {
                    q.pair.word_b.clone()
                } else {
                    q.pair.word_a.clone()
                }
            })
        else {
            return;
        };
        let rate = self.practice.phonetics.drill_rate;
        self.speak_local_with_origin(&word, rate, None, english_audio::SpeakOrigin::Drill);
    }

    pub fn replay_minimal_pair_both(&mut self) {
        let Some((wa, wb)) = self
            .practice
            .phonetics
            .session
            .as_ref()
            .and_then(|s| s.current_question())
            .map(|q| (q.pair.word_a.clone(), q.pair.word_b.clone()))
        else {
            return;
        };
        let rate = self.practice.phonetics.drill_rate;
        self.speak_lines_with_origin(&[wa, wb], rate, english_audio::SpeakOrigin::Drill);
    }

    pub fn submit_minimal_pair_choice(&mut self, choice: usize) {
        let preview = self
            .practice
            .phonetics
            .session
            .as_ref()
            .and_then(|s| s.current_question())
            .map(|q| {
                let (orig, corr) = match q.drill_kind {
                    MinimalPairDrillKind::AbChoice => (
                        if choice == 0 {
                            q.pair.word_a.clone()
                        } else {
                            q.pair.word_b.clone()
                        },
                        q.spoken_pair.0.clone(),
                    ),
                    MinimalPairDrillKind::SameDifferent => (
                        if choice == 0 {
                            "判断为相同".to_owned()
                        } else {
                            "判断为不同".to_owned()
                        },
                        format!("{} / {}", q.spoken_pair.0, q.spoken_pair.1),
                    ),
                };
                (orig, corr)
            });

        let Some((pa, pb, correct)) = self
            .practice
            .phonetics
            .session
            .as_mut()
            .and_then(|s| s.submit(choice))
            .map(|(pair, ok)| (pair.phoneme_a.clone(), pair.phoneme_b.clone(), ok))
        else {
            return;
        };
        if !correct && let Some((orig, corr)) = preview {
            let pair_key = canonical_pair_key(&pa, &pb);
            let m = crate::state_mistakes::new_mistake(
                orig,
                corr,
                Some("音标辨音".to_owned()),
                MistakeSource::Pronunciation,
                None,
                Some(MistakeErrorTag::PRONUNCIATION_MINIMAL_PAIR.to_owned()),
                Some(pair_key),
                None,
                now_utc_ms(),
            );
            self.capture_mistake_async(m, None, None);
        }
        self.persist_phoneme_drill_outcome(pa, pb, correct);
    }

    pub fn next_minimal_pair_question(&mut self) {
        if let Some(sess) = self.practice.phonetics.session.as_mut() {
            sess.next();
        }
        self.play_current_minimal_pair_prompt();
    }

    fn persist_phoneme_drill_outcome(&self, phoneme_a: String, phoneme_b: String, correct: bool) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.record_phoneme_drill_outcome(&phoneme_a, &phoneme_b, correct, now_utc_ms())
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok((pa, pb, conf))) => {
                    let _ = tx.send(AppEvent::Practice(
                        PracticeEvent::PhoneticsProgressUpdated {
                            progress: vec![pa, pb],
                            confusion: Some(conf),
                        },
                    ));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("辨音练习结果保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!("辨音练习结果后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    // ─── Diagnostic flow ────────────────────────────────────────────────────

    pub fn start_phonetics_diagnostic(&mut self, full_mode: bool) {
        self.practice.phonetics.diagnostic_full_mode = full_mode;
        self.practice.phonetics.diagnostic_summary = None;
        self.practice.phonetics.sub_tab = PhoneticsSubTab::Diagnostic;
        let seed = now_utc_ms().unsigned_abs() ^ if full_mode { 0x8888 } else { 0x5555 };
        self.practice.phonetics.diagnostic_engine = Some(PhoneticsDiagnosticEngine::new(
            self.minimal_pair_packs(),
            full_mode,
            seed,
        ));
        self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
    }

    pub fn play_current_diagnostic_prompt(&mut self) {
        let Some(word) = self
            .practice
            .phonetics
            .diagnostic_engine
            .as_ref()
            .and_then(|e| e.current_question())
            .map(|q| {
                if q.target_index == 0 {
                    q.pair.word_a.clone()
                } else {
                    q.pair.word_b.clone()
                }
            })
        else {
            return;
        };
        let rate = self.practice.phonetics.drill_rate;
        self.speak_local_with_origin(&word, rate, None, english_audio::SpeakOrigin::Drill);
    }

    pub fn submit_diagnostic_choice(&mut self, choice: usize) {
        let Some(ans) = self
            .practice
            .phonetics
            .diagnostic_engine
            .as_mut()
            .and_then(|e| e.answer(choice))
        else {
            return;
        };
        self.persist_phoneme_drill_outcome(ans.phoneme_a, ans.phoneme_b, ans.correct);

        if let Some(engine) = self.practice.phonetics.diagnostic_engine.as_ref()
            && engine.is_finished()
        {
            let summary = engine.summary();
            let rec = PhoneticsDiagnosticRecord {
                id: Uuid::new_v4(),
                total_questions: summary.total_questions as i32,
                correct_count: summary.correct_count as i32,
                weak_packs: summary.weak_pack_ids.clone(),
                answers: summary.answers.clone(),
                created_at: now_utc_ms(),
            };
            // Keep the locally computed summary visible for the result screen; only the
            // persisted history list (`diagnostics`) is gated on `PhoneticsDiagnosticSaved`.
            // Persistence failures are surfaced via `AppEvent::Error` below.
            self.practice.phonetics.diagnostic_summary = Some(summary);
            let storage = Arc::clone(&self.storage);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            self.runtime.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.save_phonetics_diagnostic(&rec)
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>(rec)
                })
                .await;
                match res {
                    Ok(Ok(saved)) => {
                        let _ = tx.send(AppEvent::Practice(
                            PracticeEvent::PhoneticsDiagnosticSaved {
                                record: Box::new(saved),
                            },
                        ));
                    }
                    Ok(Err(message)) => {
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Global,
                            message: format!("音标诊断结果保存失败：{message}"),
                            retryable: true,
                        });
                    }
                    Err(join_err) => {
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Global,
                            message: format!("音标诊断结果后台任务异常：{join_err}"),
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

    pub fn mark_phonetics_onboarding_done(&mut self, done: bool) {
        self.profile.phonetics_onboarding_done = done;
        if done {
            self.practice.phonetics.kickstart_opted_in = false;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.set_phonetics_onboarding_done(done, now_utc_ms())
                    .map_err(|e| e.to_string())?;
                st.get_learner_profile().map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(Some(profile))) => {
                    let _ = tx.send(AppEvent::Settings(
                        crate::settings::SettingsEvent::ProfileSaved {
                            profile: Box::new(profile),
                            toast: if done {
                                Some("已标记音标入门完成".to_owned())
                            } else {
                                None
                            },
                            refresh: false,
                        },
                    ));
                }
                Ok(Ok(None)) => {
                    // Writing succeeded but the profile row could not be read back; report
                    // explicitly so the caller does not treat it as a confirmed save.
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message:
                            "音标入门标记保存失败：未读取到学习者档案（本地显示将在下次快照同步）"
                                .to_owned(),
                        retryable: true,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!(
                            "音标入门标记保存失败：{message}（本地显示将在下次快照同步）"
                        ),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message: format!(
                            "音标入门标记后台任务异常：{join_err}（本地显示将在下次快照同步）"
                        ),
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

impl AppState {
    pub(crate) fn apply_phonetics_audio_ready(&mut self, ready: bool, notice: Option<String>) {
        // `audio_extract_started` is the in-flight/done guard: keep true on success to
        // avoid repeat extractions, reset to false on failure so entering the phonetics
        // page or tapping a phoneme can retry `ensure_phonetics_audio_extracted`.
        self.practice.phonetics.audio_extract_started = ready;
        self.practice.phonetics.audio_ready = ready;
        self.practice.phonetics.audio_notice = notice;
    }

    pub(crate) fn apply_phonetics_progress_updated(
        &mut self,
        progress: Vec<PhonemeProgress>,
        confusion: Option<PhonemeConfusionStat>,
    ) {
        for p in progress {
            self.practice
                .phonetics
                .progress_by_id
                .insert(p.phoneme_id.clone(), p);
        }
        if let Some(conf) = confusion {
            if let Some(existing) = self
                .practice
                .phonetics
                .confusions
                .iter_mut()
                .find(|c| c.pair_key == conf.pair_key)
            {
                *existing = conf;
            } else {
                self.practice.phonetics.confusions.push(conf);
            }
            self.practice.phonetics.confusions.sort_by(|a, b| {
                b.wrong
                    .cmp(&a.wrong)
                    .then_with(|| b.attempts.cmp(&a.attempts))
                    .then_with(|| a.pair_key.cmp(&b.pair_key))
            });
        }
    }

    pub(crate) fn apply_phonetics_diagnostic_saved(&mut self, record: PhoneticsDiagnosticRecord) {
        self.practice.phonetics.diagnostics.insert(0, record);
    }
}
