use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    ALL_ERROR_TAGS, MistakeSource, RemediationDrillKind, ShadowingSourceKind, WordFamiliarity,
    compute_mistake_insights_with_boundary, error_tag_label_zh,
};
use rune::{El, TextStyle, col, el, row, text};

use crate::state::{AppState, LibraryTab, now_utc_ms};
use crate::views::common::{
    elevated_card, empty_block, page, render_wavy_diff_panel, soft_shadow, wavy_error_input,
};
use crate::views::vocabulary;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let switcher = Segmented::new(
        "library-tab-switcher",
        vec![
            SegmentedOption::new(LibraryTab::WordStates.key(), "词态追踪"),
            SegmentedOption::new(LibraryTab::SavedItems.key(), "收藏与卡片"),
            SegmentedOption::new(LibraryTab::Mistakes.key(), "错题本"),
        ],
        s.library_tab.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.library_tab = match val {
            "saved_items" => LibraryTab::SavedItems,
            "mistakes" => LibraryTab::Mistakes,
            _ => LibraryTab::WordStates,
        };
    })
    .build(ui);

    let inner = match s.library_tab {
        LibraryTab::WordStates => render_word_states(s, ui),
        LibraryTab::SavedItems => vocabulary::view(s, ui),
        LibraryTab::Mistakes => render_mistakes(s, ui),
    };

    col().w_full().gap(20.0).child(switcher).child(inner)
}

fn render_word_states(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let needle = s.word_state_search_edit.text.trim().to_ascii_lowercase();

    let mut chips = row().gap(8.0).center_y();
    chips = chips.child(
        CheckableTag::new("ws-filter-all", "全部", s.word_state_filter.is_none())
            .on_change(|st: &mut AppState| st.word_state_filter = None)
            .build(ui),
    );
    for state in [
        WordFamiliarity::New,
        WordFamiliarity::Learning,
        WordFamiliarity::Known,
        WordFamiliarity::Ignored,
    ] {
        chips = chips.child(
            CheckableTag::new(
                format!("ws-filter-{}", state.as_str()),
                state.label_zh(),
                s.word_state_filter == Some(state),
            )
            .on_change(move |st: &mut AppState| st.word_state_filter = Some(state))
            .build(ui),
        );
    }

    let mut rows_data: Vec<_> = s
        .word_states
        .values()
        .filter(|ws| s.word_state_filter.is_none_or(|f| ws.state == f))
        .filter(|ws| needle.is_empty() || ws.lemma.contains(&needle))
        .collect();
    rows_data.sort_by_key(|ws| std::cmp::Reverse(ws.updated_at));

    let total_matched = rows_data.len();
    let visible_limit = s.word_state_visible_limit.max(60);
    let shown_count = total_matched.min(visible_limit);

    let list_body = if rows_data.is_empty() {
        empty_block(
            ui,
            "暂无匹配的词态记录。在「分级精读」或「背词书」中标记单词后会自动汇总到这里。",
            None,
        )
    } else {
        let mut rows_col =
            col()
                .w_full()
                .gap(10.0)
                .children(rows_data.into_iter().take(visible_limit).map(|ws| {
                    let speak_w = ws.lemma.clone();
                    let known_w = ws.lemma.clone();
                    let learn_w = ws.lemma.clone();
                    let rev_w = ws.lemma.clone();
                    let brief_meaning = lookup_brief_meaning(s, &ws.lemma);
                    soft_shadow(
                        el().key(format!("ws-row-{}", ws.lemma))
                            .w_full()
                            .radius(10.0)
                            .fill(theme.color_bg_container)
                            .border(1.0, theme.color_border_secondary)
                            .padding(14.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .center_y()
                                    .gap(10.0)
                                    .child(
                                        col()
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .gap(4.0)
                                            .child(
                                                Flex::new()
                                                    .wrap(true)
                                                    .align(FlexAlign::Center)
                                                    .gap(FlexGap::Px(8.0))
                                                    .child(
                                                        Text::new(&ws.lemma)
                                                            .key(format!("ws-lemma-{}", ws.lemma))
                                                            .strong(true)
                                                            .copyable_default()
                                                            .build(ui),
                                                    )
                                                    .child(
                                                        Tag::new(ws.state.label_zh())
                                                            .color(match ws.state {
                                                                WordFamiliarity::Known => {
                                                                    TagColor::Success
                                                                }
                                                                WordFamiliarity::Learning => {
                                                                    TagColor::Warning
                                                                }
                                                                WordFamiliarity::Ignored => {
                                                                    TagColor::Default
                                                                }
                                                                WordFamiliarity::New => {
                                                                    TagColor::Processing
                                                                }
                                                            })
                                                            .build(ui),
                                                    )
                                                    .child(
                                                        text(format!(
                                                            "见过 {} 次 · 查词 {} 次",
                                                            ws.seen_count, ws.lookup_count
                                                        ))
                                                        .font(theme.font_sm())
                                                        .color(theme.color_text_secondary),
                                                    )
                                                    .build(ui),
                                            )
                                            .children(
                                                brief_meaning.map(|m| {
                                                    Paragraph::new(m).secondary().build(ui)
                                                }),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .shrink_by(0.0)
                                            .gap(6.0)
                                            .child(
                                                Button::new("发音")
                                                    .key(format!("ws-tts-{}", ws.lemma))
                                                    .size(ComponentSize::Small)
                                                    .text_btn()
                                                    .icon(&icons::PLAY_CIRCLE)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.speak_english(&speak_w);
                                                    })
                                                    .build(ui),
                                            )
                                            .child(
                                                Button::new("认识")
                                                    .key(format!("ws-known-{}", ws.lemma))
                                                    .size(ComponentSize::Small)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.mark_word_familiarity(
                                                            known_w.clone(),
                                                            None,
                                                            WordFamiliarity::Known,
                                                            false,
                                                        );
                                                    })
                                                    .build(ui),
                                            )
                                            .child(
                                                Button::new("学习中")
                                                    .key(format!("ws-learn-{}", ws.lemma))
                                                    .size(ComponentSize::Small)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.mark_word_familiarity(
                                                            learn_w.clone(),
                                                            None,
                                                            WordFamiliarity::Learning,
                                                            false,
                                                        );
                                                    })
                                                    .build(ui),
                                            )
                                            .child(
                                                Button::new("加入复习")
                                                    .key(format!("ws-rev-{}", ws.lemma))
                                                    .primary()
                                                    .size(ComponentSize::Small)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.add_word_to_review(
                                                            rev_w.clone(),
                                                            String::new(),
                                                            None,
                                                            Some("library".to_owned()),
                                                        );
                                                    })
                                                    .build(ui),
                                            ),
                                    ),
                            ),
                        theme,
                    )
                }));
        if total_matched > shown_count {
            let remaining = total_matched - shown_count;
            let mut footer = row().w_full().center().gap(10.0).child(
                Button::new(format!("加载更多（+60，剩余 {remaining} 词）"))
                    .key("ws-load-more")
                    .on_press(|st: &mut AppState| {
                        st.word_state_visible_limit =
                            st.word_state_visible_limit.max(60).saturating_add(60);
                    })
                    .build(ui),
            );
            if total_matched <= 500 {
                footer = footer.child(
                    Button::new("显示全部")
                        .key("ws-show-all")
                        .text_btn()
                        .on_press(move |st: &mut AppState| {
                            st.word_state_visible_limit = total_matched;
                        })
                        .build(ui),
                );
            }
            rows_col = rows_col.child(footer);
        }
        rows_col
    };

    let body = elevated_card(
        Card::new()
            .key("ws-card")
            .title(if total_matched > shown_count {
                format!(
                    "词态追踪（共 {} 词，已显示 {shown_count} / {total_matched}）",
                    s.word_states.len()
                )
            } else {
                format!("词态追踪（共 {} 词）", s.word_states.len())
            })
            .extra(
                Input::new("ws-search-input", &s.word_state_search_edit)
                    .prefix_icon(&icons::SEARCH)
                    .placeholder("搜索单词...")
                    .width(200.0)
                    .on_edit(|st: &mut AppState| &mut st.word_state_search_edit)
                    .build(ui),
            )
            .child(col().w_full().gap(14.0).child(chips).child(list_body)),
        ui,
    );

    page(
        ui,
        Some("词库与错题 · LingQ 词汇状态".to_owned()),
        "词库与错题",
        Some("跨所有课程同步的单词掌握状态、收藏卡片与待消灭错题本".to_owned()),
        None,
        body,
    )
}

fn render_mistakes(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let insights =
        compute_mistake_insights_with_boundary(&s.mistakes, now_utc_ms(), s.current_day_boundary());
    let unresolved_count = insights.unresolved_count;
    let needle = s.mistakes_ui.search_edit.text.trim().to_ascii_lowercase();

    let visible: Vec<_> = s
        .mistakes
        .iter()
        .filter(|m| s.show_resolved_mistakes || !m.resolved)
        .filter(|m| {
            s.mistakes_ui
                .source_filter
                .is_none_or(|f| m.source == Some(f))
        })
        .filter(|m| {
            s.mistakes_ui.error_tag_filter.as_deref().is_none_or(|t| {
                m.error_tag.as_deref() == Some(t)
                    || m.error_type.as_deref() == Some(t)
                    || m.source.map(MistakeSource::as_str) == Some(t)
            })
        })
        .filter(|m| {
            needle.is_empty()
                || m.corrected.to_ascii_lowercase().contains(&needle)
                || m.original.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    let header_actions = row()
        .gap(10.0)
        .center_y()
        .child(Text::new("显示已解决").secondary().build(ui))
        .child(
            Switch::new("mistakes-show-resolved", s.show_resolved_mistakes)
                .on_change(|st: &mut AppState| {
                    st.show_resolved_mistakes = !st.show_resolved_mistakes;
                })
                .build(ui),
        )
        .child(
            Button::new(format!("离线专项回炉 ({unresolved_count})"))
                .key("mistakes-launch-remediation")
                .primary()
                .disabled(unresolved_count == 0)
                .on_press(|st: &mut AppState| {
                    let src = st.mistakes_ui.source_filter;
                    let tag = st.mistakes_ui.error_tag_filter.clone();
                    st.start_offline_mistake_remediation(src, tag);
                })
                .build(ui),
        )
        .child(
            Button::new("送入 FSRS")
                .key("mistakes-launch-drill")
                .disabled(unresolved_count == 0)
                .on_press(|st: &mut AppState| st.launch_mistake_review_queue())
                .build(ui),
        );

    let insights_strip = (!insights.top_weekly_tags.is_empty()).then(|| {
        let mut chips = row().gap(8.0).center_y();
        for item in &insights.top_weekly_tags {
            let active = s.mistakes_ui.error_tag_filter.as_deref() == Some(item.tag.as_str());
            let tag_key = item.tag.clone();
            chips = chips.child(
                CheckableTag::new(
                    format!("mistake-top-tag-{}", item.tag),
                    format!("{} · {}次", item.label_zh, item.weighted_count),
                    active,
                )
                .on_change(move |st: &mut AppState| {
                    if st.mistakes_ui.error_tag_filter.as_deref() == Some(tag_key.as_str()) {
                        st.mistakes_ui.error_tag_filter = None;
                    } else {
                        st.mistakes_ui.error_tag_filter = Some(tag_key.clone());
                    }
                })
                .build(ui),
            );
        }
        el().w_full()
            .radius(10.0)
            .fill(theme.color_fill_quaternary)
            .border(1.0, theme.color_border_secondary)
            .px(14.0)
            .py(10.0)
            .child(
                Flex::new()
                    .wrap(true)
                    .align(FlexAlign::Center)
                    .gap(FlexGap::Px(10.0))
                    .child(
                        text("近 7 天最常错 Top 5：")
                            .font(theme.font_strong())
                            .color(theme.color_text),
                    )
                    .child(chips)
                    .build(ui),
            )
    });

    let mut source_opts = vec![SelectOption::new("all", "全部来源")];
    for src in MistakeSource::ALL {
        source_opts.push(SelectOption::new(src.as_str(), src.label_zh()));
    }
    let source_val = s
        .mistakes_ui
        .source_filter
        .map(MistakeSource::as_str)
        .unwrap_or("all");

    let mut tag_opts = vec![SelectOption::new("all", "全部错因")];
    for (k, lbl) in ALL_ERROR_TAGS {
        tag_opts.push(SelectOption::new(k, lbl));
    }
    let tag_val = s.mistakes_ui.error_tag_filter.as_deref().unwrap_or("all");

    let filter_bar = Flex::new()
        .wrap(true)
        .align(FlexAlign::Center)
        .gap(FlexGap::Px(10.0))
        .child(
            Select::new("mistakes-source-filter", source_opts)
                .value(Some(source_val))
                .width(140.0)
                .on_choose::<AppState>(|st, v, _| {
                    st.mistakes_ui.source_filter = if v == "all" {
                        None
                    } else {
                        v.parse::<MistakeSource>().ok()
                    };
                })
                .build(ui),
        )
        .child(
            Select::new("mistakes-tag-filter", tag_opts)
                .value(Some(tag_val))
                .width(160.0)
                .on_choose::<AppState>(|st, v, _| {
                    st.mistakes_ui.error_tag_filter =
                        if v == "all" { None } else { Some(v.to_owned()) };
                })
                .build(ui),
        )
        .child(
            Input::new("mistakes-search-input", &s.mistakes_ui.search_edit)
                .prefix_icon(&icons::SEARCH)
                .placeholder("搜索原错或正确答案...")
                .width(220.0)
                .on_edit(|st: &mut AppState| &mut st.mistakes_ui.search_edit)
                .build(ui),
        )
        .children(
            (s.mistakes_ui.source_filter.is_some()
                || s.mistakes_ui.error_tag_filter.is_some()
                || !needle.is_empty())
            .then(|| {
                Button::new("清空筛选")
                    .key("mistakes-clear-filters")
                    .size(ComponentSize::Small)
                    .text_btn()
                    .on_press(|st: &mut AppState| {
                        st.mistakes_ui.source_filter = None;
                        st.mistakes_ui.error_tag_filter = None;
                        st.mistakes_ui.search_edit = rune::TextEdit::default();
                    })
                    .build(ui)
            }),
        )
        .build(ui);

    let remediation_card = s
        .mistakes_ui
        .remediation
        .as_ref()
        .map(|sess| render_remediation_card(s, sess, ui));

    let remediation_active = s
        .mistakes_ui
        .remediation
        .as_ref()
        .is_some_and(|r| !r.is_finished());

    let list_body = if remediation_active {
        Alert::new("离线回炉进行中，为避免剧透已暂时折叠错题答案列表；完成或退出回炉后自动恢复。")
            .key("mistakes-spoiler-guard")
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui)
    } else if visible.is_empty() {
        empty_block(
            ui,
            if unresolved_count == 0 {
                "太棒了，当前没有待解决的错题！"
            } else {
                "当前筛选条件下没有匹配的错题。"
            },
            None,
        )
    } else {
        col()
            .w_full()
            .gap(10.0)
            .children(visible.into_iter().map(|m| {
                let mid = m.id;
                let speak_corr = m.corrected.clone();
                let shadow_corr = m.corrected.clone();
                let pair_key_opt = m.phoneme_pair_key.clone();
                soft_shadow(
                    el().key(format!("mistake-row-{}", m.id))
                        .w_full()
                        .radius(10.0)
                        .fill(if m.resolved {
                            theme.color_fill_quaternary
                        } else {
                            theme.color_bg_container
                        })
                        .border(
                            1.0,
                            if m.resolved {
                                theme.color_border_secondary
                            } else {
                                theme.warning.border
                            },
                        )
                        .padding(14.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(12.0)
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(4.0)
                                        .child(
                                            Flex::new()
                                                .wrap(true)
                                                .align(FlexAlign::Center)
                                                .gap(FlexGap::Px(6.0))
                                                .children(m.source.map(|src| {
                                                    Tag::new(src.label_zh())
                                                        .color(match src {
                                                            MistakeSource::Pronunciation => {
                                                                TagColor::Processing
                                                            }
                                                            MistakeSource::Spelling => {
                                                                TagColor::Error
                                                            }
                                                            MistakeSource::Listening => {
                                                                TagColor::Warning
                                                            }
                                                            MistakeSource::Vocab => {
                                                                TagColor::Success
                                                            }
                                                            _ => TagColor::Default,
                                                        })
                                                        .build(ui)
                                                }))
                                                .children(m.error_tag.as_deref().map(|t| {
                                                    Tag::new(error_tag_label_zh(t))
                                                        .color(TagColor::Warning)
                                                        .build(ui)
                                                }))
                                                .children(
                                                    (m.error_tag.is_none())
                                                        .then(|| {
                                                            m.error_type.as_deref().map(|et| {
                                                                Tag::new(et)
                                                                    .color(TagColor::Warning)
                                                                    .build(ui)
                                                            })
                                                        })
                                                        .flatten(),
                                                )
                                                .children((m.occurrence_count > 1).then(|| {
                                                    Tag::new(format!("×{}", m.occurrence_count))
                                                        .color(TagColor::Error)
                                                        .build(ui)
                                                }))
                                                .children((!m.resolved).then(|| {
                                                    Tag::new(format!(
                                                        "连对 {}/3 天",
                                                        m.correct_streak
                                                    ))
                                                    .color(if m.correct_streak > 0 {
                                                        TagColor::Processing
                                                    } else {
                                                        TagColor::Default
                                                    })
                                                    .build(ui)
                                                }))
                                                .children(m.resolved.then(|| {
                                                    Tag::new("已解决")
                                                        .color(TagColor::Success)
                                                        .build(ui)
                                                }))
                                                .build(ui),
                                        )
                                        .child(
                                            Paragraph::new(format!("原错：{}", m.original))
                                                .secondary()
                                                .build(ui),
                                        )
                                        .child(
                                            Paragraph::new(&m.corrected)
                                                .key(format!("mistake-corr-{}", m.id))
                                                .strong(true)
                                                .copyable_default()
                                                .build(ui),
                                        ),
                                )
                                .child(
                                    row()
                                        .shrink_by(0.0)
                                        .gap(6.0)
                                        .center_y()
                                        .children(pair_key_opt.map(|pk| {
                                            Button::new("去练对比音")
                                                .key(format!("mistake-phonetics-{}", m.id))
                                                .size(ComponentSize::Small)
                                                .on_press(move |st: &mut AppState| {
                                                    st.open_phonetics_from_mistake(&pk);
                                                })
                                                .build(ui)
                                        }))
                                        .child(
                                            Button::new("去跟读")
                                                .key(format!("mistake-shadow-{}", m.id))
                                                .size(ComponentSize::Small)
                                                .text_btn()
                                                .icon(&icons::AUDIO)
                                                .on_press(move |st: &mut AppState| {
                                                    st.open_shadowing_with_target(
                                                        ShadowingSourceKind::Mistake,
                                                        shadow_corr.clone(),
                                                        None,
                                                        None,
                                                        None,
                                                    );
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("朗读")
                                                .key(format!("mistake-tts-{}", m.id))
                                                .size(ComponentSize::Small)
                                                .text_btn()
                                                .icon(&icons::PLAY_CIRCLE)
                                                .on_press(move |st: &mut AppState| {
                                                    st.speak_english(&speak_corr);
                                                })
                                                .build(ui),
                                        )
                                        .children((!m.resolved).then(|| {
                                            Button::new("标为已解决")
                                                .key(format!("mistake-resolve-{}", m.id))
                                                .size(ComponentSize::Small)
                                                .on_press(move |st: &mut AppState| {
                                                    st.resolve_mistake(mid);
                                                })
                                                .build(ui)
                                        })),
                                ),
                        ),
                    theme,
                )
            }))
    };

    let body = elevated_card(
        Card::new()
            .key("mistakes-notebook-card")
            .title(format!("错题本（未解决 {unresolved_count} 条）"))
            .extra(header_actions)
            .child(
                col()
                    .w_full()
                    .gap(14.0)
                    .children(insights_strip)
                    .child(filter_bar)
                    .children(remediation_card)
                    .child(list_body),
            ),
        ui,
    );

    page(
        ui,
        Some("词库与错题 · 多源归因与换题型回炉".to_owned()),
        "错题本",
        Some(
            "自动汇总复习、背词书、辨音与精听错题；跨 3 个不同日期换题型答对自动标为已解决"
                .to_owned(),
        ),
        None,
        body,
    )
}

fn render_remediation_card(
    s: &AppState,
    sess: &english_core::MistakeRemediationSession,
    ui: &UiCtx,
) -> El {
    let theme = ui.theme();
    let header_extra = Button::new("退出回炉")
        .key("rem-close-btn")
        .size(ComponentSize::Small)
        .on_press(|st: &mut AppState| st.close_mistake_remediation())
        .build(ui);

    let Some(item) = sess.current() else {
        return el()
            .key("mistakes-remediation-done")
            .w_full()
            .radius(10.0)
            .fill(theme.success.bg)
            .border(1.0, theme.success.border)
            .padding(16.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .child(
                        text(format!(
                            "本轮离线专项回炉已完成！答对 {} / {} 题",
                            sess.passed_count, sess.answered_count
                        ))
                        .font(theme.font_strong())
                        .color(theme.success.text),
                    )
                    .child(header_extra),
            );
    };

    let play_target = item.target_text.clone();
    let feedback = s.mistakes_ui.remediation_last_feedback.as_ref();

    let drill_body = match item.drill_kind {
        RemediationDrillKind::MinimalPairLink => {
            let pk = item.phoneme_pair_key.clone().unwrap_or_default();
            row()
                .gap(10.0)
                .center_y()
                .child(
                    Button::new("打开对应最小对立对训练")
                        .key("rem-open-phonetics")
                        .primary()
                        .on_press(move |st: &mut AppState| st.open_phonetics_from_mistake(&pk))
                        .build(ui),
                )
                .child(
                    Button::new("跳过本题")
                        .key("rem-skip-pair")
                        .on_press(|st: &mut AppState| st.advance_mistake_remediation())
                        .build(ui),
                )
        }
        RemediationDrillKind::Choice => {
            col()
                .w_full()
                .gap(8.0)
                .children(item.options.iter().enumerate().map(|(oi, opt)| {
                    let is_picked = s.mistakes_ui.remediation_selected_choice == Some(oi);
                    let is_corr = oi == item.correct_idx;
                    let border = if feedback.is_some() && is_corr {
                        theme.success.base
                    } else if feedback.is_some() && is_picked && !is_corr {
                        theme.error.base
                    } else {
                        rune::Color::TRANSPARENT
                    };
                    Button::new(format!("{}. {opt}", oi + 1))
                        .key(format!("rem-choice-{oi}"))
                        .block(true)
                        .disabled(feedback.is_some())
                        .on_press(move |st: &mut AppState| st.submit_remediation_choice(oi))
                        .build(ui)
                        .border(1.5, border)
                }))
        }
        RemediationDrillKind::Spelling | RemediationDrillKind::Dictation => {
            let ranges = feedback
                .and_then(|fb| fb.diff.as_ref())
                .filter(|d| !d.passed)
                .map(|d| d.wrong_actual_ranges.as_slice())
                .unwrap_or(&[]);
            col()
                .w_full()
                .gap(10.0)
                .child(wavy_error_input(
                    ui,
                    "rem-typing-input",
                    &s.mistakes_ui.remediation_input_edit,
                    if item.drill_kind == RemediationDrillKind::Dictation {
                        "听音后输入完整句子，回车提交..."
                    } else {
                        "输入正确拼写，回车核对..."
                    },
                    ranges,
                    feedback.is_some_and(|fb| fb.passed),
                    |st: &mut AppState| &mut st.mistakes_ui.remediation_input_edit,
                    |st: &mut AppState, _| st.submit_remediation_typing(),
                ))
                .child(
                    row().gap(8.0).child(
                        Button::new("提交核对")
                            .key("rem-typing-submit")
                            .primary()
                            .disabled(feedback.is_some())
                            .on_press(|st: &mut AppState| st.submit_remediation_typing())
                            .build(ui),
                    ),
                )
        }
    };

    let fb_panel = feedback.map(|fb| {
        let mut msg = if fb.passed {
            if fb.auto_resolved {
                "回答正确！已跨天连续答对 3 次，自动标为已解决。".to_owned()
            } else if fb.same_day_repeat {
                "回答正确！（今日已计过 1 天连对，明天再来巩固）".to_owned()
            } else {
                format!(
                    "回答正确！连对进度 {}/3 天",
                    fb.streak_after.unwrap_or(item.correct_streak + 1)
                )
            }
        } else {
            format!("再巩固一次，连对已归零。正确答案：{}", fb.expected)
        };
        if let Some(diff) = fb.diff.as_ref()
            && !diff.passed
        {
            col().w_full().gap(8.0).child(render_wavy_diff_panel(
                ui,
                &fb.user_answer,
                &fb.expected,
                diff,
                Some(&msg),
                None,
            ))
        } else {
            col().w_full().gap(8.0).child(
                Alert::new(std::mem::take(&mut msg))
                    .alert_type(if fb.passed {
                        AlertType::Success
                    } else {
                        AlertType::Warning
                    })
                    .show_icon(true)
                    .build(ui),
            )
        }
        .child(
            row().child(
                Button::new("下一题 (Enter)")
                    .key("rem-next-btn")
                    .primary()
                    .on_press(|st: &mut AppState| st.advance_mistake_remediation())
                    .build(ui),
            ),
        )
    });

    el().key("mistakes-remediation-card")
        .w_full()
        .radius(12.0)
        .fill(theme.primary.bg.alpha(0.55))
        .border(1.0, theme.primary.border)
        .padding(16.0)
        .child(
            col()
                .w_full()
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(10.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    Tag::new(format!(
                                        "离线换题型回炉 {} / {}",
                                        sess.index + 1,
                                        sess.items.len()
                                    ))
                                    .color(TagColor::Processing)
                                    .build(ui),
                                )
                                .child(
                                    Tag::new(item.drill_kind.label_zh())
                                        .color(TagColor::Warning)
                                        .build(ui),
                                )
                                .child(
                                    Button::new("播放提示音")
                                        .key("rem-play-audio")
                                        .size(ComponentSize::Small)
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(move |st: &mut AppState| {
                                            st.speak_english(&play_target);
                                        })
                                        .build(ui),
                                ),
                        )
                        .child(header_extra),
                )
                .child(
                    text(&item.prompt_zh)
                        .font(TextStyle::new(15.0, 500.0).lh(22.0))
                        .color(theme.color_text)
                        .wrap(),
                )
                .child(drill_body)
                .children(fb_panel),
        )
}

fn lookup_brief_meaning(s: &AppState, lemma: &str) -> Option<String> {
    let key = lemma.trim().to_ascii_lowercase();
    if let Some(entry) = s
        .builtin_lexicon
        .iter()
        .find(|e| e.lemma.eq_ignore_ascii_case(&key))
    {
        let zh = entry.zh_meaning.trim();
        if !zh.is_empty() {
            return Some(truncate_meaning(zh));
        }
    }
    let ext = english_storage::seeds::lookup_extended_lexicon(&key)?;
    let zh = ext.zh_meaning.trim();
    if !zh.is_empty() {
        return Some(truncate_meaning(zh));
    }
    ext.en_brief
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(truncate_meaning)
}

fn truncate_meaning(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    let mut chars = first_line.chars();
    let short: String = chars.by_ref().take(18).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}
