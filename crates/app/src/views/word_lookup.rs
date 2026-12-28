use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    CefrLevel, ReadingHighlightMode, UnitLine, WordFamiliarity, common_exchange_items,
    entry_tag_labels, tokenize_for_reading,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::state::{AppState, GrowthTab, NavRoute};
use crate::state_v2::WordLookupState;
use crate::views::common::{elevated_card_pad, soft_shadow};

/// Renders a paragraph of `UnitLine` text as clickable LingQ-style tokens with an anchored
/// offline lookup `Popover` on the currently selected token.
#[allow(clippy::too_many_arguments)] // Inline token renderer needs layout, line context, lookup state, and display flags.
pub fn render_clickable_line(
    s: &AppState,
    ui: &UiCtx,
    line_idx: usize,
    line: &UnitLine,
    active_lookup: Option<&WordLookupState>,
    key_prefix: &str,
    show_translation: bool,
    is_speaking_line: bool,
) -> El {
    let theme = ui.theme();
    let stage = s.stage_profile();
    let tokens = tokenize_for_reading(&line.text);
    let context_sentence = line.text.clone();

    let mut chips = Vec::with_capacity(tokens.len());
    for (tok_idx, tok) in tokens.into_iter().enumerate() {
        if !tok.is_word {
            let trimmed = tok.raw.trim_matches(' ');
            if !trimmed.is_empty() {
                chips.push(
                    text(trimmed)
                        .font(TextStyle::new(16.0, 400.0).lh(28.0))
                        .color(theme.color_text),
                );
            }
            continue;
        }

        let norm = tok
            .normalized
            .unwrap_or_else(|| tok.raw.to_ascii_lowercase());
        let state = s.word_familiarity_for_token(&norm);

        let is_rare_plain = stage.reading_highlight == ReadingHighlightMode::RareOnly
            && state == WordFamiliarity::Known;

        let (bg, border, fg) = match state {
            WordFamiliarity::New if !is_rare_plain => {
                (theme.primary.bg, theme.primary.border, theme.primary.text)
            }
            WordFamiliarity::Learning => {
                (theme.warning.bg, theme.warning.border, theme.warning.text)
            }
            _ => (
                rune::Color::TRANSPARENT,
                rune::Color::TRANSPARENT,
                theme.color_text,
            ),
        };

        let is_selected =
            active_lookup.is_some_and(|lp| lp.line_idx == line_idx && lp.tok_idx == tok_idx);

        let surface_for_cb = tok.raw.clone();
        let ctx_for_cb = context_sentence.clone();
        let mut word_el = el()
            .key(format!("{key_prefix}-l{line_idx}-t{tok_idx}"))
            .px(4.0)
            .py(1.0)
            .radius(5.0)
            .fill(bg)
            .border(
                1.0,
                if is_selected {
                    theme.primary.base
                } else {
                    border
                },
            )
            .cursor(Cursor::Pointer)
            .child(
                text(&tok.raw)
                    .font(TextStyle::new(16.0, if is_selected { 600.0 } else { 400.0 }).lh(26.0))
                    .color(fg),
            )
            .on_press(move |st: &mut AppState| {
                st.lookup_word_token(
                    surface_for_cb.clone(),
                    ctx_for_cb.clone(),
                    line_idx,
                    tok_idx,
                );
            });

        if is_selected && let Some(lookup) = active_lookup {
            let pop_content = build_lookup_popover_body(s, ui, lookup);
            let close_is_guided = key_prefix.starts_with("guided");
            word_el = Popover::new(
                format!("{key_prefix}-pop-{line_idx}-{tok_idx}"),
                word_el,
                pop_content,
            )
            .title(lookup_title(lookup))
            .width(340.0)
            .open(true)
            .placement(Placement::Bottom)
            .on_close::<AppState>(move |st, _| {
                if close_is_guided {
                    if let Some(gs) = st.guided.as_mut() {
                        gs.lookup_popover = None;
                    }
                } else {
                    st.reader_lookup_popover = None;
                }
            })
            .build(ui);
        }

        chips.push(word_el);
    }

    let token_row = Flex::new()
        .wrap(true)
        .align(FlexAlign::Center)
        .gap(FlexGap::Px(4.0))
        .children(chips)
        .build(ui);

    let play_text = line.text.clone();
    let header_row = row()
        .w_full()
        .justify_between()
        .center_y()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .children(line.speaker.as_deref().map(|sp| {
                    Tag::new(sp)
                        .color(if is_speaking_line {
                            TagColor::Processing
                        } else {
                            TagColor::Default
                        })
                        .build(ui)
                }))
                .children(
                    is_speaking_line.then(|| Tag::new("朗读中").color(TagColor::Success).build(ui)),
                ),
        )
        .child(
            Button::new("朗读")
                .key(format!("{key_prefix}-speak-{line_idx}"))
                .text_btn()
                .size(ComponentSize::Small)
                .icon(&icons::PLAY_CIRCLE)
                .on_press(move |st: &mut AppState| st.speak_english_line(&play_text, line_idx))
                .build(ui),
        );

    let mut content = col().w_full().gap(8.0).child(header_row).child(token_row);
    if show_translation && !line.translation.trim().is_empty() {
        content = content.child(
            text(&line.translation)
                .font(theme.font_sm())
                .color(theme.color_text_secondary)
                .wrap(),
        );
    }

    soft_shadow(
        el().w_full()
            .radius(10.0)
            .fill(if is_speaking_line {
                theme.primary.bg
            } else {
                theme.color_bg_container
            })
            .border(
                1.0,
                if is_speaking_line {
                    theme.primary.border
                } else {
                    theme.color_border_secondary
                },
            )
            .padding(16.0)
            .child(content),
        theme,
    )
}

fn lookup_title(lookup: &WordLookupState) -> String {
    match &lookup.entry {
        Some(e) => {
            let surface = lookup.surface.trim();
            let head = if !surface.is_empty() && !surface.eq_ignore_ascii_case(&e.lemma) {
                format!("{surface} → {}", e.lemma)
            } else {
                e.lemma.clone()
            };
            if let Some(ref ph) = e.phonetic {
                format!("{head}  {ph}")
            } else {
                head
            }
        }
        None => lookup.surface.clone(),
    }
}

fn build_lookup_popover_body(s: &AppState, ui: &UiCtx, lookup: &WordLookupState) -> El {
    let lemma = lookup
        .entry
        .as_ref()
        .map(|e| e.lemma.clone())
        .unwrap_or_else(|| lookup.surface.trim().to_ascii_lowercase());
    let current_state = s
        .word_states
        .get(&lemma)
        .or(lookup.state.as_ref())
        .map(|ws| ws.state)
        .unwrap_or(WordFamiliarity::New);
    let meaning = lookup
        .entry
        .as_ref()
        .map(|e| e.zh_meaning.clone())
        .unwrap_or_else(|| {
            "内置词典暂无此词，可在「成长与设置」挂载完整 ECDICT 或使用 AI 深解。".to_owned()
        });
    let example = lookup.entry.as_ref().and_then(|e| e.example_en.clone());

    let mut meta_tags = Vec::new();
    if let Some(ref entry) = lookup.entry {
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
        for label in entry_tag_labels(entry) {
            meta_tags.push(Tag::new(label).color(TagColor::Warning).build(ui));
        }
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
    let meta = Flex::new()
        .wrap(true)
        .align(FlexAlign::Center)
        .gap(FlexGap::Px(6.0))
        .children(meta_tags)
        .build(ui);

    let trimmed_surface = lookup.surface.trim();
    let surface_sample = (!trimmed_surface.is_empty()).then(|| trimmed_surface.to_owned());
    let speak_word = if trimmed_surface.is_empty() {
        lemma.clone()
    } else {
        trimmed_surface.to_owned()
    };
    let known_lemma = lemma.clone();
    let known_surface = surface_sample.clone();
    let learning_lemma = lemma.clone();
    let learning_surface = surface_sample.clone();
    let ignored_lemma = lemma.clone();
    let ignored_surface = surface_sample;
    let review_lemma = lemma.clone();
    let review_meaning = meaning.clone();
    let review_example = example.clone();
    let ai_word = lookup.surface.clone();
    let ai_ctx = lookup.context.clone();
    let has_ai = s.ai.has_api_key();

    let unit_exprs: &[english_core::UnitKeyExpression] = if s.route == NavRoute::GuidedSession {
        s.guided
            .as_ref()
            .map(|g| g.unit.payload.key_vocab.as_slice())
            .unwrap_or(&[])
    } else {
        s.graded_reader_unit_id
            .as_deref()
            .and_then(|id| s.curriculum_units.iter().find(|u| u.id == id))
            .or_else(|| s.recommended_unit())
            .or_else(|| s.curriculum_units.first())
            .map(|u| u.payload.key_vocab.as_slice())
            .unwrap_or(&[])
    };
    let detected_phrases =
        english_core::detect_phrases_at_token(&lookup.context, &lookup.surface, unit_exprs);
    let phrases_panel = (!detected_phrases.is_empty()).then(|| {
        let theme = ui.theme();
        let mut items_col = col().w_full().gap(6.0).child(
            text("语境固定搭配")
                .font(theme.font_sm())
                .color(theme.primary.text),
        );
        for (pi, dp) in detected_phrases.into_iter().enumerate() {
            let speak_p = dp.phrase.clone();
            let add_p = dp.phrase.clone();
            let add_m = dp.meaning_zh.clone();
            let add_ctx = lookup.context.clone();
            let badge_label = if dp.from_unit {
                "本课词组"
            } else {
                "高频搭配"
            };
            let badge_color = if dp.from_unit {
                TagColor::Processing
            } else {
                TagColor::Success
            };
            items_col =
                items_col.child(
                    el().w_full()
                        .radius(6.0)
                        .fill(theme.color_bg_container)
                        .border(1.0, theme.color_border_secondary)
                        .padding(8.0)
                        .child(
                            col()
                                .w_full()
                                .gap(4.0)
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
                                        .child(el().shrink_by(0.0).child(
                                            Tag::new(badge_label).color(badge_color).build(ui),
                                        )),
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
                                    row()
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            Button::new("朗读")
                                                .key(format!("pop-phrase-tts-{lemma}-{pi}"))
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
                                                .key(format!("pop-phrase-rev-{lemma}-{pi}"))
                                                .size(ComponentSize::Small)
                                                .on_press(move |st: &mut AppState| {
                                                    st.add_word_to_review(
                                                        add_p.clone(),
                                                        add_m.clone(),
                                                        Some(add_ctx.clone()),
                                                        Some("phrase".to_owned()),
                                                    );
                                                })
                                                .build(ui),
                                        ),
                                ),
                        ),
                );
        }
        el().w_full()
            .radius(8.0)
            .fill(theme.primary.bg)
            .border(1.0, theme.primary.border)
            .padding(8.0)
            .child(items_col)
    });

    let exchange_line = lookup
        .entry
        .as_ref()
        .and_then(|e| e.exchange.as_deref())
        .map(common_exchange_items)
        .filter(|items| !items.is_empty())
        .map(|items| {
            let text_val = items
                .iter()
                .map(|(k, v)| format!("{k} {v}"))
                .collect::<Vec<_>>()
                .join(" · ");
            Paragraph::new(format!("词形：{text_val}"))
                .key(format!("lookup-exchange-{lemma}"))
                .secondary()
                .build(ui)
        });

    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(8.0)
                .child(el().grow(1.0).min_w(0.0).child(meta))
                .child(
                    el().shrink_by(0.0).child(
                        Button::new("朗读")
                            .key(format!("pop-tts-{lemma}"))
                            .size(ComponentSize::Small)
                            .text_btn()
                            .icon(&icons::PLAY_CIRCLE)
                            .on_press(move |st: &mut AppState| st.speak_english(&speak_word))
                            .build(ui),
                    ),
                ),
        )
        .child(Paragraph::new(&meaning).build(ui))
        .children(exchange_line)
        .children(phrases_panel)
        .children(example.map(|ex| {
            let speak_ex = ex.clone();
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(8.0)
                .child(
                    el().grow(1.0).min_w(0.0).child(
                        Paragraph::new(&ex)
                            .key(format!("pop-ex-{lemma}"))
                            .secondary()
                            .copyable_default()
                            .build(ui),
                    ),
                )
                .child(
                    el().shrink_by(0.0).child(
                        Button::new("朗读例句")
                            .key(format!("pop-ex-tts-{lemma}"))
                            .size(ComponentSize::Small)
                            .text_btn()
                            .icon(&icons::PLAY_CIRCLE)
                            .on_press(move |st: &mut AppState| st.speak_english(&speak_ex))
                            .build(ui),
                    ),
                )
        }))
        .child(
            row()
                .gap(6.0)
                .child(
                    Button::new("认识")
                        .key(format!("pop-known-{lemma}"))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.mark_word_familiarity(
                                known_lemma.clone(),
                                known_surface.clone(),
                                WordFamiliarity::Known,
                                true,
                            );
                        })
                        .build(ui),
                )
                .child(
                    Button::new("学习中")
                        .key(format!("pop-learn-{lemma}"))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.mark_word_familiarity(
                                learning_lemma.clone(),
                                learning_surface.clone(),
                                WordFamiliarity::Learning,
                                true,
                            );
                        })
                        .build(ui),
                )
                .child(
                    Button::new("忽略")
                        .key(format!("pop-ignore-{lemma}"))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.mark_word_familiarity(
                                ignored_lemma.clone(),
                                ignored_surface.clone(),
                                WordFamiliarity::Ignored,
                                true,
                            );
                        })
                        .build(ui),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("加入复习")
                        .key(format!("pop-review-{lemma}"))
                        .primary()
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.add_word_to_review(
                                review_lemma.clone(),
                                review_meaning.clone(),
                                review_example.clone(),
                                Some("reader".to_owned()),
                            );
                        })
                        .build(ui),
                )
                .child(if has_ai {
                    Button::new("AI 语境深解")
                        .key(format!("pop-ai-{lemma}"))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.request_ai_explain_word(ai_word.clone(), ai_ctx.clone());
                        })
                        .build(ui)
                } else {
                    Button::new("配置 AI 深解")
                        .key(format!("pop-ai-cfg-{lemma}"))
                        .size(ComponentSize::Small)
                        .text_btn()
                        .on_press(|st: &mut AppState| st.open_growth(GrowthTab::Settings))
                        .build(ui)
                }),
        )
}

pub fn render_offline_lookup_card(s: &AppState, ui: &UiCtx, lookup: &WordLookupState) -> El {
    elevated_card_pad(
        Card::new()
            .key("reader-offline-lookup-card")
            .title(format!("离线词典 · {}", lookup_title(lookup)))
            .extra(
                Button::new("关闭")
                    .key("reader-offline-lookup-close")
                    .text_btn()
                    .size(ComponentSize::Small)
                    .on_press(|st: &mut AppState| st.reader_lookup_popover = None)
                    .build(ui),
            )
            .child(build_lookup_popover_body(s, ui, lookup)),
        18.0,
        ui,
    )
}

pub const fn cefr_tag_color(cefr: CefrLevel) -> TagColor {
    match cefr {
        CefrLevel::A1 => TagColor::Success,
        CefrLevel::A2 => TagColor::Custom(hex(0x08979C)),
        CefrLevel::B1 => TagColor::Processing,
        CefrLevel::B2 => TagColor::Custom(hex(0x531DAB)),
        CefrLevel::C1 => TagColor::Warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use english_core::LexiconEntry;

    fn sample_lookup(surface: &str, entry: Option<LexiconEntry>) -> WordLookupState {
        WordLookupState {
            surface: surface.to_owned(),
            context: String::new(),
            line_idx: 0,
            tok_idx: 0,
            entry,
            state: None,
        }
    }

    fn sample_entry(lemma: &str, phonetic: Option<&str>) -> LexiconEntry {
        LexiconEntry {
            lemma: lemma.to_owned(),
            phonetic: phonetic.map(ToOwned::to_owned),
            pos: Some("adj.".to_owned()),
            zh_meaning: "在……附近".to_owned(),
            en_brief: None,
            cefr: Some(CefrLevel::A1),
            freq_rank: Some(35),
            example_en: None,
            example_zh: None,
            tag: None,
            exchange: None,
        }
    }

    #[test]
    fn lookup_title_formats_exact_case_inflected_and_missing() {
        assert_eq!(
            lookup_title(&sample_lookup(
                "station",
                Some(sample_entry("station", Some("/ˈsteɪʃn/")))
            )),
            "station  /ˈsteɪʃn/"
        );
        assert_eq!(
            lookup_title(&sample_lookup(
                "Station",
                Some(sample_entry("station", Some("/ˈsteɪʃn/")))
            )),
            "station  /ˈsteɪʃn/"
        );
        assert_eq!(
            lookup_title(&sample_lookup(
                "nearest",
                Some(sample_entry("near", Some("/nɪər/")))
            )),
            "nearest → near  /nɪər/"
        );
        assert_eq!(
            lookup_title(&sample_lookup("nearest", Some(sample_entry("near", None)))),
            "nearest → near"
        );
        assert_eq!(lookup_title(&sample_lookup("xyzzy", None)), "xyzzy");
    }
}
