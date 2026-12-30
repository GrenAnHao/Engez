use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use english_core::{
    Card, CardType, DailyPlanInput, DayBoundary, Item, ItemKind, Review, ReviewStatsAggregate,
    Segment, SpeakingSession, build_daily_plan, compute_study_stats_from_aggregates,
    count_unresolved_mistakes_by_error_type,
};
use english_storage::Storage;
use uuid::Uuid;

use crate::events::{AppEvent, CardsAndStatsSnapshot, ErrorScope, MistakesSnapshot};
use crate::paths::wav_duration_ms;
use crate::state::{AppState, now_utc_ms};

/// Number of calendar weeks retained in `AppState.reviews` for UI heatmap and daily-goal views.
/// Longer-term totals (`reviews_by_card_type`, `streak_days`, `has_v1_history`) are aggregated
/// directly in SQLite via `Storage::review_stats_aggregate` without materializing every row.
pub(crate) const HEATMAP_REVIEW_WEEKS: usize = 12;

impl AppState {
    /// Incrementally refreshes items, cards, recent reviews, speaking sessions, daily plan, and
    /// stats without re-reading materials, segments, wordbooks, units, word states, or ECDICT.
    ///
    /// Performs zero deep clones on the UI thread (`ordered_segments_cache` is shared via `Arc`,
    /// and `unresolved_mistakes_by_error_type` is owned by the mistakes pipeline), and releases
    /// `storage.lock()` before touching disk (`wav_duration_ms`) or building the daily plan.
    pub fn refresh_cards_and_stats(&mut self) {
        let storage = Arc::clone(&self.storage);
        let ordered_segs = Arc::clone(&self.practice.ordered_segments_cache);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let day_boundary = self.current_day_boundary();
        let refresh_id = self.allocate_cards_refresh_id();

        self.runtime.spawn(async move {
            let res =
                tokio::task::spawn_blocking(move || -> Result<CardsAndStatsSnapshot, String> {
                    let now_ms = now_utc_ms();
                    let raw = load_cards_and_stats_raw(&storage, now_ms, day_boundary)?;
                    Ok(finalize_cards_and_stats_snapshot(
                        raw,
                        &ordered_segs,
                        now_ms,
                        day_boundary,
                        refresh_id,
                    ))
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

    /// Incrementally refreshes only mistakes and their unresolved-by-error-type counts.
    /// Never touches items, cards, plan, or review stats so a late mistake refresh cannot
    /// roll back a newer review/card refresh (`CardsAndStatsRefreshed`).
    pub fn refresh_mistakes(&mut self) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let refresh_id = self.allocate_mistakes_refresh_id();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<MistakesSnapshot, String> {
                let mistakes = {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.list_mistakes().map_err(|e| e.to_string())?
                };
                let unresolved_mistakes_by_error_type =
                    count_unresolved_mistakes_by_error_type(&mistakes);
                Ok(MistakesSnapshot {
                    refresh_id,
                    mistakes,
                    unresolved_mistakes_by_error_type,
                })
            })
            .await;

            match res {
                Ok(Ok(snap)) => {
                    let _ = tx.send(AppEvent::Mistakes(
                        crate::mistakes::MistakeEvent::Refreshed(Box::new(snap)),
                    ));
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

    /// Refreshes cards/stats and mistakes from a single consistent SQLite read (e.g. when a
    /// mistake save created a card, or an `Again` rating recorded both a review and a mistake).
    /// Emits `CardsAndStatsRefreshed` then `MistakesRefreshed` back-to-back so consumers draining
    /// queued events observe both together.
    pub fn refresh_cards_and_stats_with_mistakes(&mut self) {
        let storage = Arc::clone(&self.storage);
        let ordered_segs = Arc::clone(&self.practice.ordered_segments_cache);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let day_boundary = self.current_day_boundary();
        let cards_refresh_id = self.allocate_cards_refresh_id();
        let mistakes_refresh_id = self.allocate_mistakes_refresh_id();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(CardsAndStatsSnapshot, MistakesSnapshot), String> {
                    let now_ms = now_utc_ms();
                    let (mistakes, raw) = {
                        let st = storage.lock().map_err(|e| e.to_string())?;
                        let mistakes = st.list_mistakes().map_err(|e| e.to_string())?;
                        let raw = load_cards_and_stats_from_storage(&st, now_ms, day_boundary)?;
                        (mistakes, raw)
                    }; // release Storage lock before disk IO (`wav_duration_ms`) and aggregation
                    let cards_snap = finalize_cards_and_stats_snapshot(
                        raw,
                        &ordered_segs,
                        now_ms,
                        day_boundary,
                        cards_refresh_id,
                    );
                    let unresolved_mistakes_by_error_type =
                        count_unresolved_mistakes_by_error_type(&mistakes);
                    let mistakes_snap = MistakesSnapshot {
                        refresh_id: mistakes_refresh_id,
                        mistakes,
                        unresolved_mistakes_by_error_type,
                    };
                    Ok((cards_snap, mistakes_snap))
                },
            )
            .await;

            match res {
                Ok(Ok((cards_snap, mistakes_snap))) => {
                    let _ = tx.send(AppEvent::CardsAndStatsRefreshed(Box::new(cards_snap)));
                    let _ = tx.send(AppEvent::Mistakes(
                        crate::mistakes::MistakeEvent::Refreshed(Box::new(mistakes_snap)),
                    ));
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

    pub(crate) fn rebuild_ordered_segments_cache(&mut self) {
        let ordered: Vec<(Uuid, Vec<Segment>)> = self
            .practice
            .materials
            .iter()
            .filter_map(|m| {
                let segs = self.practice.segments_by_material.get(&m.id)?;
                (!segs.is_empty()).then(|| (m.id, segs.clone()))
            })
            .collect();
        self.practice.ordered_segments_cache = Arc::from(ordered);
    }
}

struct RawCardsAndStats {
    items: Vec<Item>,
    cards: Vec<Card>,
    due_cards: Vec<Card>,
    new_cards: Vec<Card>,
    reviews: Vec<Review>,
    review_agg: ReviewStatsAggregate,
    speaking_sessions: Vec<SpeakingSession>,
}

fn load_cards_and_stats_raw(
    storage: &Arc<Mutex<Storage>>,
    now_ms: i64,
    day_boundary: DayBoundary,
) -> Result<RawCardsAndStats, String> {
    let st = storage.lock().map_err(|e| e.to_string())?;
    load_cards_and_stats_from_storage(&st, now_ms, day_boundary)
}

fn load_cards_and_stats_from_storage(
    st: &Storage,
    now_ms: i64,
    day_boundary: DayBoundary,
) -> Result<RawCardsAndStats, String> {
    let review_window_start = day_boundary.heatmap_window_start_ms(now_ms, HEATMAP_REVIEW_WEEKS);
    let items = st.list_items(None, None).map_err(|e| e.to_string())?;
    let cards = st.list_cards().map_err(|e| e.to_string())?;
    let reviews = st
        .list_reviews_since(review_window_start)
        .map_err(|e| e.to_string())?;
    let review_agg = st
        .review_stats_aggregate(now_ms, day_boundary)
        .map_err(|e| e.to_string())?;
    let speaking_sessions = st.list_speaking_sessions().map_err(|e| e.to_string())?;
    let due_cards = st.due_cards(now_ms, 50).map_err(|e| e.to_string())?;
    let new_cards = st.new_cards(20).map_err(|e| e.to_string())?;
    Ok(RawCardsAndStats {
        items,
        cards,
        due_cards,
        new_cards,
        reviews,
        review_agg,
        speaking_sessions,
    })
}

fn finalize_cards_and_stats_snapshot(
    raw: RawCardsAndStats,
    ordered_segs: &[(Uuid, Vec<Segment>)],
    now_ms: i64,
    day_boundary: DayBoundary,
    refresh_id: u64,
) -> CardsAndStatsSnapshot {
    let RawCardsAndStats {
        items,
        cards,
        due_cards,
        new_cards,
        reviews,
        review_agg,
        speaking_sessions,
    } = raw;

    let mut card_counts_by_item = HashMap::new();
    for c in &cards {
        *card_counts_by_item.entry(c.item_id).or_insert(0) += 1;
    }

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
    let item_segment_by_id: HashMap<Uuid, Uuid> = items
        .iter()
        .filter_map(|i| i.source_segment_id.map(|seg_id| (i.id, seg_id)))
        .collect();
    let completed_segment_ids: HashSet<Uuid> = cards
        .iter()
        .filter(|c| c.card_type == CardType::Listening && reviewed_card_ids_today.contains(&c.id))
        .filter_map(|c| item_segment_by_id.get(&c.item_id).copied())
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
        segments_by_material: ordered_segs.to_vec(),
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
    let stats = compute_study_stats_from_aggregates(
        now_ms,
        review_agg,
        &speaking_sessions,
        &session_durations_ms,
        day_boundary,
    );

    CardsAndStatsSnapshot {
        refresh_id,
        items,
        cards,
        card_counts_by_item,
        reviews,
        speaking_sessions,
        plan,
        stats,
    }
}
