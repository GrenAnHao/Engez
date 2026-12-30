use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use antd_rune::prelude::NoticeKind;
use english_core::{
    ExamWordbookScope, ExamWordbookScopes, effective_exam_wordbook_scope,
    exam_wordbook_scopes_from_raw_strings, is_exam_wordbook_slug,
};
use english_storage::Storage;
use toml::Value;

use crate::events::{AppEvent, ErrorScope, ExamWordbookScopeAppliedPayload};
use crate::state::AppState;
use crate::wordbook::WordbookEvent;

pub(crate) struct ExamWordbookScopeTask {
    pub req_seq: u64,
    pub slug: String,
    pub scope: ExamWordbookScope,
    pub daily_new: usize,
    pub active_wb_id: Option<String>,
    pub waker: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn scopes_from_toml_table(scope_tbl: &toml::map::Map<String, Value>) -> ExamWordbookScopes {
    let mut raw = BTreeMap::new();
    for (k, v) in scope_tbl {
        if let Some(s) = v.as_str() {
            raw.insert(k.clone(), s.to_owned());
        }
    }
    exam_wordbook_scopes_from_raw_strings(&raw)
}

/// Atomically writes `slug = scope` into `[study.exam_wordbook_scope]` in `config.toml`,
/// returning both the exact previous TOML value of `slug` (for compensation rollback on DB error)
/// and the complete post-write `ExamWordbookScopes` persisted on disk.
fn write_exam_scope_in_config_with_prev(
    config_path: &Path,
    slug: &str,
    scope: ExamWordbookScope,
) -> Result<(Option<Value>, ExamWordbookScopes), String> {
    let mut prev_value: Option<Value> = None;
    let mut persisted_scopes = ExamWordbookScopes::new();
    english_ai::update_config_toml(config_path, |root| {
        let study = root
            .entry("study".to_owned())
            .or_insert_with(|| Value::Table(Default::default()));
        if !study.is_table() {
            *study = Value::Table(Default::default());
        }
        let study_tbl = study.as_table_mut().expect("study is a TOML table");
        let scope_tbl = study_tbl
            .entry("exam_wordbook_scope".to_owned())
            .or_insert_with(|| Value::Table(Default::default()));
        if !scope_tbl.is_table() {
            *scope_tbl = Value::Table(Default::default());
        }
        let map = scope_tbl
            .as_table_mut()
            .expect("exam_wordbook_scope is a TOML table");
        prev_value = map.get(slug).cloned();
        map.insert(slug.to_owned(), Value::String(scope.as_str().to_owned()));
        persisted_scopes = scopes_from_toml_table(map);
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    Ok((prev_value, persisted_scopes))
}

/// Restores `[study.exam_wordbook_scope][slug]` back to its exact previous TOML value
/// (removing the key if it did not exist before the failed transaction).
fn restore_exam_scope_in_config(
    config_path: &Path,
    slug: &str,
    prev_value: Option<Value>,
) -> Result<(), String> {
    english_ai::update_config_toml(config_path, |root| {
        if let Some(study_tbl) = root.get_mut("study").and_then(Value::as_table_mut)
            && let Some(scope_tbl) = study_tbl
                .get_mut("exam_wordbook_scope")
                .and_then(Value::as_table_mut)
        {
            match prev_value {
                Some(val) => {
                    scope_tbl.insert(slug.to_owned(), val);
                }
                None => {
                    scope_tbl.remove(slug);
                }
            }
        }
        Ok(())
    })
    .map_err(|e| e.to_string())
}

fn execute_exam_wordbook_scope_change_with_db<F>(
    config_path: &Path,
    slug: &str,
    scope: ExamWordbookScope,
    reconcile_db: F,
) -> Result<ExamWordbookScopeAppliedPayload, String>
where
    F: FnOnce(&ExamWordbookScopes) -> Result<ExamWordbookScopeAppliedPayload, String>,
{
    // Step 1: persist target scope to config.toml under shared atomic config lock,
    // capturing the exact previous disk value and full post-write persisted scopes.
    let (prev_value, persisted_scopes) =
        write_exam_scope_in_config_with_prev(config_path, slug, scope)?;

    // Step 2: reconcile SQLite strictly against the exact `persisted_scopes` on disk.
    // On DB failure, compensate config.toml back to its exact pre-Step-1 disk value.
    let db_res = reconcile_db(&persisted_scopes);
    if db_res.is_err() {
        let _ = restore_exam_scope_in_config(config_path, slug, prev_value);
    }
    db_res
}

fn execute_exam_wordbook_scope_change(
    config_path: &Path,
    storage: &Arc<Mutex<Storage>>,
    slug: &str,
    scope: ExamWordbookScope,
    active_wb_id: Option<&str>,
    daily_new: usize,
) -> Result<ExamWordbookScopeAppliedPayload, String> {
    execute_exam_wordbook_scope_change_with_db(config_path, slug, scope, |persisted_scopes| {
        let st = storage.lock().map_err(|e| e.to_string())?;
        st.apply_exam_wordbook_scopes(persisted_scopes)
            .map_err(|e| e.to_string())?;
        let wordbooks = st.list_wordbooks().map_err(|e| e.to_string())?;
        let active_batch = if active_wb_id == Some(slug) {
            let progress = st.wordbook_progress(slug).map_err(|e| e.to_string())?;
            let batch = st
                .wordbook_next_new_words(slug, daily_new)
                .map_err(|e| e.to_string())?;
            Some((progress, batch))
        } else {
            None
        };
        Ok(ExamWordbookScopeAppliedPayload {
            scope,
            applied_scopes: persisted_scopes.clone(),
            wordbooks,
            active_batch,
        })
    })
}

impl AppState {
    pub fn effective_exam_wordbook_scope(&self, slug: &str) -> ExamWordbookScope {
        effective_exam_wordbook_scope(&self.wordbook.exam_wordbook_scopes, slug)
    }

    /// Switches an exam wordbook (`cet4-core`, `cet6-core`, `ky-core`) between Core 2,000 and
    /// Full syllabus asynchronously off the UI thread. Enqueues requests synchronously onto a
    /// single FIFO background worker (`tokio::sync::mpsc::unbounded_channel`) so rapid toggles
    /// never reorder under the multi-threaded Tokio runtime; persists to `config.toml` under
    /// `[study.exam_wordbook_scope]`, reconciles `wordbook_words` strictly from the persisted
    /// disk state in a single SQLite transaction, and compensates/rolls back cleanly on failure
    /// without losing user word states or reviews.
    pub fn set_exam_wordbook_scope(&mut self, slug: String, scope: ExamWordbookScope) {
        if !is_exam_wordbook_slug(&slug) {
            return;
        }
        let current = effective_exam_wordbook_scope(&self.wordbook.exam_wordbook_scopes, &slug);
        if !self.wordbook.wordbook_scope_applying && current == scope {
            return;
        }

        self.wordbook
            .exam_wordbook_scopes
            .insert(slug.clone(), scope);
        self.wordbook.wordbook_scope_latest_seq =
            self.wordbook.wordbook_scope_latest_seq.saturating_add(1);
        let req_seq = self.wordbook.wordbook_scope_latest_seq;
        self.wordbook.wordbook_scope_applying = true;
        if let Ok(mut by_slug) = self.wordbook.wordbook_scope_latest_seq_by_slug.lock() {
            by_slug.insert(slug.clone(), req_seq);
        }

        let daily_new = self.profile.daily_new_words.max(1) as usize;
        let active_wb_id = self.profile.active_wordbook_id.clone();
        let waker = self.waker.clone();

        let worker_tx = match self.wordbook.wordbook_scope_worker_tx.as_ref() {
            Some(tx) if !tx.is_closed() => tx.clone(),
            _ => {
                let (tx_q, mut rx_q) =
                    tokio::sync::mpsc::unbounded_channel::<ExamWordbookScopeTask>();
                let config_path = self.paths.config_path.clone();
                let storage = Arc::clone(&self.storage);
                let event_tx = self.event_tx.clone();
                let latest_by_slug = Arc::clone(&self.wordbook.wordbook_scope_latest_seq_by_slug);

                self.runtime.spawn(async move {
                    while let Some(task) = rx_q.recv().await {
                        // Coalesce superseded requests for THIS SAME slug only: because UI updates
                        // `latest_by_slug` synchronously before pushing to this FIFO channel, any
                        // strictly newer request for `task.slug` is guaranteed to follow in order
                        // while requests for other exam slugs remain unaffected.
                        let superseded = latest_by_slug
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&task.slug).copied())
                            .is_some_and(|latest| task.req_seq < latest);
                        if superseded {
                            continue;
                        }

                        let cfg = config_path.clone();
                        let st_arc = Arc::clone(&storage);
                        let slug_work = task.slug.clone();
                        let scope = task.scope;
                        let active_id = task.active_wb_id;
                        let daily = task.daily_new;

                        let res = tokio::task::spawn_blocking(move || {
                            execute_exam_wordbook_scope_change(
                                &cfg,
                                &st_arc,
                                &slug_work,
                                scope,
                                active_id.as_deref(),
                                daily,
                            )
                        })
                        .await;

                        let result = match res {
                            Ok(inner) => inner,
                            Err(join_err) => Err(join_err.to_string()),
                        };
                        let _ =
                            event_tx.send(AppEvent::Wordbook(WordbookEvent::ExamScopeApplied {
                                req_seq: task.req_seq,
                                slug: task.slug,
                                result,
                            }));
                        if let Some(w) = task.waker {
                            w();
                        }
                    }
                });
                self.wordbook.wordbook_scope_worker_tx = Some(tx_q.clone());
                tx_q
            }
        };

        let _ = worker_tx.send(ExamWordbookScopeTask {
            req_seq,
            slug,
            scope,
            daily_new,
            active_wb_id,
            waker,
        });
    }

    pub(crate) fn apply_exam_wordbook_scope_applied(
        &mut self,
        req_seq: u64,
        slug: String,
        result: Result<ExamWordbookScopeAppliedPayload, String>,
    ) {
        if req_seq <= self.wordbook.wordbook_scope_applied_seq {
            return;
        }
        self.wordbook.wordbook_scope_applied_seq = req_seq;
        let is_latest_overall = req_seq == self.wordbook.wordbook_scope_latest_seq;
        let is_latest_for_slug = self
            .wordbook
            .wordbook_scope_latest_seq_by_slug
            .lock()
            .ok()
            .and_then(|m| m.get(&slug).copied())
            .is_none_or(|latest| req_seq >= latest);

        match result {
            Ok(payload) => {
                // Always advance persisted baseline & wordbook counts even on intermediate
                // completions so later failures on another slug never revert committed work.
                self.wordbook.applied_exam_wordbook_scopes = payload.applied_scopes.clone();
                self.wordbook.wordbooks = payload.wordbooks;

                if is_latest_for_slug {
                    self.wordbook
                        .exam_wordbook_scopes
                        .insert(slug.clone(), payload.scope);
                    if self.profile.active_wordbook_id.as_deref() == Some(slug.as_str()) {
                        if let Some((progress, mut batch)) = payload.active_batch {
                            // Advance batch watermark so older in-flight WordbookBatchLoaded
                            // responses from before the scope change cannot overwrite new totals.
                            self.wordbook.apply_watermark = self.wordbook.batch_guard.begin();
                            self.wordbook.latest_req_id = Some(slug.clone());
                            if !self.wordbook.pending_known.is_empty() {
                                batch.retain(|e| !self.wordbook.pending_known.contains(&e.lemma));
                            }
                            self.wordbook.active_wordbook_progress = Some(progress);
                            self.wordbook.active_wordbook_batch = batch;
                            self.sync_wordbook_quiz_for_current();
                        } else {
                            // Learner switched INTO `slug` while the background switch was running;
                            // asynchronously load fresh progress & batch for the new scope.
                            let daily_new = self.profile.daily_new_words.max(1) as usize;
                            self.load_wordbook_batch(slug.clone(), daily_new);
                        }
                    }
                }

                if is_latest_overall {
                    self.wordbook.wordbook_scope_applying = false;
                    self.wordbook.exam_wordbook_scopes =
                        self.wordbook.applied_exam_wordbook_scopes.clone();
                    let word_count = self
                        .wordbook
                        .wordbooks
                        .iter()
                        .find(|w| w.slug == slug)
                        .map(|w| w.word_count)
                        .unwrap_or(0);
                    self.toast_keyed(
                        "exam-wordbook-scope",
                        NoticeKind::Success,
                        format!(
                            "已切换词书范围：{}（当前共 {word_count} 词，已保留全部词态与复习进度）",
                            payload.scope.label_zh()
                        ),
                    );
                }
            }
            Err(message) => {
                let full_msg = format!("切换词书范围失败：{message}");
                self.logger.error(&full_msg);
                if is_latest_overall {
                    self.wordbook.wordbook_scope_applying = false;
                    // Roll back the entire optimistic map to the exact persisted baseline.
                    self.wordbook.exam_wordbook_scopes =
                        self.wordbook.applied_exam_wordbook_scopes.clone();
                    self.last_error = Some((ErrorScope::Wordbook, full_msg.clone(), true));
                    self.messages.error(full_msg);
                } else if is_latest_for_slug {
                    // Intermediate failure for a different slug while another slug is still running:
                    // restore only this slug from the persisted baseline and report the error.
                    if let Some(&prev) = self.wordbook.applied_exam_wordbook_scopes.get(&slug) {
                        self.wordbook
                            .exam_wordbook_scopes
                            .insert(slug.clone(), prev);
                    } else {
                        self.wordbook.exam_wordbook_scopes.remove(&slug);
                    }
                    self.last_error = Some((ErrorScope::Wordbook, full_msg.clone(), true));
                    self.messages.error(full_msg);
                }
                if (is_latest_overall || is_latest_for_slug)
                    && self.profile.active_wordbook_id.as_deref() == Some(slug.as_str())
                {
                    let expected_total = self
                        .wordbook
                        .wordbooks
                        .iter()
                        .find(|w| w.slug == slug)
                        .map(|w| w.word_count as usize);
                    if expected_total.is_some()
                        && self
                            .wordbook
                            .active_wordbook_progress
                            .as_ref()
                            .map(|p| p.total)
                            != expected_total
                    {
                        let daily_new = self.profile.daily_new_words.max(1) as usize;
                        self.load_wordbook_batch(slug, daily_new);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use antd_rune::prelude::DesktopHost;
    use english_ai::AiConfig;
    use english_core::{CefrLevel, ExamWordbookScope, ExamWordbookScopes, LexiconEntry, Wordbook};
    use english_storage::WordbookProgress;
    use tempfile::tempdir;

    use super::*;
    use crate::events::{AppEvent, ExamWordbookScopeAppliedPayload};
    use crate::paths::AppPaths;
    use crate::state::AppState;

    #[test]
    fn scope_event_applier_guards_stale_seq_and_rolls_back_on_error() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);

        // Simulate two in-flight requests where latest_seq = 2 (Full) superseded seq = 1 (Core).
        state
            .wordbook
            .applied_exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Core);
        state
            .wordbook
            .exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Full);
        state.wordbook.wordbook_scope_latest_seq = 2;
        state
            .wordbook
            .wordbook_scope_latest_seq_by_slug
            .lock()
            .unwrap()
            .insert("cet4-core".to_owned(), 2);
        state.wordbook.wordbook_scope_applying = true;

        // Stale req_seq = 1 failure must NOT clear applying or roll back newer optimistic value.
        state
            .event_tx
            .send(AppEvent::Wordbook(
                crate::wordbook::WordbookEvent::ExamScopeApplied {
                    req_seq: 1,
                    slug: "cet4-core".to_owned(),
                    result: Err("stale error".to_owned()),
                },
            ))
            .unwrap();
        state.drain_events();
        assert!(state.wordbook.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Full
        );

        // Current req_seq = 2 error rolls back to applied_exam_wordbook_scopes (Core).
        state
            .event_tx
            .send(AppEvent::Wordbook(
                crate::wordbook::WordbookEvent::ExamScopeApplied {
                    req_seq: 2,
                    slug: "cet4-core".to_owned(),
                    result: Err("config corrupt".to_owned()),
                },
            ))
            .unwrap();
        state.drain_events();
        assert!(!state.wordbook.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Core
        );
        assert!(state.last_error.is_some());

        // Newer req_seq = 3 success updates wordbooks and applied scope.
        state
            .wordbook
            .exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Full);
        state.wordbook.wordbook_scope_latest_seq = 3;
        state
            .wordbook
            .wordbook_scope_latest_seq_by_slug
            .lock()
            .unwrap()
            .insert("cet4-core".to_owned(), 3);
        state.wordbook.wordbook_scope_applying = true;
        let updated_wb = Wordbook {
            id: "cet4-core".to_owned(),
            slug: "cet4-core".to_owned(),
            title: "大学英语四级核心词".to_owned(),
            description: "CET-4".to_owned(),
            cefr_range: "B1-B2".to_owned(),
            goal_tag: "exam".to_owned(),
            word_count: 3846,
        };
        let mut applied_scopes = ExamWordbookScopes::new();
        applied_scopes.insert("cet4-core".to_owned(), ExamWordbookScope::Full);
        state
            .event_tx
            .send(AppEvent::Wordbook(
                crate::wordbook::WordbookEvent::ExamScopeApplied {
                    req_seq: 3,
                    slug: "cet4-core".to_owned(),
                    result: Ok(ExamWordbookScopeAppliedPayload {
                        scope: ExamWordbookScope::Full,
                        applied_scopes,
                        wordbooks: vec![updated_wb],
                        active_batch: None,
                    }),
                },
            ))
            .unwrap();
        state.drain_events();
        assert!(!state.wordbook.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Full
        );
        assert_eq!(state.wordbook.wordbooks.len(), 1);
        assert_eq!(state.wordbook.wordbooks[0].word_count, 3846);
    }

    #[test]
    fn db_failure_compensates_config_to_exact_previous_disk_value() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "[ai]\napi_key = \"sk-keep\"\n").unwrap();

        // 1. Key absent before switch: DB failure removes the newly inserted key.
        let res1 = execute_exam_wordbook_scope_change_with_db(
            &cfg_path,
            "cet4-core",
            ExamWordbookScope::Full,
            |persisted| {
                assert_eq!(
                    effective_exam_wordbook_scope(persisted, "cet4-core"),
                    ExamWordbookScope::Full
                );
                Err("simulated sqlite failure".to_owned())
            },
        );
        assert!(res1.is_err());
        let raw_after_1 =
            english_ai::read_config_string_subtable(&cfg_path, "study", "exam_wordbook_scope");
        assert!(
            !raw_after_1.contains_key("cet4-core"),
            "key absent before failed switch must be removed on compensation"
        );
        assert!(
            std::fs::read_to_string(&cfg_path)
                .unwrap()
                .contains("sk-keep")
        );

        // 2. Commit cet4-core = Full cleanly first.
        let res2 = execute_exam_wordbook_scope_change_with_db(
            &cfg_path,
            "cet4-core",
            ExamWordbookScope::Full,
            |persisted| {
                Ok(ExamWordbookScopeAppliedPayload {
                    scope: ExamWordbookScope::Full,
                    applied_scopes: persisted.clone(),
                    wordbooks: Vec::new(),
                    active_batch: None,
                })
            },
        );
        assert!(res2.is_ok());

        // 3. Subsequent switch Full -> Core fails at DB step: MUST compensate back to "full", NOT stale "core"!
        let res3 = execute_exam_wordbook_scope_change_with_db(
            &cfg_path,
            "cet4-core",
            ExamWordbookScope::Core,
            |_persisted| Err("simulated sqlite lock failure".to_owned()),
        );
        assert!(res3.is_err());
        let raw_after_3 =
            english_ai::read_config_string_subtable(&cfg_path, "study", "exam_wordbook_scope");
        assert_eq!(
            raw_after_3.get("cet4-core").map(String::as_str),
            Some("full"),
            "compensation must restore exact pre-step disk value (full)"
        );
    }

    #[test]
    fn scope_apply_filters_pending_known_and_advances_batch_guard_watermark() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
        state.profile.active_wordbook_id = Some("cet4-core".to_owned());

        // Pre-existing in-flight WordbookBatchLoaded request from before the scope switch.
        let old_batch_seq = state.wordbook.batch_guard.begin();
        state.wordbook.latest_req_id = Some("cet4-core".to_owned());

        // Learner marks "abandon" Known while scope switch is in flight.
        state.wordbook.pending_known.insert("abandon".to_owned());
        state.wordbook.wordbook_scope_latest_seq = 1;
        state.wordbook.wordbook_scope_applying = true;

        let mk_entry = |lemma: &str| LexiconEntry {
            lemma: lemma.to_owned(),
            phonetic: None,
            pos: Some("v.".to_owned()),
            zh_meaning: format!("{lemma} 释义"),
            en_brief: None,
            example_en: None,
            example_zh: None,
            cefr: Some(CefrLevel::B1),
            freq_rank: Some(100),
            tag: Some("cet4".to_owned()),
            exchange: None,
        };
        let mut applied_scopes = ExamWordbookScopes::new();
        applied_scopes.insert("cet4-core".to_owned(), ExamWordbookScope::Full);

        state
            .event_tx
            .send(AppEvent::Wordbook(
                crate::wordbook::WordbookEvent::ExamScopeApplied {
                    req_seq: 1,
                    slug: "cet4-core".to_owned(),
                    result: Ok(ExamWordbookScopeAppliedPayload {
                        scope: ExamWordbookScope::Full,
                        applied_scopes,
                        wordbooks: Vec::new(),
                        active_batch: Some((
                            WordbookProgress {
                                wordbook_id: "cet4-core".to_owned(),
                                total: 3846,
                                known: 1,
                                learning: 0,
                                ignored: 0,
                                remaining: 3845,
                            },
                            vec![mk_entry("abandon"), mk_entry("ability")],
                        )),
                    }),
                },
            ))
            .unwrap();
        state.drain_events();

        // Pending-known "abandon" MUST be filtered out while "ability" remains.
        assert_eq!(
            state
                .wordbook
                .active_wordbook_progress
                .as_ref()
                .unwrap()
                .total,
            3846
        );
        assert_eq!(state.wordbook.active_wordbook_batch.len(), 1);
        assert_eq!(state.wordbook.active_wordbook_batch[0].lemma, "ability");

        // Stale WordbookBatchLoaded from `old_batch_seq` (2,000 total) MUST be rejected by watermark!
        state
            .event_tx
            .send(AppEvent::Wordbook(
                crate::wordbook::WordbookEvent::BatchLoaded {
                    request_seq: old_batch_seq,
                    wordbook_id: "cet4-core".to_owned(),
                    progress: WordbookProgress {
                        wordbook_id: "cet4-core".to_owned(),
                        total: 2000,
                        known: 0,
                        learning: 0,
                        ignored: 0,
                        remaining: 2000,
                    },
                    batch: vec![mk_entry("abandon")],
                },
            ))
            .unwrap();
        state.drain_events();
        assert_eq!(
            state
                .wordbook
                .active_wordbook_progress
                .as_ref()
                .unwrap()
                .total,
            3846,
            "stale WordbookBatchLoaded must not overwrite new scope total"
        );
        assert_eq!(state.wordbook.active_wordbook_batch.len(), 1);
        assert_eq!(state.wordbook.active_wordbook_batch[0].lemma, "ability");
    }
}
