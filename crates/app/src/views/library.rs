use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::WordFamiliarity;
use rune::{El, col, el, row, text};

use crate::state::{AppState, LibraryTab};
use crate::views::common::{elevated_card, empty_block, page, soft_shadow};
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
    rows_data.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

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
        let mut rows_col = col().w_full().gap(10.0).children(
            rows_data
                .into_iter()
                .take(visible_limit)
                .map(|ws| {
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
                                                                WordFamiliarity::Known => TagColor::Success,
                                                                WordFamiliarity::Learning => TagColor::Warning,
                                                                WordFamiliarity::Ignored => TagColor::Default,
                                                                WordFamiliarity::New => TagColor::Processing,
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
                                            .children(brief_meaning.map(|m| {
                                                Paragraph::new(m)
                                                    .secondary()
                                                    .build(ui)
                                            })),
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
                }),
        );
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
                format!("词态追踪（共 {} 词，已显示 {shown_count} / {total_matched}）", s.word_states.len())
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
    let unresolved_count = s.mistakes.iter().filter(|m| !m.resolved).count();
    let visible: Vec<_> = s
        .mistakes
        .iter()
        .filter(|m| s.show_resolved_mistakes || !m.resolved)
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
            Button::new(format!("消灭错题 ({unresolved_count})"))
                .key("mistakes-launch-drill")
                .primary()
                .disabled(unresolved_count == 0)
                .on_press(|st: &mut AppState| st.launch_mistake_review_queue())
                .build(ui),
        );

    let list_body = if visible.is_empty() {
        empty_block(ui, "太棒了，当前没有待解决的错题！", None)
    } else {
        col().w_full().gap(10.0).children(visible.into_iter().map(|m| {
            let mid = m.id;
            let speak_corr = m.corrected.clone();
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
                                        row()
                                            .gap(6.0)
                                            .center_y()
                                            .children(m.error_type.as_deref().map(|et| {
                                                Tag::new(et).color(TagColor::Warning).build(ui)
                                            }))
                                            .children(m.source.map(|src| {
                                                Tag::new(src.as_str()).color(TagColor::Default).build(ui)
                                            }))
                                            .children(m.resolved.then(|| {
                                                Tag::new("已解决").color(TagColor::Success).build(ui)
                                            })),
                                    )
                                    .child(
                                        Paragraph::new(format!("原句：{}", m.original))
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
                                    .gap(8.0)
                                    .center_y()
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
            .child(list_body),
        ui,
    );

    page(
        ui,
        Some("词库与错题 · 错题回流".to_owned()),
        "错题本",
        Some("将口语与练习中捕捉到的薄弱表达一键送入 FSRS 定向巩固".to_owned()),
        None,
        body,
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
