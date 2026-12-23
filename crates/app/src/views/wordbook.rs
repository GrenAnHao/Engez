use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::WordFamiliarity;
use rune::{El, TextStyle, col, el, row, text};

use crate::state::AppState;
use crate::views::common::{elevated_card, elevated_card_pad, page, soft_shadow};
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_wb_id = s
        .profile
        .active_wordbook_id
        .as_deref()
        .unwrap_or("a2-daily");

    let wb_cols = s.wordbooks.iter().map(|wb| {
        let selected = wb.id == active_wb_id;
        let wb_id = wb.id.clone();
        let card = soft_shadow(
            el().key(format!("wb-card-{}", wb.id))
                .w_full()
                .radius(10.0)
                .fill(if selected {
                    theme.primary.bg
                } else {
                    theme.color_bg_container
                })
                .border(
                    1.0,
                    if selected {
                        theme.primary.base
                    } else {
                        theme.color_border_secondary
                    },
                )
                .padding(12.0)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.select_wordbook(wb_id.clone()))
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(8.0)
                                .child(
                                    text(&wb.title)
                                        .font(theme.font_strong())
                                        .color(theme.color_text),
                                )
                                .child(
                                    Tag::new(&wb.cefr_range)
                                        .color(if selected {
                                            TagColor::Processing
                                        } else {
                                            TagColor::Default
                                        })
                                        .build(ui),
                                ),
                        )
                        .child(
                            text(&wb.description)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap(),
                        )
                        .child(
                            text(format!("{} 词 · 目标 {}", wb.word_count, wb.goal_tag))
                                .font(theme.font_sm())
                                .color(theme.color_text_tertiary),
                        ),
                ),
            theme,
        );
        Col::new(12, card)
    });

    let selector_card = elevated_card(
        Card::new()
            .key("wb-selector-card")
            .title("选择分级词书")
            .extra(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(Text::new(format!("每日目标 {} 词", s.profile.daily_new_words)).secondary().build(ui)),
            )
            .child(Row::new().gutter(12.0, 12.0).cols(wb_cols).build(ui)),
        ui,
    );

    let progress_bar = s.active_wordbook_progress.as_ref().map(|p| {
        let done = p.known + p.learning + p.ignored;
        let pct = if p.total == 0 {
            0.0
        } else {
            (done as f32 / p.total as f32) * 100.0
        };
        elevated_card_pad(
            Card::new().key("wb-progress-card").child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                text(format!(
                                    "进度：{done} / {}  （已掌握 {} · 学习中 {} · 剩余 {}）",
                                    p.total, p.known, p.learning, p.remaining
                                ))
                                .font(theme.font_strong())
                                .color(theme.color_text),
                            )
                            .child(
                                Button::new("加载下一组新词")
                                    .key("wb-load-next-batch")
                                    .size(ComponentSize::Small)
                                    .on_press(|st: &mut AppState| {
                                        if let Some(id) = st.profile.active_wordbook_id.clone() {
                                            let limit = st.profile.daily_new_words.max(1) as usize;
                                            st.load_wordbook_batch(id, limit);
                                        }
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(Progress::new(pct).show_info(true).build(ui)),
            ),
            16.0,
            ui,
        )
    });

    let active_card = if let Some(word) = s.active_wordbook_batch.first() {
        let speak_w = word.lemma.clone();
        let speak_ex = word.example_en.clone();
        let known_w = word.lemma.clone();
        let review_w = word.lemma.clone();
        let review_m = word.zh_meaning.clone();
        let review_ex = word.example_en.clone();
        let ignore_w = word.lemma.clone();

        elevated_card_pad(
            Card::new().key("wb-active-word-card").child(
                col()
                    .w_full()
                    .gap(16.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .children(word.cefr.map(|c| {
                                        Tag::new(c.as_str()).color(cefr_tag_color(c)).build(ui)
                                    }))
                                    .children(word.pos.as_deref().map(|pos| {
                                        Tag::new(pos).color(TagColor::Default).build(ui)
                                    }))
                                    .children(word.freq_rank.map(|r| {
                                        text(format!("词频 #{r}"))
                                            .font(theme.font_sm())
                                            .color(theme.color_text_tertiary)
                                    })),
                            )
                            .child(
                                Button::new("朗读发音")
                                    .key("wb-speak-btn")
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(move |st: &mut AppState| st.speak_english(&speak_w))
                                    .build(ui),
                            ),
                    )
                    .child(
                        col()
                            .gap(4.0)
                            .child(
                                Text::new(&word.lemma)
                                    .key(format!("wb-word-{}", word.lemma))
                                    .copyable_default()
                                    .map_part(TypographyPart::Text, |node, _| {
                                        node.font(TextStyle::new(36.0, 600.0).lh(44.0))
                                    })
                                    .build(ui),
                            )
                            .children(word.phonetic.as_deref().map(|ph| {
                                Text::new(ph)
                                    .key(format!("wb-phonetic-{}", word.lemma))
                                    .secondary()
                                    .map_part(TypographyPart::Text, |node, _| {
                                        node.font(TextStyle::new(16.0, 400.0).lh(24.0))
                                    })
                                    .build(ui)
                            })),
                    )
                    .child(
                        el().w_full()
                            .radius(10.0)
                            .fill(theme.color_fill_quaternary)
                            .padding(16.0)
                            .child(
                                col()
                                    .w_full()
                                    .gap(8.0)
                                    .child(
                                        Text::new(&word.zh_meaning)
                                            .key(format!("wb-meaning-{}", word.lemma))
                                            .strong(true)
                                            .map_part(TypographyPart::Text, |node, _| {
                                                node.font(TextStyle::new(18.0, 600.0).lh(26.0))
                                            })
                                            .build(ui),
                                    )
                                    .children(word.en_brief.as_deref().map(|eb| {
                                        Paragraph::new(eb)
                                            .key(format!("wb-en-brief-{}", word.lemma))
                                            .secondary()
                                            .build(ui)
                                    }))
                                    .children(word.example_en.as_deref().map(|ex| {
                                        let ex_tts = speak_ex.clone().unwrap_or_default();
                                        row()
                                            .w_full()
                                            .justify_between()
                                            .center_y()
                                            .gap(12.0)
                                            .child(
                                                el().grow(1.0).min_w(0.0).child(
                                                    Paragraph::new(ex)
                                                        .key(format!(
                                                            "wb-example-en-{}",
                                                            word.lemma
                                                        ))
                                                        .copyable_default()
                                                        .build(ui),
                                                ),
                                            )
                                            .child(
                                                Button::new("朗读例句")
                                                    .key(format!(
                                                        "wb-speak-example-{}",
                                                        word.lemma
                                                    ))
                                                    .size(ComponentSize::Small)
                                                    .text_btn()
                                                    .icon(&icons::PLAY_CIRCLE)
                                                    .on_press(move |st: &mut AppState| {
                                                        st.speak_english(&ex_tts);
                                                    })
                                                    .build(ui),
                                            )
                                    }))
                                    .children(word.example_zh.as_deref().map(|ez| {
                                        Paragraph::new(ez)
                                            .key(format!("wb-example-zh-{}", word.lemma))
                                            .secondary()
                                            .build(ui)
                                    })),
                            ),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .center_y()
                            .child(
                                Button::new("认识（已掌握）")
                                    .key("wb-mark-known")
                                    .size(ComponentSize::Large)
                                    .on_press(move |st: &mut AppState| {
                                        st.mark_word_familiarity(
                                            known_w.clone(),
                                            Some(known_w.clone()),
                                            WordFamiliarity::Known,
                                            false,
                                        );
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("加入复习（FSRS）")
                                    .key("wb-add-review")
                                    .primary()
                                    .size(ComponentSize::Large)
                                    .on_press(move |st: &mut AppState| {
                                        st.add_word_to_review(
                                            review_w.clone(),
                                            review_m.clone(),
                                            review_ex.clone(),
                                            Some("wordbook".to_owned()),
                                        );
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("忽略")
                                    .key("wb-mark-ignore")
                                    .text_btn()
                                    .on_press(move |st: &mut AppState| {
                                        st.mark_word_familiarity(
                                            ignore_w.clone(),
                                            None,
                                            WordFamiliarity::Ignored,
                                            false,
                                        );
                                    })
                                    .build(ui),
                            ),
                    ),
            ),
            24.0,
            ui,
        )
    } else {
        elevated_card(
            Card::new().key("wb-done-card").child(
                ResultView::new(ResultStatus::Success, "本组词书新词已完成")
                    .sub_title("可继续加载下一组，或直接前往 FSRS 复习巩固")
                    .extra(
                        row()
                            .gap(10.0)
                            .child(
                                Button::new("再加载一组")
                                    .key("wb-done-more")
                                    .on_press(|st: &mut AppState| {
                                        if let Some(id) = st.profile.active_wordbook_id.clone() {
                                            let limit = st.profile.daily_new_words.max(1) as usize;
                                            st.load_wordbook_batch(id, limit);
                                        }
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("进入复习队列")
                                    .key("wb-done-review")
                                    .primary()
                                    .on_press(|st: &mut AppState| st.start_review_queue())
                                    .build(ui),
                            ),
                    )
                    .build(ui),
            ),
            ui,
        )
    };

    let mut content = col().w_full().gap(20.0).child(selector_card);
    if let Some(pb) = progress_bar {
        content = content.child(pb);
    }
    content = content.child(active_card);

    page(
        ui,
        Some("专项练 · 分级词汇".to_owned()),
        "背词书",
        Some("6 本内置分级词书开箱即用，一键将生词送入 FSRS 间隔重复队列".to_owned()),
        None,
        content,
    )
}
