use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::WordFamiliarity;
use rune::{El, TextStyle, col, el, row, text};

use crate::state::{AppState, GrowthTab};
use crate::state_quick_dict::QuickDictResult;
use crate::views::common::soft_shadow;
use crate::views::word_lookup::cefr_tag_color;

pub fn render_drawer(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let qd = &s.lexicon.quick_dict;

    let search_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            el().grow(1.0).min_w(0.0).child(
                Input::new("quick-dict-input", &qd.query_edit)
                    .prefix_icon(&icons::SEARCH)
                    .placeholder("输入英文单词、词形变化或常见短语，回车即查...")
                    .allow_clear(true)
                    .on_edit(|st: &mut AppState| &mut st.lexicon.quick_dict.query_edit)
                    .on_change(|st: &mut AppState, tx| st.on_quick_dict_query_changed(tx))
                    .on_submit(|st: &mut AppState, _| st.submit_quick_dict_lookup())
                    .on_clear(|st: &mut AppState, _| st.clear_quick_dict())
                    .build(ui),
            ),
        )
        .child(
            Button::new("查询")
                .key("quick-dict-search-btn")
                .primary()
                .on_press(|st: &mut AppState| st.submit_quick_dict_lookup())
                .build(ui),
        );

    let coverage_row = Flex::new()
        .wrap(true)
        .align(FlexAlign::Center)
        .gap(FlexGap::Px(6.0))
        .child(
            Tag::new(format!("本地 {} 词典 + CMUdict", s.lexicon.lexicon_count))
                .color(TagColor::Processing)
                .build(ui),
        )
        .child(
            Tag::new(if s.settings.ecdict_attached {
                "外接 ECDICT 已挂载"
            } else {
                "外接 ECDICT 未挂载"
            })
            .color(if s.settings.ecdict_attached {
                TagColor::Success
            } else {
                TagColor::Default
            })
            .build(ui),
        )
        .build(ui);

    let content_body = if qd.loading {
        el().key("quick-dict-loading").w_full().py(24.0).child(
            Spin::new()
                .spinning(true)
                .tip("离线检索词典、音标与搭配...")
                .build(ui),
        )
    } else if let Some(ref res) = qd.result {
        render_result(s, ui, res)
    } else {
        el().key("quick-dict-empty")
            .w_full()
            .child(render_initial_hints(s, ui))
    };

    let result_slot = el()
        .key("quick-dict-result-slot")
        .w_full()
        .instant_changes()
        .child(content_body);

    let body = col()
        .w_full()
        .gap(14.0)
        .instant_changes()
        .child(search_row)
        .child(coverage_row)
        .child(
            text("支持词形还原（如 studies → study）、CMUdict 重音标注、固定搭配识别，全程非阻塞离线检索。")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary)
                .wrap(),
        )
        .child(Divider::new().build(ui))
        .child(result_slot);

    let top_offset = crate::TITLEBAR_H + ui.window_chrome().map(|w| w.insets.top).unwrap_or(0.0);

    Drawer::new("quick-dict-drawer", qd.open, "全局离线快速查词", body)
        .placement(DrawerPlacement::Right)
        .size(480.0)
        .body_padding(20.0)
        .mask_closable(true)
        .keyboard(true)
        .extra(Tag::new("Ctrl+K / Esc").color(TagColor::Default).build(ui))
        .map_part(DrawerPart::Mask, move |mask, _| {
            mask.pin(Some(0.0), Some(top_offset), Some(0.0), Some(0.0))
                .clip_soft(0.0)
        })
        .on_close(|st: &mut AppState, tx| st.close_quick_dict(Some(tx)))
        .build(ui)
}

fn render_initial_hints(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let sample_terms = ["habit", "ubiquitous", "pay by card"];
    let sample_chips = sample_terms.into_iter().map(|term| {
        let t = term.to_owned();
        Button::new(term)
            .key(format!("quick-dict-sample-{}", term.replace(' ', "-")))
            .size(ComponentSize::Small)
            .on_press(move |st: &mut AppState| st.quick_dict_search_term(&t))
            .build(ui)
    });

    let recent_block = (!s.lexicon.quick_dict.recent_queries.is_empty()).then(|| {
        let chips = s
            .lexicon
            .quick_dict
            .recent_queries
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let term = q.clone();
                Button::new(q)
                    .key(format!("quick-dict-recent-{i}"))
                    .size(ComponentSize::Small)
                    .on_press(move |st: &mut AppState| st.quick_dict_search_term(&term))
                    .build(ui)
            });
        col()
            .w_full()
            .gap(8.0)
            .child(Text::new("最近查询").secondary().build(ui))
            .child(
                Flex::new()
                    .wrap(true)
                    .gap(FlexGap::Px(6.0))
                    .children(chips)
                    .build(ui),
            )
    });

    col()
        .w_full()
        .gap(16.0)
        .child(
            el().w_full()
                .radius(10.0)
                .fill(theme.color_fill_quaternary)
                .padding(16.0)
                .child(
                    col()
                        .w_full()
                        .gap(10.0)
                        .child(Text::new("试试这些查询").strong(true).build(ui))
                        .child(
                            Flex::new()
                                .wrap(true)
                                .gap(FlexGap::Px(8.0))
                                .children(sample_chips)
                                .build(ui),
                        ),
                ),
        )
        .children(recent_block)
}

fn render_result(s: &AppState, ui: &UiCtx, res: &QuickDictResult) -> El {
    let theme = ui.theme();
    let nothing_found = res.entry.is_none() && res.phrases.is_empty() && res.cmu.is_none();

    if nothing_found {
        let speak_q = res.query.clone();
        let shadow_q = res.query.clone();
        let is_ascii_query = res.query.chars().any(|c| c.is_ascii_alphabetic());

        let actions = Flex::new()
            .wrap(true)
            .gap(FlexGap::Px(8.0))
            .children((!s.settings.ecdict_attached).then(|| {
                Button::new("去挂载完整 ECDICT")
                    .key("quick-dict-goto-ecdict")
                    .primary()
                    .size(ComponentSize::Small)
                    .on_press(|st: &mut AppState| {
                        st.close_quick_dict(None);
                        st.open_growth(GrowthTab::Settings);
                    })
                    .build(ui)
            }))
            .children(is_ascii_query.then(|| {
                Button::new("朗读拼写")
                    .key("quick-dict-missing-speak")
                    .size(ComponentSize::Small)
                    .icon(&icons::PLAY_CIRCLE)
                    .on_press(move |st: &mut AppState| st.speak_english(&speak_q))
                    .build(ui)
            }))
            .children(is_ascii_query.then(|| {
                Button::new("送去跟读对比")
                    .key("quick-dict-missing-shadow")
                    .size(ComponentSize::Small)
                    .icon(&icons::AUDIO)
                    .on_press(move |st: &mut AppState| {
                        st.quick_dict_send_to_shadowing(shadow_q.clone(), None);
                    })
                    .build(ui)
            }))
            .build(ui);

        return col()
            .key(format!(
                "quick-dict-not-found-wrap-{}",
                res.query.to_ascii_lowercase()
            ))
            .w_full()
            .gap(12.0)
            .instant_changes()
            .child(
                Alert::new(format!(
                    "未在离线词典中找到「{}」。可检查拼写、改查单词原型，或在设置中挂载完整版 ECDICT（约 340 万词条）。",
                    res.query
                ))
                .key("quick-dict-not-found")
                .alert_type(AlertType::Info)
                .show_icon(true)
                .build(ui),
            )
            .child(actions);
    }

    let query_norm = english_core::normalize_tokens(&res.query);
    let primary_phrase =
        (res.entry.is_none() && res.query.contains(' ') && !res.phrases.is_empty())
            .then(|| &res.phrases[0]);

    let lemma = res
        .entry
        .as_ref()
        .map(|e| e.lemma.clone())
        .or_else(|| primary_phrase.map(|p| p.phrase.to_ascii_lowercase()))
        .unwrap_or_else(|| res.query.trim().to_ascii_lowercase());
    let current_state = s
        .word_state(&lemma)
        .or(res.word_state.as_ref())
        .map(|ws| ws.state)
        .unwrap_or(WordFamiliarity::New);

    let headword = if let Some(ref matched) = res.matched_via_lemma {
        format!("{} → {}", res.query, matched)
    } else if let Some(ref entry) = res.entry {
        entry.lemma.clone()
    } else if let Some(pp) = primary_phrase {
        pp.phrase.clone()
    } else {
        res.query.clone()
    };

    let phonetic_display = res
        .entry
        .as_ref()
        .and_then(|e| e.phonetic.clone())
        .or_else(|| res.cmu.as_ref().map(|c| c.ipa_approx.clone()));

    let mut meta_tags = Vec::new();
    if let Some(ref entry) = res.entry {
        if let Some(ref pos) = entry.pos {
            meta_tags.push(Tag::new(pos).color(TagColor::Default).build(ui));
        }
        if let Some(cefr) = entry.cefr {
            meta_tags.push(
                Tag::new(cefr.as_str())
                    .color(cefr_tag_color(cefr))
                    .build(ui),
            );
        }
        if let Some(rank) = entry.freq_rank {
            meta_tags.push(
                Tag::new(format!("词频 #{rank}"))
                    .color(TagColor::Default)
                    .build(ui),
            );
        }
    } else if let Some(pp) = primary_phrase {
        meta_tags.push(
            Tag::new(if pp.from_unit {
                "本课词组"
            } else {
                "高频搭配"
            })
            .color(if pp.from_unit {
                TagColor::Processing
            } else {
                TagColor::Success
            })
            .build(ui),
        );
    }
    meta_tags.push(
        Tag::new(current_state.label_zh())
            .color(match current_state {
                WordFamiliarity::Known => TagColor::Success,
                WordFamiliarity::Learning => TagColor::Warning,
                WordFamiliarity::Ignored => TagColor::Default,
                WordFamiliarity::New => TagColor::Processing,
            })
            .build(ui),
    );

    let speak_target = res.query.clone();
    let header_card = soft_shadow(
        el().w_full()
            .radius(10.0)
            .fill(theme.color_bg_container)
            .border(1.0, theme.color_border_secondary)
            .padding(14.0)
            .child(
                col()
                    .w_full()
                    .gap(10.0)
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
                                    .gap(2.0)
                                    .child(
                                        text(&headword)
                                            .font(TextStyle::new(22.0, 700.0).lh(28.0))
                                            .color(theme.color_text)
                                            .wrap(),
                                    )
                                    .children(phonetic_display.map(|ph| {
                                        text(ph)
                                            .font(theme.font_base())
                                            .color(theme.primary.base)
                                            .wrap()
                                    })),
                            )
                            .child(
                                el().shrink_by(0.0).child(
                                    Button::new("朗读发音")
                                        .key("quick-dict-speak-btn")
                                        .icon(&icons::PLAY_CIRCLE)
                                        .size(ComponentSize::Small)
                                        .on_press(move |st: &mut AppState| {
                                            st.speak_english(&speak_target);
                                        })
                                        .build(ui),
                                ),
                            ),
                    )
                    .child(
                        Flex::new()
                            .wrap(true)
                            .gap(FlexGap::Px(6.0))
                            .children(meta_tags)
                            .build(ui),
                    )
                    .children(res.cmu.as_ref().map(|cmu| {
                        el().w_full()
                            .radius(6.0)
                            .fill(theme.color_fill_quaternary)
                            .px(10.0)
                            .py(6.0)
                            .child(
                                col()
                                    .w_full()
                                    .gap(2.0)
                                    .child(
                                        text(format!(
                                            "CMUdict 重音：{} · {} 音节",
                                            cmu.stress_pattern, cmu.syllable_count
                                        ))
                                        .font(theme.font_sm())
                                        .color(theme.color_text)
                                        .wrap(),
                                    )
                                    .child(
                                        text(format!(
                                            "ARPABET：{}  （参考 GA：{}）",
                                            cmu.arpabet_display, cmu.ipa_approx
                                        ))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                    ),
                            )
                    }))
                    .children(res.intonation_guide.as_ref().map(|guide| {
                        let word_tags = guide.words.iter().map(|wd| {
                            let color = match wd.max_stress {
                                1 => TagColor::Warning,
                                2 => TagColor::Processing,
                                _ => TagColor::Default,
                            };
                            Tag::new(&wd.word).color(color).build(ui)
                        });
                        col()
                            .w_full()
                            .gap(6.0)
                            .child(
                                Flex::new()
                                    .wrap(true)
                                    .gap(FlexGap::Px(6.0))
                                    .children(word_tags)
                                    .build(ui),
                            )
                            .child(
                                text(&guide.tip_zh)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .wrap(),
                            )
                    })),
            ),
        theme,
    );

    let meaning_card = if let Some(entry) = res.entry.as_ref() {
        let example_block = entry.example_en.as_ref().map(|ex_en| {
            let ex_play = ex_en.clone();
            let ex_shadow = ex_en.clone();
            let ex_tr = entry.example_zh.clone();
            el().w_full()
                .radius(8.0)
                .fill(theme.color_fill_quaternary)
                .padding(10.0)
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(
                            text(ex_en)
                                .font(theme.font_base())
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .children(
                            entry
                                .example_zh
                                .as_deref()
                                .map(str::trim)
                                .filter(|z| !z.is_empty())
                                .map(|ez| {
                                    text(ez)
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap()
                                }),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    Button::new("朗读例句")
                                        .key("quick-dict-ex-speak")
                                        .size(ComponentSize::Small)
                                        .text_btn()
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(move |st: &mut AppState| {
                                            st.speak_english(&ex_play);
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("例句跟读")
                                        .key("quick-dict-ex-shadow")
                                        .size(ComponentSize::Small)
                                        .text_btn()
                                        .icon(&icons::AUDIO)
                                        .on_press(move |st: &mut AppState| {
                                            st.quick_dict_send_to_shadowing(
                                                ex_shadow.clone(),
                                                ex_tr.clone(),
                                            );
                                        })
                                        .build(ui),
                                ),
                        ),
                )
        });

        Some(soft_shadow(
            el().w_full()
                .radius(10.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .padding(14.0)
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(Text::new("中英释义").secondary().build(ui))
                        .child(
                            text(&entry.zh_meaning)
                                .font(TextStyle::new(16.0, 600.0).lh(24.0))
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .children(entry.en_brief.as_deref().map(|eb| {
                            text(eb)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap()
                        }))
                        .children(example_block),
                ),
            theme,
        ))
    } else {
        primary_phrase.map(|pp| {
            soft_shadow(
                el().key("quick-dict-phrase-meaning")
                    .w_full()
                    .radius(10.0)
                    .fill(theme.color_bg_container)
                    .border(1.0, theme.color_border_secondary)
                    .padding(14.0)
                    .child(
                        col()
                            .w_full()
                            .gap(6.0)
                            .child(Text::new("短语释义").secondary().build(ui))
                            .child(
                                text(&pp.meaning_zh)
                                    .font(TextStyle::new(16.0, 600.0).lh(24.0))
                                    .color(theme.color_text)
                                    .wrap(),
                            )
                            .children(pp.note.as_deref().map(|n| {
                                text(n)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .wrap()
                            })),
                    ),
                theme,
            )
        })
    };

    let state_buttons = [
        (WordFamiliarity::New, "new", "陌生"),
        (WordFamiliarity::Learning, "learning", "学习中"),
        (WordFamiliarity::Known, "known", "已掌握"),
        (WordFamiliarity::Ignored, "ignored", "已忽略"),
    ]
    .into_iter()
    .map(|(st_val, key_suffix, label)| {
        let active = current_state == st_val;
        let l = lemma.clone();
        let surf = Some(res.query.clone());
        let mut btn = Button::new(label)
            .key(format!("quick-dict-state-{key_suffix}"))
            .size(ComponentSize::Small)
            .on_press(move |st: &mut AppState| {
                st.mark_word_familiarity(l.clone(), surf.clone(), st_val, true);
            });
        if active {
            btn = btn.primary();
        }
        btn.build(ui)
    });

    let review_lemma = lemma.clone();
    let review_meaning = res
        .entry
        .as_ref()
        .map(|e| e.zh_meaning.clone())
        .or_else(|| res.phrases.first().map(|p| p.meaning_zh.clone()))
        .unwrap_or_else(|| "待补充释义".to_owned());
    let review_example = res
        .entry
        .as_ref()
        .and_then(|e| e.example_en.clone())
        .or_else(|| res.phrases.first().map(|p| p.phrase.clone()));
    let shadow_text = res
        .entry
        .as_ref()
        .map(|e| e.lemma.clone())
        .or_else(|| primary_phrase.map(|p| p.phrase.clone()))
        .unwrap_or_else(|| res.query.clone());
    let shadow_trans = res
        .entry
        .as_ref()
        .map(|e| e.zh_meaning.clone())
        .or_else(|| primary_phrase.map(|p| p.meaning_zh.clone()))
        .or_else(|| res.phrases.first().map(|p| p.meaning_zh.clone()));

    let actions_card = el()
        .w_full()
        .radius(10.0)
        .fill(theme.primary.bg)
        .border(1.0, theme.primary.border)
        .padding(12.0)
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(Text::new("LingQ 词态标记").secondary().build(ui))
                        .child(row().gap(6.0).children(state_buttons)),
                )
                .child(
                    Flex::new()
                        .wrap(true)
                        .gap(FlexGap::Px(8.0))
                        .child(
                            Button::new("一键加入 FSRS 复习")
                                .key("quick-dict-add-review-btn")
                                .primary()
                                .icon(&icons::PLUS_CIRCLE)
                                .on_press(move |st: &mut AppState| {
                                    st.add_word_to_review(
                                        review_lemma.clone(),
                                        review_meaning.clone(),
                                        review_example.clone(),
                                        Some("quick_dict".to_owned()),
                                    );
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new("送去跟读对比")
                                .key("quick-dict-shadow-btn")
                                .icon(&icons::AUDIO)
                                .on_press(move |st: &mut AppState| {
                                    st.quick_dict_send_to_shadowing(
                                        shadow_text.clone(),
                                        shadow_trans.clone(),
                                    );
                                })
                                .build(ui),
                        )
                        .build(ui),
                ),
        );

    let remaining_phrases: Vec<_> = if primary_phrase.is_some() {
        res.phrases.iter().skip(1).collect()
    } else {
        let entry_lemma_norm = res
            .entry
            .as_ref()
            .map(|e| english_core::normalize_tokens(&e.lemma));
        res.phrases
            .iter()
            .filter(|dp| {
                let p_norm = english_core::normalize_tokens(&dp.phrase);
                entry_lemma_norm.as_deref() != Some(p_norm.as_slice())
                    && !(res.entry.is_some() && p_norm == query_norm && query_norm.len() == 1)
            })
            .collect()
    };
    let phrases_title = if primary_phrase.is_some() {
        "相关固定搭配"
    } else {
        "固定搭配与高频短语"
    };

    let phrases_card = (!remaining_phrases.is_empty()).then(|| {
        let items = remaining_phrases.into_iter().enumerate().map(|(pi, dp)| {
            let speak_p = dp.phrase.clone();
            let add_p = dp.phrase.clone();
            let add_m = dp.meaning_zh.clone();
            let shadow_p = dp.phrase.clone();
            let shadow_m = Some(dp.meaning_zh.clone());
            el().w_full()
                .radius(8.0)
                .fill(theme.color_fill_quaternary)
                .border(1.0, theme.color_border_secondary)
                .padding(10.0)
                .child(
                    col()
                        .w_full()
                        .gap(5.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(6.0)
                                .child(
                                    el().grow(1.0).min_w(0.0).child(
                                        text(&dp.phrase)
                                            .font(theme.font_strong())
                                            .color(theme.color_text)
                                            .wrap(),
                                    ),
                                )
                                .child(
                                    Tag::new(if dp.from_unit {
                                        "本课词组"
                                    } else {
                                        "高频搭配"
                                    })
                                    .color(if dp.from_unit {
                                        TagColor::Processing
                                    } else {
                                        TagColor::Success
                                    })
                                    .build(ui),
                                ),
                        )
                        .child(
                            text(&dp.meaning_zh)
                                .font(theme.font_sm())
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .children(dp.note.as_deref().map(|n| {
                            text(n)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap()
                        }))
                        .child(
                            Flex::new()
                                .wrap(true)
                                .gap(FlexGap::Px(6.0))
                                .child(
                                    Button::new("朗读")
                                        .key(format!("quick-dict-phrase-speak-{pi}"))
                                        .size(ComponentSize::Small)
                                        .text_btn()
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(move |st: &mut AppState| {
                                            st.speak_english(&speak_p);
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("短语入复习")
                                        .key(format!("quick-dict-phrase-review-{pi}"))
                                        .size(ComponentSize::Small)
                                        .on_press(move |st: &mut AppState| {
                                            st.add_word_to_review(
                                                add_p.clone(),
                                                add_m.clone(),
                                                None,
                                                Some("phrase".to_owned()),
                                            );
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("送去跟读")
                                        .key(format!("quick-dict-phrase-shadow-{pi}"))
                                        .size(ComponentSize::Small)
                                        .text_btn()
                                        .icon(&icons::AUDIO)
                                        .on_press(move |st: &mut AppState| {
                                            st.quick_dict_send_to_shadowing(
                                                shadow_p.clone(),
                                                shadow_m.clone(),
                                            );
                                        })
                                        .build(ui),
                                )
                                .build(ui),
                        ),
                )
        });
        soft_shadow(
            el().w_full()
                .radius(10.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .padding(14.0)
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(Text::new(phrases_title).strong(true).build(ui))
                        .children(items),
                ),
            theme,
        )
    });

    col()
        .key(format!(
            "quick-dict-result-{}",
            res.query.to_ascii_lowercase()
        ))
        .w_full()
        .gap(12.0)
        .instant_changes()
        .child(header_card)
        .children(meaning_card)
        .child(actions_card)
        .children(phrases_card)
}
