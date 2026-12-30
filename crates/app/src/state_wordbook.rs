use std::path::Path;
use std::sync::Arc;

use antd_rune::prelude::NoticeKind;
use english_core::{
    ExamWordbookScope, ExamWordbookScopes, effective_exam_wordbook_scope, is_exam_wordbook_slug,
};
use toml::Value;

use crate::events::{AppEvent, ErrorScope, ExamWordbookScopeAppliedPayload};
use crate::state::AppState;

fn write_exam_scope_in_config(
    config_path: &Path,
    slug: &str,
    scope: ExamWordbookScope,
) -> Result<(), String> {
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
        scope_tbl
            .as_table_mut()
            .expect("exam_wordbook_scope is a TOML table")
            .insert(slug.to_owned(), Value::String(scope.as_str().to_owned()));
        Ok(())
    })
    .map_err(|e| e.to_string())
}

impl AppState {
    pub fn effective_exam_wordbook_scope(&self, slug: &str) -> ExamWordbookScope {
        effective_exam_wordbook_scope(&self.exam_wordbook_scopes, slug)
    }

    /// Switches an exam wordbook (`cet4-core`, `cet6-core`, `ky-core`) between Core 2,000 and
    /// Full syllabus asynchronously off the UI thread. Persists to `config.toml` under
    /// `[study.exam_wordbook_scope]`, reconciles `wordbook_words` in a single SQLite transaction,
    /// serializes rapid clicks with last-request-wins sequence filtering, and rolls back cleanly
    /// on failure without losing user word states or reviews.
    pub fn set_exam_wordbook_scope(&mut self, slug: String, scope: ExamWordbookScope) {
        if !is_exam_wordbook_slug(&slug) {
            return;
        }
        let current = effective_exam_wordbook_scope(&self.exam_wordbook_scopes, &slug);
        if !self.wordbook_scope_applying && current == scope {
            return;
        }

        let prev_applied_scope =
            effective_exam_wordbook_scope(&self.applied_exam_wordbook_scopes, &slug);
        self.exam_wordbook_scopes.insert(slug.clone(), scope);
        self.wordbook_scope_latest_seq = self.wordbook_scope_latest_seq.saturating_add(1);
        let req_seq = self.wordbook_scope_latest_seq;
        self.wordbook_scope_applying = true;

        let mut target_scopes: ExamWordbookScopes = self.applied_exam_wordbook_scopes.clone();
        for (k, &v) in &self.exam_wordbook_scopes {
            target_scopes.insert(k.clone(), v);
        }
        target_scopes.insert(slug.clone(), scope);

        let config_path = self.paths.config_path.clone();
        let storage = Arc::clone(&self.storage);
        let serial_lock = Arc::clone(&self.wordbook_scope_serial_lock);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let daily_new = self.profile.daily_new_words.max(1) as usize;
        let active_wb_id = self.profile.active_wordbook_id.clone();

        self.runtime.spawn(async move {
            let _permit = serial_lock.lock().await;
            let slug_for_work = slug.clone();
            let res = tokio::task::spawn_blocking(
                move || -> Result<ExamWordbookScopeAppliedPayload, String> {
                    // Step 1: persist target scope to config.toml under shared atomic config lock.
                    write_exam_scope_in_config(&config_path, &slug_for_work, scope)?;

                    // Step 2: reconcile SQLite wordbook_words in one transaction; on failure,
                    // compensate config.toml back to previous persisted scope.
                    let db_res = (|| -> Result<ExamWordbookScopeAppliedPayload, String> {
                        let st = storage.lock().map_err(|e| e.to_string())?;
                        st.apply_exam_wordbook_scopes(&target_scopes)
                            .map_err(|e| e.to_string())?;
                        let wordbooks = st.list_wordbooks().map_err(|e| e.to_string())?;
                        let active_batch =
                            if active_wb_id.as_deref() == Some(slug_for_work.as_str()) {
                                let progress = st
                                    .wordbook_progress(&slug_for_work)
                                    .map_err(|e| e.to_string())?;
                                let batch = st
                                    .wordbook_next_new_words(&slug_for_work, daily_new)
                                    .map_err(|e| e.to_string())?;
                                Some((progress, batch))
                            } else {
                                None
                            };
                        Ok(ExamWordbookScopeAppliedPayload {
                            scope,
                            wordbooks,
                            active_batch,
                        })
                    })();

                    if db_res.is_err() {
                        let _ = write_exam_scope_in_config(
                            &config_path,
                            &slug_for_work,
                            prev_applied_scope,
                        );
                    }
                    db_res
                },
            )
            .await;

            let result = match res {
                Ok(inner) => inner,
                Err(join_err) => Err(join_err.to_string()),
            };
            let _ = tx.send(AppEvent::ExamWordbookScopeApplied {
                req_seq,
                slug,
                result,
            });
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub(crate) fn apply_exam_wordbook_scope_applied(
        &mut self,
        req_seq: u64,
        slug: String,
        result: Result<ExamWordbookScopeAppliedPayload, String>,
    ) {
        if req_seq < self.wordbook_scope_applied_seq {
            return;
        }
        self.wordbook_scope_applied_seq = req_seq;
        if req_seq != self.wordbook_scope_latest_seq {
            return;
        }
        self.wordbook_scope_applying = false;

        match result {
            Ok(payload) => {
                self.exam_wordbook_scopes
                    .insert(slug.clone(), payload.scope);
                self.applied_exam_wordbook_scopes
                    .insert(slug.clone(), payload.scope);
                self.wordbooks = payload.wordbooks;
                if self.profile.active_wordbook_id.as_deref() == Some(slug.as_str())
                    && let Some((progress, batch)) = payload.active_batch
                {
                    self.active_wordbook_progress = Some(progress);
                    self.active_wordbook_batch = batch;
                    self.sync_wordbook_quiz_for_current();
                }
                let word_count = self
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
            Err(message) => {
                if let Some(&prev) = self.applied_exam_wordbook_scopes.get(&slug) {
                    self.exam_wordbook_scopes.insert(slug, prev);
                } else {
                    self.exam_wordbook_scopes.remove(&slug);
                }
                let full_msg = format!("切换词书范围失败：{message}");
                self.logger.error(&full_msg);
                self.last_error = Some((ErrorScope::Wordbook, full_msg.clone(), true));
                self.messages.error(full_msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use antd_rune::prelude::DesktopHost;
    use english_ai::AiConfig;
    use english_core::{ExamWordbookScope, Wordbook};
    use tempfile::tempdir;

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
            .applied_exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Core);
        state
            .exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Full);
        state.wordbook_scope_latest_seq = 2;
        state.wordbook_scope_applying = true;

        // Stale req_seq = 1 failure must NOT clear applying or roll back newer optimistic value.
        state
            .event_tx
            .send(AppEvent::ExamWordbookScopeApplied {
                req_seq: 1,
                slug: "cet4-core".to_owned(),
                result: Err("stale error".to_owned()),
            })
            .unwrap();
        state.drain_events();
        assert!(state.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Full
        );

        // Current req_seq = 2 error rolls back to applied_exam_wordbook_scopes (Core).
        state
            .event_tx
            .send(AppEvent::ExamWordbookScopeApplied {
                req_seq: 2,
                slug: "cet4-core".to_owned(),
                result: Err("config corrupt".to_owned()),
            })
            .unwrap();
        state.drain_events();
        assert!(!state.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Core
        );
        assert!(state.last_error.is_some());

        // Newer req_seq = 3 success updates wordbooks and applied scope.
        state
            .exam_wordbook_scopes
            .insert("cet4-core".to_owned(), ExamWordbookScope::Full);
        state.wordbook_scope_latest_seq = 3;
        state.wordbook_scope_applying = true;
        let updated_wb = Wordbook {
            id: "cet4-core".to_owned(),
            slug: "cet4-core".to_owned(),
            title: "大学英语四级核心词".to_owned(),
            description: "CET-4".to_owned(),
            cefr_range: "B1-B2".to_owned(),
            goal_tag: "exam".to_owned(),
            word_count: 3846,
        };
        state
            .event_tx
            .send(AppEvent::ExamWordbookScopeApplied {
                req_seq: 3,
                slug: "cet4-core".to_owned(),
                result: Ok(ExamWordbookScopeAppliedPayload {
                    scope: ExamWordbookScope::Full,
                    wordbooks: vec![updated_wb],
                    active_batch: None,
                }),
            })
            .unwrap();
        state.drain_events();
        assert!(!state.wordbook_scope_applying);
        assert_eq!(
            state.effective_exam_wordbook_scope("cet4-core"),
            ExamWordbookScope::Full
        );
        assert_eq!(state.wordbooks.len(), 1);
        assert_eq!(state.wordbooks[0].word_count, 3846);
    }
}
