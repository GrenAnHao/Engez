use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::CardType;
use rune::{El, col, el, row};

use crate::events::AsyncStatus;
use crate::state::{AiExplainResult, AppState};
use crate::views::common::{elevated_card, item_kind_label, soft_shadow};

/// Full-width inline editor card for the currently selected item in `收藏与卡片`.
pub fn render_item_detail_card(s: &AppState, ui: &UiCtx) -> Option<El> {
    let item_id = s.lexicon.selected_vocab_item_id?;
    let item = s.lexicon.items.iter().find(|i| i.id == item_id)?;
    let count = s
        .lexicon
        .card_counts_by_item
        .get(&item.id)
        .copied()
        .unwrap_or(0);
    let ct_value = s.lexicon.vocab_manual_card_type.as_str();
    let speak_text = item.text.clone();

    let extra = row()
        .gap(8.0)
        .center_y()
        .child(
            Button::new("朗读")
                .key(format!("vocab-detail-tts-{}", item.id))
                .size(ComponentSize::Small)
                .text_btn()
                .icon(&icons::PLAY_CIRCLE)
                .on_press(move |st: &mut AppState| st.speak_english(&speak_text))
                .build(ui),
        )
        .child(
            Button::new("收起详情")
                .key("vocab-detail-close")
                .size(ComponentSize::Small)
                .text_btn()
                .icon(&icons::CLOSE)
                .on_press(|st: &mut AppState| st.lexicon.selected_vocab_item_id = None)
                .build(ui),
        )
        .child(
            antd_rune::feedback::Popconfirm::uncontrolled(
                format!("vocab-delete-item-pop-{}", item.id),
                format!("删除该词条及 {count} 张卡片？"),
                Button::new("删除词条")
                    .key(format!("vocab-delete-item-btn-{}", item.id))
                    .size(ComponentSize::Small)
                    .text_btn()
                    .danger(true)
                    .build(ui),
            )
            .description("将级联删除该词条、下属复习卡片与复习记录，操作不可撤销。")
            .ok_text("删除")
            .cancel_text("取消")
            .ok_danger(true)
            .disabled(s.backup.pending_deletions > 0)
            .on_confirm(move |st: &mut AppState, _tx| st.request_delete_vocab_item(item_id))
            .build(ui),
        );

    let left_col = col()
        .w_full()
        .gap(10.0)
        .child(Text::new("释义 / 翻译").secondary().build(ui))
        .child(
            Input::new("vocab-detail-trans", &s.lexicon.vocab_translation_edit)
                .placeholder("输入中文释义")
                .on_edit(|st: &mut AppState| &mut st.lexicon.vocab_translation_edit)
                .build(ui),
        )
        .child(Text::new("备注").secondary().build(ui))
        .child(
            TextArea::new("vocab-detail-note", &s.lexicon.vocab_note_edit)
                .rows(3)
                .placeholder("添加语境或个人笔记")
                .on_edit(|st: &mut AppState| &mut st.lexicon.vocab_note_edit)
                .build(ui),
        )
        .child(
            row().child(
                Button::new("保存修改")
                    .key("vocab-save-annotation")
                    .on_press(|st: &mut AppState| st.save_selected_vocab_annotation())
                    .build(ui),
            ),
        );

    let right_col = col()
        .w_full()
        .gap(12.0)
        .child(Text::new("手动生成卡片").strong(true).build(ui))
        .child(
            Text::new(format!("当前已关联卡片数：{count}"))
                .secondary()
                .build(ui),
        )
        .child(
            Select::new(
                "vocab-manual-card-type",
                vec![
                    SelectOption::new("word", "单词"),
                    SelectOption::new("sentence", "句子"),
                    SelectOption::new("listening", "听力"),
                    SelectOption::new("speaking", "口语"),
                ],
            )
            .value(Some(ct_value))
            .width(180.0)
            .on_choose::<AppState>(|st, v, _| {
                if let Ok(ct) = v.parse::<CardType>() {
                    st.lexicon.vocab_manual_card_type = ct;
                }
            })
            .build(ui),
        )
        .child(
            row().child(
                Button::new("生成卡片")
                    .key("vocab-create-card")
                    .primary()
                    .on_press(|st: &mut AppState| st.create_card_for_selected_vocab())
                    .build(ui),
            ),
        );

    let mut item_cards: Vec<&english_core::Card> = s
        .lexicon
        .cards
        .iter()
        .filter(|c| c.item_id == item_id)
        .collect();
    item_cards.sort_by_key(|c| c.created_at);
    let cards_list = if item_cards.is_empty() {
        col()
    } else {
        let mut c = col().w_full().gap(6.0);
        for card in item_cards {
            let cid = card.id;
            let preview: String = card.front.chars().take(36).collect();
            c = c.child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(8.0)
                    .child(
                        Text::new(format!("{} · {}", card.card_type.as_str(), preview))
                            .secondary()
                            .build(ui),
                    )
                    .child(
                        antd_rune::feedback::Popconfirm::uncontrolled(
                            format!("vocab-delete-card-pop-{}", cid),
                            "删除这张复习卡片？",
                            Button::new("删除")
                                .key(format!("vocab-delete-card-btn-{}", cid))
                                .size(ComponentSize::Small)
                                .text_btn()
                                .danger(true)
                                .build(ui),
                        )
                        .description("同时删除该卡的复习记录，保留词条本身。")
                        .ok_text("删除")
                        .cancel_text("取消")
                        .ok_danger(true)
                        .disabled(s.backup.pending_deletions > 0)
                        .on_confirm(move |st: &mut AppState, _tx| st.request_delete_card(cid))
                        .build(ui),
                    ),
            );
        }
        c
    };
    let right_col = right_col.child(cards_list);

    Some(elevated_card(
        Card::new()
            .key("vocab-detail-card")
            .title("词句详情与编辑")
            .extra(extra)
            .child(
                col()
                    .w_full()
                    .gap(14.0)
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .center_y()
                            .child(
                                Tag::new(item_kind_label(item.kind))
                                    .color(TagColor::Processing)
                                    .build(ui),
                            )
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    Text::new(&item.text)
                                        .key(format!("vocab-detail-text-{}", item.id))
                                        .strong(true)
                                        .copyable_default()
                                        .build(ui),
                                ),
                            ),
                    )
                    .child(Divider::new().build(ui))
                    .child(
                        Row::new()
                            .gutter(16.0, 16.0)
                            .cols(vec![Col::new(12, left_col), Col::new(12, right_col)])
                            .build(ui),
                    ),
            ),
        ui,
    ))
}

/// Full-width inline card for AI contextual explanations and draft card creation.
pub fn render_ai_explain_card(s: &AppState, ui: &UiCtx) -> Option<El> {
    if matches!(s.lexicon.ai_status, AsyncStatus::Idle) && !s.lexicon.ai_draft_open {
        return None;
    }

    let ai_block = match &s.lexicon.ai_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
        AsyncStatus::Error { message, retryable } => {
            let mut alert = Alert::new(message)
                .key("ai-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true);
            if *retryable && s.lexicon.pending_ai_retry.is_some() {
                alert = alert.action(
                    Button::new("重试")
                        .key("ai-retry-btn")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.retry_last_ai())
                        .build(ui),
                );
            }
            Some(alert.build(ui))
        }
        AsyncStatus::Ready(AiExplainResult::Word {
            word,
            context,
            data,
        }) => {
            let word_tts = word.clone();
            let mut block = col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            Text::new(word)
                                .key("ai-word-title")
                                .strong(true)
                                .copyable_default()
                                .map_part(TypographyPart::Text, |node, t| {
                                    node.font(t.font_lg_strong())
                                })
                                .build(ui),
                        )
                        .children(
                            data.phonetic
                                .as_deref()
                                .map(|p| Text::new(p).secondary().build(ui)),
                        )
                        .child(
                            Button::new("朗读")
                                .key("ai-word-tts")
                                .size(ComponentSize::Small)
                                .text_btn()
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(move |st: &mut AppState| st.speak_english(&word_tts))
                                .build(ui),
                        ),
                )
                .child(
                    Paragraph::new(format!("语境：{context}"))
                        .secondary()
                        .build(ui),
                );

            if !data.meanings.is_empty() {
                block = block.child(Text::new("释义").strong(true).build(ui));
                for m in &data.meanings {
                    block = block.child(Paragraph::new(format!("· {m}")).build(ui));
                }
            }
            if !data.collocations.is_empty() {
                block = block.child(
                    Paragraph::new(format!("搭配：{}", data.collocations.join(" / ")))
                        .secondary()
                        .copyable_default()
                        .build(ui),
                );
            }
            if !data.examples.is_empty() {
                block = block.child(Text::new("例句").strong(true).build(ui));
                for (idx, ex) in data.examples.iter().enumerate() {
                    let ex_tts = ex.clone();
                    block = block.child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .gap(8.0)
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    Paragraph::new(ex)
                                        .key(format!("ai-word-ex-{idx}"))
                                        .copyable_default()
                                        .build(ui),
                                ),
                            )
                            .child(
                                Button::new("朗读例句")
                                    .key(format!("ai-word-ex-tts-{idx}"))
                                    .size(ComponentSize::Small)
                                    .text_btn()
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(move |st: &mut AppState| st.speak_english(&ex_tts))
                                    .build(ui),
                            ),
                    );
                }
            }
            Some(block)
        }
        AsyncStatus::Ready(AiExplainResult::Sentence { sentence, data }) => {
            let sent_tts = sentence.clone();
            let mut block = col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(8.0)
                        .child(
                            el().grow(1.0).min_w(0.0).child(
                                Paragraph::new(sentence)
                                    .key("ai-sent-orig")
                                    .strong(true)
                                    .copyable_default()
                                    .build(ui),
                            ),
                        )
                        .child(
                            Button::new("朗读")
                                .key("ai-sent-tts")
                                .size(ComponentSize::Small)
                                .text_btn()
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(move |st: &mut AppState| st.speak_english(&sent_tts))
                                .build(ui),
                        ),
                )
                .child(Paragraph::new(format!("译文：{}", data.translation)).build(ui));
            for c in &data.clauses {
                block = block.child(
                    Paragraph::new(format!("[{}] {} — {}", c.role, c.text, c.explanation))
                        .secondary()
                        .build(ui),
                );
            }
            if !data.key_vocab.is_empty() {
                block = block.child(
                    Paragraph::new(format!("关键词：{}", data.key_vocab.join(", ")))
                        .secondary()
                        .copyable_default()
                        .build(ui),
                );
            }
            Some(block)
        }
    };

    let draft_left = col()
        .w_full()
        .gap(8.0)
        .child(Text::new("正面").secondary().build(ui))
        .child(
            Input::new("draft-front", &s.lexicon.draft_front_edit)
                .placeholder("卡片正面")
                .on_edit(|st: &mut AppState| &mut st.lexicon.draft_front_edit)
                .build(ui),
        )
        .child(Text::new("背面").secondary().build(ui))
        .child(
            TextArea::new("draft-back", &s.lexicon.draft_back_edit)
                .rows(2)
                .placeholder("卡片背面")
                .on_edit(|st: &mut AppState| &mut st.lexicon.draft_back_edit)
                .build(ui),
        );

    let draft_right = col()
        .w_full()
        .gap(8.0)
        .child(Text::new("释义 / 翻译").secondary().build(ui))
        .child(
            Input::new("draft-trans", &s.lexicon.draft_translation_edit)
                .placeholder("中文释义")
                .on_edit(|st: &mut AppState| &mut st.lexicon.draft_translation_edit)
                .build(ui),
        )
        .child(Text::new("备注").secondary().build(ui))
        .child(
            TextArea::new("draft-note", &s.lexicon.draft_note_edit)
                .rows(2)
                .placeholder("搭配、例句或笔记")
                .on_edit(|st: &mut AppState| &mut st.lexicon.draft_note_edit)
                .build(ui),
        );

    let draft_section = col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    Text::new("编辑后保存为卡片（不自动入库）")
                        .strong(true)
                        .build(ui),
                )
                .child(
                    Select::new(
                        "draft-card-type",
                        vec![
                            SelectOption::new("word", "单词"),
                            SelectOption::new("sentence", "句子"),
                        ],
                    )
                    .value(Some(s.lexicon.draft_card_type.as_str()))
                    .width(120.0)
                    .on_choose::<AppState>(|st, v, _| {
                        if let Ok(ct) = v.parse::<CardType>() {
                            st.lexicon.draft_card_type = ct;
                        }
                    })
                    .build(ui),
                ),
        )
        .child(
            Row::new()
                .gutter(16.0, 12.0)
                .cols(vec![Col::new(12, draft_left), Col::new(12, draft_right)])
                .build(ui),
        )
        .child(
            row().child(
                Button::new("编辑后保存")
                    .key("draft-save-btn")
                    .primary()
                    .on_press(|st: &mut AppState| st.save_draft_as_item_and_card())
                    .build(ui),
            ),
        );

    let mut inner = col().w_full().gap(14.0);
    if let Some(ab) = ai_block {
        inner = inner.child(ab).child(Divider::new().build(ui));
    }
    inner = inner.child(draft_section);

    Some(elevated_card(
        Card::new()
            .key("ai-explain-inline-card")
            .title("AI 语境解释与制卡")
            .extra(
                Button::new("关闭")
                    .key("ai-panel-close")
                    .size(ComponentSize::Small)
                    .text_btn()
                    .icon(&icons::CLOSE)
                    .on_press(|st: &mut AppState| st.close_ai_explain_panel())
                    .build(ui),
            )
            .child(inner),
        ui,
    ))
}

/// Full-width inline feedback card for speaking recording analysis.
pub fn render_speaking_feedback_card(s: &AppState, ui: &UiCtx) -> Option<El> {
    if matches!(s.practice.speaking_status, AsyncStatus::Idle) {
        return None;
    }
    let theme = ui.theme();

    let body = match &s.practice.speaking_status {
        AsyncStatus::Idle => return None,
        AsyncStatus::Loading(tip) => Spin::new().spinning(true).tip(tip).build(ui),
        AsyncStatus::Error { message, retryable } => {
            let mut alert = Alert::new(message)
                .key("right-speaking-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true);
            if *retryable && s.practice.pending_speaking_retry.is_some() {
                alert = alert.action(
                    Button::new("重试")
                        .key("right-speaking-retry-btn")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.retry_last_speaking())
                        .build(ui),
                );
            }
            alert.build(ui)
        }
        AsyncStatus::Ready(fb) => {
            let shown_issues: Vec<_> = fb.issues.iter().take(3).collect();
            col()
                .w_full()
                .gap(12.0)
                .child(Paragraph::new(&fb.overall_comment).secondary().build(ui))
                .children(shown_issues.into_iter().enumerate().map(|(idx, issue)| {
                    let corr_tts = issue.corrected.clone();
                    soft_shadow(
                        el().w_full()
                            .radius(10.0)
                            .fill(theme.color_bg_container)
                            .border(1.0, theme.warning.border)
                            .padding(14.0)
                            .child(
                                col()
                                    .w_full()
                                    .gap(6.0)
                                    .child(
                                        row()
                                            .w_full()
                                            .justify_between()
                                            .center_y()
                                            .child(
                                                Tag::new(&issue.error_type)
                                                    .color(TagColor::Warning)
                                                    .build(ui),
                                            )
                                            .child(
                                                Button::new("朗读建议")
                                                    .key(format!("speaking-issue-tts-{idx}"))
                                                    .size(ComponentSize::Small)
                                                    .text_btn()
                                                    .icon(&icons::PLAY_CIRCLE)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.speak_english(&corr_tts);
                                                    })
                                                    .build(ui),
                                            ),
                                    )
                                    .child(
                                        Paragraph::new(format!("原句：{}", issue.original))
                                            .secondary()
                                            .build(ui),
                                    )
                                    .child(
                                        Paragraph::new(&issue.corrected)
                                            .key(format!("speaking-issue-corr-{idx}"))
                                            .strong(true)
                                            .copyable_default()
                                            .build(ui),
                                    )
                                    .child(
                                        Paragraph::new(&issue.explanation).secondary().build(ui),
                                    ),
                            ),
                        theme,
                    )
                }))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            Checkbox::new(
                                "speaking-gen-card-chk",
                                s.practice.speaking_create_card_with_mistakes,
                            )
                            .label("同步生成 speaking 复习卡片")
                            .on_change(|st: &mut AppState| {
                                st.practice.speaking_create_card_with_mistakes =
                                    !st.practice.speaking_create_card_with_mistakes;
                            })
                            .build(ui),
                        )
                        .child(
                            Button::new("保存到错误本")
                                .key("speaking-save-mistakes-btn")
                                .primary()
                                .disabled(fb.issues.is_empty())
                                .on_press(|st: &mut AppState| st.save_speaking_issues_to_mistakes())
                                .build(ui),
                        ),
                )
        }
    };

    Some(elevated_card(
        Card::new()
            .key("speaking-feedback-inline-card")
            .title("本次口语表达与语法纠错（最多 3 条）")
            .child(body),
        ui,
    ))
}
