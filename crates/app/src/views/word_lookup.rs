use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    CefrLevel, ReadingHighlightMode, UnitLine, WordFamiliarity, tokenize_for_reading,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::state::{AppState, GrowthTab};
use crate::state_v2::WordLookupState;
use crate::views::common::soft_shadow;

/// Renders a paragraph of `UnitLine` text as clickable LingQ-style tokens with an anchored
/// offline lookup `Popover` on the currently selected token.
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

        let norm = tok.normalized.unwrap_or_else(|| tok.raw.to_ascii_lowercase());
        let state = s
            .word_states
            .get(&norm)
            .map(|ws| ws.state)
            .unwrap_or(WordFamiliarity::New);

        let is_rare_plain = stage.reading_highlight == ReadingHighlightMode::RareOnly
            && state == WordFamiliarity::Known;

        let (bg, border, fg) = match state {
            WordFamiliarity::New if !is_rare_plain => {
                (theme.primary.bg, theme.primary.border, theme.primary.text)
            }
            WordFamiliarity::Learning => (
                theme.warning.bg,
                theme.warning.border,
                theme.warning.text,
            ),
            _ => (
                rune::Color::TRANSPARENT,
                rune::Color::TRANSPARENT,
                theme.color_text,
            ),
        };

        let is_selected = active_lookup
            .is_some_and(|lp| lp.line_idx == line_idx && lp.tok_idx == tok_idx);

        let surface_for_cb = tok.raw.clone();
        let ctx_for_cb = context_sentence.clone();
        let mut word_el = el()
            .key(format!("{key_prefix}-l{line_idx}-t{tok_idx}"))
            .px(4.0)
            .py(1.0)
            .radius(5.0)
            .fill(bg)
            .border(1.0, if is_selected { theme.primary.base } else { border })
            .cursor(Cursor::Pointer)
            .child(
                text(&tok.raw)
                    .font(TextStyle::new(16.0, if is_selected { 600.0 } else { 400.0 }).lh(26.0))
                    .color(fg),
            )
            .on_press(move |st: &mut AppState| {
                st.lookup_word_token(surface_for_cb.clone(), ctx_for_cb.clone(), line_idx, tok_idx);
            });

        if is_selected && let Some(lookup) = active_lookup {
            let pop_content = build_lookup_popover_body(s, ui, lookup);
            let close_is_guided = key_prefix.starts_with("guided");
            word_el = Popover::new(format!("{key_prefix}-pop-{line_idx}-{tok_idx}"), word_el, pop_content)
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
                .children(is_speaking_line.then(|| {
                    Tag::new("朗读中").color(TagColor::Success).build(ui)
                })),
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
            if let Some(ref ph) = e.phonetic {
                format!("{}  {}", e.lemma, ph)
            } else {
                e.lemma.clone()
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
    let current_state = lookup
        .state
        .as_ref()
        .map(|ws| ws.state)
        .unwrap_or(WordFamiliarity::New);
    let meaning = lookup
        .entry
        .as_ref()
        .map(|e| e.zh_meaning.clone())
        .unwrap_or_else(|| "内置词典暂无此词，可在「成长与设置」挂载完整 ECDICT 或使用 AI 深解。".to_owned());
    let example = lookup
        .entry
        .as_ref()
        .and_then(|e| e.example_en.clone());

    let mut meta = row().gap(6.0).center_y();
    if let Some(ref entry) = lookup.entry {
        if let Some(ref pos) = entry.pos {
            meta = meta.child(Tag::new(pos).color(TagColor::Default).build(ui));
        }
        if let Some(cefr) = entry.cefr {
            meta = meta.child(Tag::new(cefr.as_str()).color(cefr_tag_color(cefr)).build(ui));
        }
    }
    meta = meta.child(
        Tag::new(current_state.label_zh())
            .color(match current_state {
                WordFamiliarity::Known => TagColor::Success,
                WordFamiliarity::Learning => TagColor::Warning,
                WordFamiliarity::Ignored => TagColor::Default,
                WordFamiliarity::New => TagColor::Processing,
            })
            .build(ui),
    );

    let speak_word = lemma.clone();
    let known_lemma = lemma.clone();
    let learning_lemma = lemma.clone();
    let ignored_lemma = lemma.clone();
    let review_lemma = lemma.clone();
    let review_meaning = meaning.clone();
    let review_example = example.clone();
    let ai_word = lookup.surface.clone();
    let ai_ctx = lookup.context.clone();
    let has_ai = s.ai.has_api_key();

    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(8.0)
                .child(
                    Text::new(&lemma)
                        .key(format!("pop-word-{lemma}"))
                        .strong(true)
                        .copyable_default()
                        .build(ui),
                )
                .child(
                    Button::new("朗读")
                        .key(format!("pop-tts-{lemma}"))
                        .size(ComponentSize::Small)
                        .text_btn()
                        .icon(&icons::PLAY_CIRCLE)
                        .on_press(move |st: &mut AppState| st.speak_english(&speak_word))
                        .build(ui),
                ),
        )
        .child(meta)
        .child(Paragraph::new(&meaning).build(ui))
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
                    Button::new("朗读例句")
                        .key(format!("pop-ex-tts-{lemma}"))
                        .size(ComponentSize::Small)
                        .text_btn()
                        .icon(&icons::PLAY_CIRCLE)
                        .on_press(move |st: &mut AppState| st.speak_english(&speak_ex))
                        .build(ui),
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
                                None,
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
                                None,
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
                                None,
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

pub const fn cefr_tag_color(cefr: CefrLevel) -> TagColor {
    match cefr {
        CefrLevel::A1 => TagColor::Success,
        CefrLevel::A2 => TagColor::Custom(hex(0x08979C)),
        CefrLevel::B1 => TagColor::Processing,
        CefrLevel::B2 => TagColor::Custom(hex(0x531DAB)),
        CefrLevel::C1 => TagColor::Warning,
    }
}
