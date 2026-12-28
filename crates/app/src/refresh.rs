use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use english_core::{
    CardType, DailyPlanInput, ItemKind, build_daily_plan, compute_study_stats_with_boundary,
};
use uuid::Uuid;

use crate::events::{AppEvent, CardsAndStatsSnapshot, ErrorScope, MistakesSnapshot};
use crate::paths::wav_duration_ms;
use crate::state::{AppState, now_utc_ms};

impl AppState {
    /// Incrementally refreshes items, cards, reviews, speaking sessions, daily plan, and stats
    /// without re-reading materials, segments, wordbooks, units, word states, or external ECDICT.
    pub fn refresh_cards_and_stats(&mut self) {
        let storage = Arc::clone(&self.storage);
        let ordered_segs: Vec<_> = self
            .materials
            .iter()
            .filter_map(|m| {
                let segs = self.segments_by_material.get(&m.id)?;
                (!segs.is_empty()).then(|| (m.id, segs.clone()))
            })
            .collect();
        let mistakes = self.mistakes.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let day_boundary = self.current_day_boundary();
        let refresh_id = self.allocate_cards_refresh_id();

        self.runtime.spawn(async move {
            let res =
                tokio::task::spawn_blocking(move || -> Result<CardsAndStatsSnapshot, String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let now_ms = now_utc_ms();

                    let items = st.list_items(None, None).map_err(|e| e.to_string())?;
                    let cards = st.list_cards().map_err(|e| e.to_string())?;
                    let reviews = st.list_all_reviews().map_err(|e| e.to_string())?;
                    let speaking_sessions =
                        st.list_speaking_sessions().map_err(|e| e.to_string())?;

                    let mut card_counts_by_item = HashMap::new();
                    for c in &cards {
                        *card_counts_by_item.entry(c.item_id).or_insert(0) += 1;
                    }

                    let due_cards = st.due_cards(now_ms, 50).map_err(|e| e.to_string())?;
                    let new_cards = st.new_cards(20).map_err(|e| e.to_string())?;

                    let today_start = day_boundary.day_start_ms_for_ts(now_ms);
                    let completed_speaking_item_ids_today: HashSet<Uuid> = speaking_sessions
                        .iter()
                        .filter(|s| s.created_at >= today_start)
                        .map(|s| s.item_id)
                        .collect();
                    let reviewed_card_ids_today: HashSet<Uuid> = reviews
                        .iter()
                        .filter(|r| r.reviewed_at >= today_start)
                        .map(|r| r.card_id)
                        .collect();
                    let completed_segment_ids: HashSet<Uuid> = cards
                        .iter()
                        .filter(|c| {
                            c.card_type == CardType::Listening
                                && reviewed_card_ids_today.contains(&c.id)
                        })
                        .filter_map(|c| items.iter().find(|i| i.id == c.item_id))
                        .filter_map(|i| i.source_segment_id)
                        .collect();
                    let speaking_prompts: Vec<_> = items
                        .iter()
                        .filter(|i| i.kind == ItemKind::SpeakingPrompt)
                        .cloned()
                        .collect();

                    let plan = build_daily_plan(DailyPlanInput {
                        now_ms,
                        due_cards,
                        new_cards,
                        segments_by_material: ordered_segs,
                        completed_segment_ids,
                        speaking_prompts,
                        completed_speaking_item_ids_today,
                    });

                    let mut session_durations_ms = HashMap::new();
                    for s in &speaking_sessions {
                        if s.created_at >= today_start
                            && let Some(dur) = wav_duration_ms(Path::new(&s.audio_path))
                        {
                            session_durations_ms.insert(s.id, dur);
                        }
                    }
                    let stats = compute_study_stats_with_boundary(
                        now_ms,
                        &cards,
                        &reviews,
                        &mistakes,
                        &speaking_sessions,
                        &session_durations_ms,
                        day_boundary,
                    );

                    Ok(CardsAndStatsSnapshot {
                        refresh_id,
                        items,
                        cards,
                        card_counts_by_item,
                        reviews,
                        speaking_sessions,
                        plan,
                        stats,
                    })
                })
                .await;

            match res {
                Ok(Ok(snap)) => {
                    let _ = tx.send(AppEvent::CardsAndStatsRefreshed(Box::new(snap)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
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

    /// Incrementally refreshes mistakes, items, cards, daily plan, and stats after mistake mutations.
    pub fn refresh_mistakes_and_cards(&mut self) {
        let storage = Arc::clone(&self.storage);
        let ordered_segs: Vec<_> = self
            .materials
            .iter()
            .filter_map(|m| {
                let segs = self.segments_by_material.get(&m.id)?;
                (!segs.is_empty()).then(|| (m.id, segs.clone()))
            })
            .collect();
        let reviews = self.reviews.clone();
        let speaking_sessions = self.speaking_sessions.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let day_boundary = self.current_day_boundary();
        let refresh_id = self.allocate_mistakes_refresh_id();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<MistakesSnapshot, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();

                let mistakes = st.list_mistakes().map_err(|e| e.to_string())?;
                let items = st.list_items(None, None).map_err(|e| e.to_string())?;
                let cards = st.list_cards().map_err(|e| e.to_string())?;

                let mut card_counts_by_item = HashMap::new();
                for c in &cards {
                    *card_counts_by_item.entry(c.item_id).or_insert(0) += 1;
                }

                let due_cards = st.due_cards(now_ms, 50).map_err(|e| e.to_string())?;
                let new_cards = st.new_cards(20).map_err(|e| e.to_string())?;

                let today_start = day_boundary.day_start_ms_for_ts(now_ms);
                let completed_speaking_item_ids_today: HashSet<Uuid> = speaking_sessions
                    .iter()
                    .filter(|s| s.created_at >= today_start)
                    .map(|s| s.item_id)
                    .collect();
                let reviewed_card_ids_today: HashSet<Uuid> = reviews
                    .iter()
                    .filter(|r| r.reviewed_at >= today_start)
                    .map(|r| r.card_id)
                    .collect();
                let completed_segment_ids: HashSet<Uuid> = cards
                    .iter()
                    .filter(|c| {
                        c.card_type == CardType::Listening
                            && reviewed_card_ids_today.contains(&c.id)
                    })
                    .filter_map(|c| items.iter().find(|i| i.id == c.item_id))
                    .filter_map(|i| i.source_segment_id)
                    .collect();
                let speaking_prompts: Vec<_> = items
                    .iter()
                    .filter(|i| i.kind == ItemKind::SpeakingPrompt)
                    .cloned()
                    .collect();

                let plan = build_daily_plan(DailyPlanInput {
                    now_ms,
                    due_cards,
                    new_cards,
                    segments_by_material: ordered_segs,
                    completed_segment_ids,
                    speaking_prompts,
                    completed_speaking_item_ids_today,
                });

                let mut session_durations_ms = HashMap::new();
                for s in &speaking_sessions {
                    if s.created_at >= today_start
                        && let Some(dur) = wav_duration_ms(Path::new(&s.audio_path))
                    {
                        session_durations_ms.insert(s.id, dur);
                    }
                }
                let stats = compute_study_stats_with_boundary(
                    now_ms,
                    &cards,
                    &reviews,
                    &mistakes,
                    &speaking_sessions,
                    &session_durations_ms,
                    day_boundary,
                );

                Ok(MistakesSnapshot {
                    refresh_id,
                    mistakes,
                    items,
                    cards,
                    card_counts_by_item,
                    plan,
                    stats,
                })
            })
            .await;

            match res {
                Ok(Ok(snap)) => {
                    let _ = tx.send(AppEvent::MistakesRefreshed(Box::new(snap)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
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
}
