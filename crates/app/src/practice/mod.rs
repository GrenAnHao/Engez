pub mod listening;
pub mod phonetics;
pub mod shadowing;
pub mod speaking;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use english_ai::SpeakingFeedback;
use english_audio::{AudioAnalysis, ContourComparison};
use english_core::{
    Card, DictationDiff, Item, ItemKind, Material, PhonemeConfusionStat, PhonemeProgress,
    PhoneticsDiagnosticRecord, Segment, ShadowingAttempt, SpeakingSession,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AsyncStatus, ErrorScope};
pub use crate::practice::listening::{
    GradedListeningState, graded_listening_choice_options, graded_listening_cloze_mask,
    resolve_graded_listening_target,
};
pub use crate::practice::phonetics::PhoneticsState;
pub use crate::practice::shadowing::ShadowingState;
pub use crate::practice::speaking::PendingSpeakingRetry;
use crate::state::{AppState, SegmentPracticeStatus, TranscribeSlot};

#[derive(Debug)]
pub struct PracticeDomainState {
    // Materials & Reader
    pub materials: Vec<Material>,
    pub segments_by_material: HashMap<Uuid, Vec<Segment>>,
    pub(crate) ordered_segments_cache: Arc<[(Uuid, Vec<Segment>)]>,
    pub material_title_edit: TextEdit,
    pub material_paste_edit: TextEdit,
    pub active_material_id: Option<Uuid>,
    pub selected_text: String,
    pub selected_context: String,
    pub selection_popover_open: bool,
    pub reader_import_open: bool,

    // Graded Reader & Graded Listening
    pub graded_reader_unit_id: Option<String>,
    pub graded_reader_show_translation: bool,
    pub graded_listening: GradedListeningState,

    // Imported Listening Practice
    pub listening_import_open: bool,
    pub listening_material_id: Option<Uuid>,
    pub listening_segments: Vec<Segment>,
    pub listening_active_segment_id: Option<Uuid>,
    pub listening_dictating_segment_id: Option<Uuid>,
    pub listening_dictation_edit: TextEdit,
    pub listening_dictation_last_attempt: HashMap<Uuid, String>,
    pub listening_segment_status: HashMap<Uuid, SegmentPracticeStatus>,
    pub listening_loop: bool,
    pub listening_material_rate: f32,
    pub listening_position_ms: u64,
    pub listening_duration_ms: u64,
    pub listening_is_playing: bool,
    pub listening_import_title_edit: TextEdit,
    pub listening_import_audio_path: Option<PathBuf>,
    pub listening_import_sub_path: Option<PathBuf>,

    // Speaking Practice
    pub speaking_sessions: Vec<SpeakingSession>,
    pub speaking_source_open: bool,
    pub speaking_seed_attempted: bool,
    pub speaking_selected_item_id: Option<Uuid>,
    pub speaking_selected_segment_id: Option<Uuid>,
    pub speaking_target_text: String,
    pub speaking_custom_prompt_edit: TextEdit,
    pub speaking_is_recording: bool,
    pub speaking_recording_elapsed_ms: u64,
    pub speaking_last_audio_path: Option<PathBuf>,
    pub speaking_transcript: Option<String>,
    pub speaking_status: AsyncStatus<SpeakingFeedback>,
    pub speaking_create_card_with_mistakes: bool,
    pub pending_speaking_retry: Option<PendingSpeakingRetry>,
    pub asr_speaking: TranscribeSlot,

    // Phonetics & Shadowing
    pub phonetics: PhoneticsState,
    pub shadowing: ShadowingState,
    pub shadowing_attempts: Vec<ShadowingAttempt>,
    pub asr_shadowing: TranscribeSlot,
}

impl Default for PracticeDomainState {
    fn default() -> Self {
        Self {
            materials: Vec::new(),
            segments_by_material: HashMap::new(),
            ordered_segments_cache: Arc::from([]),
            material_title_edit: TextEdit::default(),
            material_paste_edit: TextEdit::default(),
            active_material_id: None,
            selected_text: String::new(),
            selected_context: String::new(),
            selection_popover_open: false,
            reader_import_open: false,
            graded_reader_unit_id: None,
            graded_reader_show_translation: true,
            graded_listening: GradedListeningState::default(),
            listening_import_open: false,
            listening_material_id: None,
            listening_segments: Vec::new(),
            listening_active_segment_id: None,
            listening_dictating_segment_id: None,
            listening_dictation_edit: TextEdit::default(),
            listening_dictation_last_attempt: HashMap::new(),
            listening_segment_status: HashMap::new(),
            listening_loop: false,
            listening_material_rate: 1.0,
            listening_position_ms: 0,
            listening_duration_ms: 0,
            listening_is_playing: false,
            listening_import_title_edit: TextEdit::default(),
            listening_import_audio_path: None,
            listening_import_sub_path: None,
            speaking_sessions: Vec::new(),
            speaking_source_open: false,
            speaking_seed_attempted: false,
            speaking_selected_item_id: None,
            speaking_selected_segment_id: None,
            speaking_target_text: String::new(),
            speaking_custom_prompt_edit: TextEdit::default(),
            speaking_is_recording: false,
            speaking_recording_elapsed_ms: 0,
            speaking_last_audio_path: None,
            speaking_transcript: None,
            speaking_status: AsyncStatus::Idle,
            speaking_create_card_with_mistakes: false,
            pending_speaking_retry: None,
            asr_speaking: TranscribeSlot::default(),
            phonetics: PhoneticsState::default(),
            shadowing: ShadowingState::default(),
            shadowing_attempts: Vec::new(),
            asr_shadowing: TranscribeSlot::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PracticeEvent {
    MaterialCreated(Box<Material>),
    SegmentsLoaded {
        material_id: Uuid,
        segments: Vec<Segment>,
    },
    ListeningImported {
        material: Box<Material>,
        segments: Vec<Segment>,
        copied_audio: PathBuf,
    },
    DictationCardCreated {
        segment_id: Uuid,
        card: Box<Card>,
        diff: DictationDiff,
    },
    SpeakingPromptsSeeded(usize),
    SpeakingTargetReady(Box<Item>),
    SpeakingTranscribed {
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
    SpeakingFeedbackReady {
        session: Box<SpeakingSession>,
        feedback: Box<SpeakingFeedback>,
        asr_seq: u64,
    },
    PhoneticsAudioReady {
        ready: bool,
        notice: Option<String>,
    },
    PhoneticsProgressUpdated {
        progress: Vec<PhonemeProgress>,
        confusion: Option<PhonemeConfusionStat>,
    },
    PhoneticsDiagnosticSaved {
        record: Box<PhoneticsDiagnosticRecord>,
    },
    ShadowingRecordingCleanup {
        attempt_id: Uuid,
        audio_path: PathBuf,
    },
    ShadowingMissedWordsCaptureFinished {
        requested: usize,
        saved_count: usize,
        failed_keys: Vec<String>,
    },
    ShadowingAnalysisReady {
        attempt_id: Uuid,
        ref_analysis: Option<Box<AudioAnalysis>>,
        user_analysis: Box<AudioAnalysis>,
        comparison: Option<Box<ContourComparison>>,
        ref_notice: Option<String>,
    },
    ShadowingTranscribed {
        attempt_id: Uuid,
        transcript: String,
    },
    ShadowingAttemptSaved(Box<ShadowingAttempt>),
    ShadowingAsrSoftFallback {
        attempt_id: Uuid,
        seq: u64,
        message: Option<String>,
    },
    ShadowingAsrFailed {
        attempt_id: Uuid,
        seq: u64,
        message: String,
    },
}

impl AppState {
    pub(crate) fn handle_practice_event(&mut self, event: PracticeEvent) {
        match event {
            PracticeEvent::MaterialCreated(mat) => self.apply_material_created(*mat),
            PracticeEvent::SegmentsLoaded {
                material_id,
                segments,
            } => self.apply_segments_loaded(material_id, segments),
            PracticeEvent::ListeningImported {
                material,
                segments,
                copied_audio: _,
            } => self.apply_listening_imported(*material, segments),
            PracticeEvent::DictationCardCreated {
                segment_id,
                card: _,
                diff,
            } => self.apply_dictation_card_created(segment_id, diff),
            PracticeEvent::SpeakingPromptsSeeded(count) => {
                self.apply_speaking_prompts_seeded(count)
            }
            PracticeEvent::SpeakingTargetReady(item) => self.apply_speaking_target_ready(*item),
            PracticeEvent::SpeakingTranscribed {
                audio_path: _,
                transcript,
                asr_seq,
            } => self.apply_speaking_transcribed(transcript, asr_seq),
            PracticeEvent::SpeakingFeedbackReady {
                session,
                feedback,
                asr_seq,
            } => self.apply_speaking_feedback_ready(*session, *feedback, asr_seq),
            PracticeEvent::PhoneticsAudioReady { ready, notice } => {
                self.apply_phonetics_audio_ready(ready, notice);
            }
            PracticeEvent::PhoneticsProgressUpdated {
                progress,
                confusion,
            } => self.apply_phonetics_progress_updated(progress, confusion),
            PracticeEvent::PhoneticsDiagnosticSaved { record } => {
                self.apply_phonetics_diagnostic_saved(*record);
            }
            PracticeEvent::ShadowingRecordingCleanup {
                attempt_id,
                audio_path,
            } => self.apply_shadowing_recording_cleanup(attempt_id, audio_path),
            PracticeEvent::ShadowingMissedWordsCaptureFinished {
                requested,
                saved_count,
                failed_keys,
            } => self.apply_shadowing_missed_words_finished(requested, saved_count, failed_keys),
            PracticeEvent::ShadowingAnalysisReady {
                attempt_id,
                ref_analysis,
                user_analysis,
                comparison,
                ref_notice,
            } => self.apply_shadowing_analysis_ready(
                attempt_id,
                ref_analysis.map(|a| *a),
                *user_analysis,
                comparison.map(|c| *c),
                ref_notice,
            ),
            PracticeEvent::ShadowingTranscribed {
                attempt_id,
                transcript,
            } => self.apply_shadowing_transcript(attempt_id, transcript),
            PracticeEvent::ShadowingAttemptSaved(attempt) => {
                self.apply_shadowing_attempt_saved(*attempt);
            }
            PracticeEvent::ShadowingAsrSoftFallback {
                attempt_id,
                seq,
                message,
            } => self.apply_shadowing_asr_soft_fallback(attempt_id, seq, message),
            PracticeEvent::ShadowingAsrFailed {
                attempt_id,
                seq,
                message,
            } => self.apply_shadowing_asr_failed(attempt_id, seq, message),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_practice_snapshot_slice(
        &mut self,
        materials: Vec<Material>,
        segments_by_material: HashMap<Uuid, Vec<Segment>>,
        speaking_sessions: Vec<SpeakingSession>,
        phoneme_progress: HashMap<String, PhonemeProgress>,
        phoneme_confusions: Vec<PhonemeConfusionStat>,
        phonetics_diagnostics: Vec<PhoneticsDiagnosticRecord>,
        shadowing_attempts: Vec<ShadowingAttempt>,
    ) {
        self.practice.materials = materials;
        self.practice.segments_by_material = segments_by_material;
        self.rebuild_ordered_segments_cache();
        self.practice.speaking_sessions = speaking_sessions;
        self.practice.phonetics.progress_by_id = phoneme_progress;
        self.practice.phonetics.confusions = phoneme_confusions;
        self.practice.phonetics.diagnostics = phonetics_diagnostics;
        self.practice.shadowing_attempts = shadowing_attempts.clone();
        self.practice.shadowing.recent_attempts = shadowing_attempts.into_iter().take(12).collect();
    }

    pub(crate) fn sync_practice_defaults_after_full_snapshot(&mut self) {
        if self.practice.graded_reader_unit_id.is_none() {
            self.practice.graded_reader_unit_id = self.recommended_unit().map(|u| u.id.clone());
        }
        if self.practice.graded_listening.unit_id.is_none() {
            self.practice.graded_listening.unit_id = self.recommended_unit().map(|u| u.id.clone());
        }
        let active_missing = self
            .practice
            .active_material_id
            .is_none_or(|id| !self.practice.materials.iter().any(|m| m.id == id));
        if active_missing {
            self.practice.active_material_id = self
                .practice
                .materials
                .iter()
                .find(|m| m.raw_text.is_some())
                .or_else(|| self.practice.materials.first())
                .map(|m| m.id);
        }
        if let Some(lid) = self.practice.listening_material_id {
            if let Some(segs) = self.practice.segments_by_material.get(&lid) {
                self.practice.listening_segments = segs.clone();
            } else if !self.practice.materials.iter().any(|m| m.id == lid) {
                self.practice.listening_material_id = None;
                self.practice.listening_segments.clear();
                self.practice.listening_active_segment_id = None;
                self.practice.listening_dictating_segment_id = None;
            }
        }
        self.ensure_default_speaking_target_from_items();
        if !self.practice.speaking_seed_attempted
            && !self
                .lexicon
                .items
                .iter()
                .any(|i| i.kind == ItemKind::SpeakingPrompt)
        {
            self.practice.speaking_seed_attempted = true;
            self.seed_speaking_prompts();
        }
    }

    pub(crate) fn apply_practice_cards_snapshot_slice(
        &mut self,
        speaking_sessions: Vec<SpeakingSession>,
    ) {
        self.practice.speaking_sessions = speaking_sessions;
        self.ensure_default_speaking_target_from_items();
    }

    pub(crate) fn handle_practice_error(
        &mut self,
        scope: ErrorScope,
        message: &str,
        retryable: bool,
    ) {
        if scope == ErrorScope::Speaking {
            self.practice.speaking_status = AsyncStatus::Error {
                message: message.to_owned(),
                retryable,
            };
        }
    }
}
