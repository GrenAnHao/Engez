use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    ExamWordbookScope, WordFamiliarity, compare_dictation, exam_full_word_count, goal_tag_label_zh,
    is_exam_wordbook_slug, primary_pos_label,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::state::AppState;
use crate::views::common::{
    elevated_card, elevated_card_pad, page, render_wavy_diff_panel, soft_shadow, subtle_tag_pill,
    wavy_error_input,
};
use crate::wordbook_study::WordbookQuizMode;

fn format_thousands(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_wb_id = s
        .profile
        .active_wordbook_id
        .as_deref()
        .unwrap_or("a2-daily");

    let wb_cols = s.wordbook.wordbooks.iter().map(|wb| {
        let selected = wb.id == active_wb_id;
        let wb_id = wb.id.clone();
        let is_exam = is_exam_wordbook_slug(&wb.slug);
        let exam_scope = is_exam.then(|| s.effective_exam_wordbook_scope(&wb.slug));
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
                .cursor(Cursor::Pointer)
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
                                    el().grow(1.0).min_w(0.0).child(
                                        text(&wb.title)
                                            .font(theme.font_strong())
                                            .color(theme.color_text)
                                            .wrap(),
                                    ),
                                )
                                .child(
                                    row()
                                        .shrink_by(0.0)
                                        .center_y()
                                        .gap(4.0)
                                        .children(exam_scope.map(|sc| {
                                            el().key(format!("wb-scope-badge-{}", wb.id)).child(
                                                Tag::new(sc.label_zh())
                                                    .color(if sc == ExamWordbookScope::Full {
                                                        TagColor::Success
                                                    } else {
                                                        TagColor::Default
                                                    })
                                                    .build(ui),
                                            )
                                        }))
                                        .child(
                                            Tag::new(&wb.cefr_range)
                                                .color(if selected {
                                                    TagColor::Processing
                                                } else {
                                                    TagColor::Default
                                                })
                                                .build(ui),
                                        ),
                                ),
                        )
                        .child(
                            text(&wb.description)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap(),
                        )
                        .child(
                            text(format!(
                                "{} 词 · 目标：{}",
                                wb.word_count,
                                goal_tag_label_zh(&wb.goal_tag)
                            ))
                            .font(theme.font_sm())
                            .color(theme.color_text_tertiary),
                        ),
                ),
            theme,
        );
        Col::new(12, card)
    });

    let exam_scope_bar = is_exam_wordbook_slug(active_wb_id).then(|| {
        let active_scope = s.effective_exam_wordbook_scope(active_wb_id);
        let full_count = exam_full_word_count(active_wb_id).unwrap_or(0);
        let current_count = s
            .wordbook
            .wordbooks
            .iter()
            .find(|w| w.id == active_wb_id || w.slug == active_wb_id)
            .map(|w| w.word_count as usize)
            .unwrap_or(match active_scope {
                ExamWordbookScope::Core => english_core::EXAM_WORDBOOK_CORE_CAP,
                ExamWordbookScope::Full => full_count,
            });
        let slug_core = active_wb_id.to_owned();
        let slug_full = active_wb_id.to_owned();

        let mut core_btn = Button::new("核心 2,000")
            .key(format!("wb-scope-core-{active_wb_id}"))
            .size(ComponentSize::Small)
            .disabled(s.wordbook.wordbook_scope_applying)
            .on_press(move |st: &mut AppState| {
                st.set_exam_wordbook_scope(slug_core.clone(), ExamWordbookScope::Core);
            });
        if active_scope == ExamWordbookScope::Core {
            core_btn = core_btn.primary();
        }

        let mut full_btn = Button::new(format!("完整考纲（{} 词）", format_thousands(full_count)))
            .key(format!("wb-scope-full-{active_wb_id}"))
            .size(ComponentSize::Small)
            .disabled(s.wordbook.wordbook_scope_applying)
            .on_press(move |st: &mut AppState| {
                st.set_exam_wordbook_scope(slug_full.clone(), ExamWordbookScope::Full);
            });
        if active_scope == ExamWordbookScope::Full {
            full_btn = full_btn.primary();
        }

        let status_el = if s.wordbook.wordbook_scope_applying {
            el().key("wb-scope-applying")
                .child(Text::new("应用中…").secondary().build(ui))
        } else {
            Text::new(format!(
                "当前词表共 {} 词 · 保留全部词态与复习进度",
                format_thousands(current_count)
            ))
            .secondary()
            .build(ui)
        };

        el().key(format!("wb-scope-bar-{active_wb_id}"))
            .w_full()
            .radius(8.0)
            .fill(theme.color_fill_quaternary)
            .px(12.0)
            .py(10.0)
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .center_y()
                    .gap(8.0)
                    .child(Text::new("词书范围：").strong(true).build(ui))
                    .child(core_btn.build(ui))
                    .child(full_btn.build(ui))
                    .child(status_el),
            )
    });

    let selector_card = elevated_card(
        Card::new()
            .key("wb-selector-card")
            .title("选择分级词书")
            .extra(
                row().gap(8.0).center_y().child(
                    Text::new(format!("每日目标 {} 词", s.profile.daily_new_words))
                        .secondary()
                        .build(ui),
                ),
            )
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .children(exam_scope_bar)
                    .child(Row::new().gutter(12.0, 12.0).cols(wb_cols).build(ui)),
            ),
        ui,
    );

    let progress_bar = s.wordbook.active_wordbook_progress.as_ref().map(|p| {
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
                            .gap(12.0)
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    text(format!(
                                        "进度：{done} / {}  （已掌握 {} · 学习中 {} · 剩余 {}）",
                                        p.total, p.known, p.learning, p.remaining
                                    ))
                                    .font(theme.font_strong())
                                    .color(theme.color_text)
                                    .wrap(),
                                ),
                            )
                            .child(
                                el().shrink_by(0.0).child(
                                    Button::new("加载下一组新词")
                                        .key("wb-load-next-batch")
                                        .size(ComponentSize::Small)
                                        .on_press(|st: &mut AppState| {
                                            if let Some(id) = st.profile.active_wordbook_id.clone()
                                            {
                                                let limit =
                                                    st.profile.daily_new_words.max(1) as usize;
                                                st.load_wordbook_batch(id, limit);
                                            }
                                        })
                                        .build(ui),
                                ),
                            ),
                    )
                    .child(Progress::new(pct).show_info(true).build(ui)),
            ),
            16.0,
            ui,
        )
    });

    let active_card = if let Some(word) = s.wordbook.active_wordbook_batch.first() {
        let study = &s.wordbook_study;
        let is_revealed = study.revealed || study.mode == WordbookQuizMode::Browse;
        let speak_w = word.lemma.clone();
        let speak_ex = word.example_en.clone();
        let known_w = word.lemma.clone();
        let review_w = word.lemma.clone();
        let review_m = word.zh_meaning.clone();
        let review_ex = word.example_en.clone();
        let ignore_w = word.lemma.clone();

        let mode_switcher = Segmented::new(
            "wb-quiz-mode",
            vec![
                SegmentedOption::new(WordbookQuizMode::Choice.key(), "先测选义"),
                SegmentedOption::new(WordbookQuizMode::Spelling.key(), "拼写自测"),
                SegmentedOption::new(WordbookQuizMode::Browse.key(), "速览模式"),
            ],
            study.mode.key(),
        )
        .on_change::<AppState>(|st, val, _| {
            let mode = match val {
                "spelling" => WordbookQuizMode::Spelling,
                "browse" => WordbookQuizMode::Browse,
                _ => WordbookQuizMode::Choice,
            };
            st.wordbook_set_mode(mode);
        })
        .build(ui);

        let top_bar = row()
            .w_full()
            .justify_between()
            .center_y()
            .gap(12.0)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .children(word.cefr.map(|c| subtle_tag_pill(c.as_str(), ui)))
                    .children(
                        primary_pos_label(&word.zh_meaning, word.pos.as_deref())
                            .map(|pos| subtle_tag_pill(pos, ui)),
                    )
                    .children(word.freq_rank.map(|r| {
                        text(format!("词频 #{r}"))
                            .font(theme.font_sm())
                            .color(theme.color_text_tertiary)
                    })),
            )
            .child(
                row().gap(8.0).center_y().child(mode_switcher).child(
                    Button::new("朗读发音")
                        .key("wb-speak-btn")
                        .icon(&icons::PLAY_CIRCLE)
                        .on_press(move |st: &mut AppState| st.speak_english(&speak_w))
                        .build(ui),
                ),
            );

        let prompt_section = if study.mode == WordbookQuizMode::Spelling && !is_revealed {
            col()
                .w_full()
                .gap(6.0)
                .child(
                    Text::new("根据中文释义与发音拼写对应英文单词")
                        .secondary()
                        .build(ui),
                )
                .child(
                    Paragraph::new(&word.zh_meaning)
                        .key(format!("wb-spell-prompt-{}", word.lemma))
                        .strong(true)
                        .map_part(TypographyPart::Text, |node, _| {
                            node.font(TextStyle::new(24.0, 600.0).lh(34.0))
                        })
                        .build(ui),
                )
        } else {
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
                }))
        };

        let quiz_block = (!is_revealed).then(|| match study.mode {
            WordbookQuizMode::Choice => {
                let mut option_cards: Vec<El> = Vec::with_capacity(study.options.len());
                for (oi, opt) in study.options.iter().enumerate() {
                    let opt_card = el()
                        .key(format!("wb-choice-{oi}"))
                        .w_full()
                        .radius(10.0)
                        .fill(theme.color_bg_container)
                        .border(1.0, theme.color_border_secondary)
                        .px(14.0)
                        .py(12.0)
                        .cursor(Cursor::Pointer)
                        .on_press(move |st: &mut AppState| st.wordbook_choose_option(oi))
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .gap(12.0)
                                .child(
                                    el().w(26.0)
                                        .h(26.0)
                                        .shrink_by(0.0)
                                        .radius(6.0)
                                        .fill(theme.primary.bg)
                                        .center()
                                        .child(
                                            text((oi + 1).to_string())
                                                .font(theme.font_strong())
                                                .color(theme.primary.base),
                                        ),
                                )
                                .child(
                                    el().key(format!("wb-choice-text-{oi}"))
                                        .grow(1.0)
                                        .flex_basis(0.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .child(
                                            text(opt)
                                                .font(theme.font_base())
                                                .color(theme.color_text)
                                                .w_full()
                                                .wrap(),
                                        ),
                                ),
                        );
                    option_cards.push(opt_card);
                }

                let mut option_rows = col().w_full().gap(10.0);
                let mut cards_iter = option_cards.into_iter();
                while let Some(first) = cards_iter.next() {
                    let second = cards_iter.next();
                    let right_cell = match second {
                        Some(sc) => el().grow(1.0).flex_basis(0.0).shrink().min_w(0.0).child(sc),
                        None => el().grow(1.0).flex_basis(0.0).shrink().min_w(0.0),
                    };
                    option_rows = option_rows.child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .child(
                                el().grow(1.0)
                                    .flex_basis(0.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .child(first),
                            )
                            .child(right_cell),
                    );
                }

                col().w_full().gap(12.0).child(option_rows).child(
                    row().justify_end().child(
                        Button::new("不认识，直接看释义")
                            .key("wb-reveal-btn")
                            .text_btn()
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| st.wordbook_reveal_current())
                            .build(ui),
                    ),
                )
            }
            WordbookQuizMode::Spelling => {
                let live_ranges = if study.spelling_diff.as_ref().is_some_and(|d| !d.passed)
                    && !study.spelling_edit.text.trim().is_empty()
                {
                    compare_dictation(&word.lemma, &study.spelling_edit.text).wrong_actual_ranges
                } else {
                    Vec::new()
                };
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .center_y()
                            .child(el().grow(1.0).min_w(0.0).child(wavy_error_input(
                                ui,
                                format!("wb-spell-input-{}", word.lemma),
                                &study.spelling_edit,
                                "输入对应的英文单词，回车核对...",
                                &live_ranges,
                                false,
                                |st: &mut AppState| &mut st.wordbook_study.spelling_edit,
                                |st: &mut AppState, _| st.wordbook_submit_spelling(),
                            )))
                            .child(
                                Button::new("核对拼写")
                                    .key("wb-spell-submit")
                                    .primary()
                                    .on_press(|st: &mut AppState| st.wordbook_submit_spelling())
                                    .build(ui),
                            ),
                    )
                    .child(
                        row().justify_end().child(
                            Button::new("不认识，直接看释义")
                                .key("wb-reveal-btn")
                                .text_btn()
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.wordbook_reveal_current())
                                .build(ui),
                        ),
                    )
            }
            WordbookQuizMode::Browse => col(),
        });

        let feedback_alert = (is_revealed && study.mode != WordbookQuizMode::Browse)
            .then(|| match study.passed {
                Some(true) => Some(
                    Alert::new("回答正确！可以直接标记「认识」继续下一个。")
                        .key("wb-quiz-ok")
                        .alert_type(AlertType::Success)
                        .show_icon(true)
                        .build(ui),
                ),
                Some(false) => {
                    if let Some(diff) = study.spelling_diff.as_ref()
                        && !diff.passed
                    {
                        Some(render_wavy_diff_panel(
                            ui,
                            &study.spelling_edit.text,
                            &word.lemma,
                            diff,
                            None,
                            None,
                        ))
                    } else {
                        Some(
                            Alert::new("建议将这个词「加入复习（FSRS）」，稍后用间隔重复巩固。")
                                .key("wb-quiz-warn")
                                .alert_type(AlertType::Warning)
                                .show_icon(true)
                                .build(ui),
                        )
                    }
                }
                None => None,
            })
            .flatten();

        let answer_panel = is_revealed.then(|| {
            let prefer_known = study.passed == Some(true);
            let mut known_btn = Button::new(if prefer_known {
                "认识（推荐）"
            } else {
                "认识（已掌握）"
            })
            .key("wb-mark-known")
            .size(ComponentSize::Large)
            .on_press(move |st: &mut AppState| {
                st.mark_word_familiarity(
                    known_w.clone(),
                    Some(known_w.clone()),
                    WordFamiliarity::Known,
                    false,
                );
            });
            if prefer_known {
                known_btn = known_btn.primary();
            }

            let mut review_btn =
                Button::new(if !prefer_known && study.mode != WordbookQuizMode::Browse {
                    "加入复习（推荐）"
                } else {
                    "加入复习（FSRS）"
                })
                .key("wb-add-review")
                .size(ComponentSize::Large)
                .on_press(move |st: &mut AppState| {
                    st.add_word_to_review(
                        review_w.clone(),
                        review_m.clone(),
                        review_ex.clone(),
                        Some("wordbook".to_owned()),
                    );
                });
            if !prefer_known {
                review_btn = review_btn.primary();
            }

            col()
                .w_full()
                .gap(16.0)
                .children(feedback_alert)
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
                                    Paragraph::new(&word.zh_meaning)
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
                                                    .key(format!("wb-example-en-{}", word.lemma))
                                                    .copyable_default()
                                                    .build(ui),
                                            ),
                                        )
                                        .child(
                                            Button::new("朗读例句")
                                                .key(format!("wb-speak-example-{}", word.lemma))
                                                .size(ComponentSize::Small)
                                                .text_btn()
                                                .icon(&icons::PLAY_CIRCLE)
                                                .on_press(move |st: &mut AppState| {
                                                    st.speak_english(&ex_tts);
                                                })
                                                .build(ui),
                                        )
                                }))
                                .children(
                                    word.example_zh
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|z| !z.is_empty())
                                        .map(|ez| {
                                            Paragraph::new(ez)
                                                .key(format!("wb-example-zh-{}", word.lemma))
                                                .secondary()
                                                .build(ui)
                                        }),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(known_btn.build(ui))
                        .child(review_btn.build(ui))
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
                )
        });

        elevated_card_pad(
            Card::new().key("wb-active-word-card").child(
                col()
                    .w_full()
                    .gap(16.0)
                    .child(top_bar)
                    .child(prompt_section)
                    .children(quiz_block)
                    .children(answer_panel)
                    .child(
                        text("快捷键：Space 播音 · 1-4 选择选项 · Enter 揭晓或执行推荐操作")
                            .font(theme.font_sm())
                            .color(theme.color_text_tertiary),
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
        Some("专项练 · 分级词汇（先测后学）".to_owned()),
        "背词书",
        Some("9 本内置词书（6 本分级主题词书 + 3 本四六级/考研考试词书支持核心 2,000 / 完整考纲切换），先测再记、一键入库 FSRS".to_owned()),
        None,
        content,
    )
}
