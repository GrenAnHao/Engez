use std::ops::Range;

use antd_rune::prelude::*;
use english_core::{CardType, DictationDiff, ItemKind};
use rune::{
    Align, Color, El, Icon, Span, TextDecoration, TextEdit, TextStyle, Tx, col, el, row, text,
    text_input,
};

/// Applies Ant Design's whisper-soft tertiary shadow stack directly to a card or container.
pub fn soft_shadow(mut target: El, theme: &AntTheme) -> El {
    for &shadow in &theme.box_shadow_tertiary {
        target = target.box_shadow(shadow);
    }
    target
}

/// Compact high-contrast tag pill using theme primary tokens (readable in both light and dark mode,
/// avoiding low-contrast yellow-on-yellow tag colors).
pub fn subtle_tag_pill(label: impl Into<String>, ui: &UiCtx) -> El {
    let theme = ui.theme();
    el().shrink_by(0.0)
        .radius(4.0)
        .fill(theme.primary.bg)
        .border(1.0, theme.primary.border)
        .px(6.0)
        .py(1.0)
        .child(
            text(label.into())
                .font(TextStyle::new(12.0, 500.0).lh(16.0))
                .color(theme.primary.text),
        )
}

/// Neutral high-contrast secondary pill for word familiarity state labels.
pub fn subtle_state_pill(label: impl Into<String>, ui: &UiCtx) -> El {
    let theme = ui.theme();
    el().shrink_by(0.0)
        .radius(4.0)
        .fill(theme.color_fill_secondary)
        .border(1.0, theme.color_border_secondary)
        .px(6.0)
        .py(1.0)
        .child(
            text(label.into())
                .font(TextStyle::new(12.0, 500.0).lh(16.0))
                .color(theme.color_text_secondary),
        )
}

/// Standard page wrapper with optional eyebrow label, level-2 title, subtitle, action slot, and airy rhythm.
pub fn page(
    ui: &UiCtx,
    eyebrow: Option<String>,
    title: &str,
    subtitle: Option<String>,
    extra: Option<El>,
    body: El,
) -> El {
    let theme = ui.theme();
    let mut left = col().grow(1.0).min_w(0.0).gap(4.0);
    if let Some(eb) = eyebrow {
        left = left.child(
            text(eb)
                .font(TextStyle::new(12.0, 600.0).lh(18.0))
                .color(theme.primary.base),
        );
    }
    left = left.child(Title::new(title, 2).build(ui));
    if let Some(sub) = subtitle {
        left = left.child(Paragraph::new(sub).secondary().build(ui));
    }

    let mut header = row()
        .w_full()
        .justify_between()
        .center_y()
        .gap(16.0)
        .child(left);
    if let Some(ex) = extra {
        header = header.child(el().shrink_by(0.0).child(ex));
    }

    col().w_full().gap(24.0).child(header).child(body)
}

/// Descriptor for a single elevated KPI card with semantic icon badge and tabular readout.
pub struct KpiItem<'a> {
    pub label: &'a str,
    pub value: String,
    pub hint: Option<&'a str>,
    pub icon: &'static Icon,
    pub accent_bg: Color,
    pub accent_fg: Color,
}

/// Equal-width horizontal row of elevated KPI cards backed by Ant Design `Row`/`Col`.
pub fn kpi_row(ui: &UiCtx, items: Vec<KpiItem<'_>>) -> El {
    let theme = ui.theme();
    let count = items.len().max(1);
    let span = (24 / count).max(1) as u8;
    let cols = items.into_iter().enumerate().map(|(idx, item)| {
        let badge = el()
            .w(36.0)
            .h(36.0)
            .radius(8.0)
            .fill(item.accent_bg)
            .center()
            .child(
                AntIcon::new(item.icon)
                    .size(16.0)
                    .color(item.accent_fg)
                    .build(ui),
            );
        let mut inner = col()
            .w_full()
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(8.0)
                    .child(Text::new(item.label).secondary().build(ui))
                    .child(badge),
            )
            .child(
                text(item.value)
                    .font(TextStyle::new(28.0, 600.0).lh(34.0).features("'tnum' 1"))
                    .color(theme.color_text),
            );
        if let Some(hint) = item.hint {
            inner = inner.child(
                text(hint)
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary)
                    .wrap(),
            );
        }
        let card = soft_shadow(
            el().key(format!("kpi-card-{idx}"))
                .w_full()
                .radius(12.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .padding(20.0)
                .child(inner),
            theme,
        );
        Col::new(span, card)
    });
    Row::new().gutter(20.0, 20.0).cols(cols).build(ui)
}

/// Builds a card with generous Standard-density padding and subtle floating shadow.
pub fn elevated_card(card: Card, ui: &UiCtx) -> El {
    let theme = ui.theme();
    soft_shadow(card.body_padding(24.0).build(ui), theme)
}

/// Builds a card with custom body padding and subtle floating shadow.
pub fn elevated_card_pad(card: Card, pad: f32, ui: &UiCtx) -> El {
    let theme = ui.theme();
    soft_shadow(card.body_padding(pad).build(ui), theme)
}

/// Compact empty state with comfortable vertical breathing room and intrinsic-width action button.
pub fn empty_block(ui: &UiCtx, description: &str, action: Option<El>) -> El {
    let mut empty = Empty::new().simple(true).description(description);
    if let Some(btn) = action {
        empty = empty.footer(row().center().child(btn));
    }
    el().w_full().py(24.0).child(empty.build(ui))
}

pub const fn card_type_label(card_type: CardType) -> &'static str {
    match card_type {
        CardType::Word => "单词",
        CardType::Sentence => "句子",
        CardType::Listening => "听力",
        CardType::Speaking => "口语",
    }
}

pub const fn item_kind_label(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Word => "单词",
        ItemKind::Sentence => "句子",
        ItemKind::ListeningClip => "听力片段",
        ItemKind::SpeakingPrompt => "口语话题",
    }
}

/// Formats a wordbook selector label without duplicating a CEFR level suffix that is
/// already embedded in `title` (e.g. `"日常基础词书（A2）"` + `"A2"` stays `"日常基础词书（A2）"`).
pub fn format_wordbook_option_label(title: &str, cefr_range: &str) -> String {
    let norm = |s: &str| s.replace(['–', '—', '－'], "-").to_ascii_lowercase();
    let cefr_trimmed = cefr_range.trim();
    if cefr_trimmed.is_empty() || norm(title).contains(&norm(cefr_trimmed)) {
        title.to_owned()
    } else {
        format!("{title}（{cefr_trimmed}）")
    }
}

/// Shared non-blocking microphone device selector, refresh trigger, and one-click switch away
/// from virtual/remote microphones. Selection persists only in local `config.toml`.
pub fn render_microphone_selector(
    s: &crate::state::AppState,
    ui: &UiCtx,
    key_prefix: &str,
    show_virtual_warning: bool,
) -> El {
    let default_label = s
        .settings
        .audio_input_devices
        .iter()
        .find(|d| d.is_default())
        .map(|d| format!("系统默认（{}）", d.name()))
        .unwrap_or_else(|| "系统默认麦克风".to_owned());
    let mut mic_opts = vec![SelectOption::new("", default_label)];
    for d in &s.settings.audio_input_devices {
        mic_opts.push(SelectOption::new(d.id(), d.name()));
    }
    let active_val = s.settings.selected_input_device_id.as_deref().unwrap_or("");

    let controls = Flex::new()
        .wrap(true)
        .align(FlexAlign::Center)
        .gap(FlexGap::Px(10.0))
        .child(
            Select::new(format!("{key_prefix}-mic-select"), mic_opts)
                .value(Some(active_val))
                .width(260.0)
                .on_choose::<crate::state::AppState>(|st, v, _| {
                    st.select_audio_input_device(if v.is_empty() {
                        None
                    } else {
                        Some(v.to_owned())
                    });
                })
                .build(ui),
        )
        .child(
            Button::new("刷新麦克风")
                .key(format!("{key_prefix}-mic-refresh-btn"))
                .size(ComponentSize::Small)
                .on_press(|st: &mut crate::state::AppState| {
                    st.refresh_audio_input_devices();
                })
                .build(ui),
        )
        .build(ui);

    let virtual_banner = show_virtual_warning
        .then(|| {
            match (
                s.effective_input_device(),
                s.suggested_physical_input_device(),
            ) {
                (Some(eff_dev), Some(phys_dev)) => {
                    let phys_id = phys_dev.id().to_owned();
                    let phys_label = format!("一键切换到 {}", phys_dev.name());
                    Some(
                        col()
                            .w_full()
                            .gap(8.0)
                            .child(
                                Alert::new(format!(
                                    "当前麦克风「{}」可能是虚拟/远程设备，可能录不到真实人声，建议切换为物理麦克风。",
                                    eff_dev.name()
                                ))
                                .key(format!("{key_prefix}-virtual-mic-alert"))
                                .alert_type(AlertType::Warning)
                                .show_icon(true)
                                .build(ui),
                            )
                            .child(
                                row().child(
                                    Button::new(phys_label)
                                        .key(format!("{key_prefix}-switch-physical-mic-btn"))
                                        .primary()
                                        .on_press(move |st: &mut crate::state::AppState| {
                                            st.select_audio_input_device(Some(phys_id.clone()));
                                        })
                                        .build(ui),
                                ),
                            ),
                    )
                }
                _ => None,
            }
        })
        .flatten();

    col()
        .w_full()
        .gap(8.0)
        .child(controls)
        .children(virtual_banner)
}

fn filter_valid_ranges(source: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let len = source.len();
    ranges
        .iter()
        .filter(|r| {
            r.start < r.end
                && r.end <= len
                && source.is_char_boundary(r.start)
                && source.is_char_boundary(r.end)
        })
        .cloned()
        .collect()
}

/// Single-line input styled like Ant Design `Input` with native red wavy underlines
/// rendered directly beneath wrong/extra words.
#[allow(clippy::too_many_arguments)]
pub fn wavy_error_input<S: 'static>(
    ui: &UiCtx,
    key: impl Into<String>,
    edit: &TextEdit,
    placeholder: impl Into<String>,
    error_ranges: &[Range<usize>],
    is_success: bool,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_submit: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let theme = ui.theme();
    let placeholder_str = placeholder.into();
    let valid_ranges = filter_valid_ranges(&edit.text, error_ranges);

    let decorations: Vec<TextDecoration> = valid_ranges
        .iter()
        .map(|r| {
            TextDecoration::underline(r.clone())
                .wavy()
                .color(theme.error.base)
                .thickness(1.6)
                .offset(2.0)
        })
        .collect();
    let spans: Vec<Span> = valid_ranges
        .iter()
        .map(|r| Span::new(r.start, r.end).color(theme.error.base))
        .collect();

    let border_color = if !valid_ranges.is_empty() {
        theme.error.base
    } else if is_success {
        theme.success.base
    } else {
        theme.color_border
    };

    let field = text_input(edit, theme.font_base())
        .key(key.into())
        .label(placeholder_str.clone())
        .single_line()
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .align_y(Align::Center)
        .color(theme.color_text)
        .caret(theme.color_text, theme.primary.base.alpha(0.22))
        .placeholder(placeholder_str, theme.color_text_placeholder)
        .spans(spans)
        .text_decorations(decorations)
        .on_edit(on_edit)
        .on_submit(on_submit);

    row()
        .w_full()
        .h(theme.size_height(ComponentSize::Middle))
        .px(11.0)
        .center_y()
        .radius(theme.border_radius)
        .fill(theme.color_bg_container)
        .border(1.0, border_color)
        .child(row().grow(1.0).min_w(0.0).h_full().clip_x().child(field))
}

/// Comparison feedback panel marking wrong/extra words with red wavy underlines
/// and missing reference words with bold green highlights.
pub fn render_wavy_diff_panel(
    ui: &UiCtx,
    user_answer: &str,
    expected_answer: &str,
    diff: &DictationDiff,
    explanation: Option<&str>,
    extra_action: Option<El>,
) -> El {
    let theme = ui.theme();
    let wrong_ranges = filter_valid_ranges(user_answer, &diff.wrong_actual_ranges);
    let missing_ranges = filter_valid_ranges(expected_answer, &diff.missing_expected_ranges);

    let wrong_spans: Vec<Span> = wrong_ranges
        .iter()
        .map(|r| Span::new(r.start, r.end).color(theme.error.base))
        .collect();
    let wrong_decos: Vec<TextDecoration> = wrong_ranges
        .iter()
        .map(|r| {
            TextDecoration::underline(r.clone())
                .wavy()
                .color(theme.error.base)
                .thickness(1.6)
                .offset(2.0)
        })
        .collect();

    let missing_spans: Vec<Span> = missing_ranges
        .iter()
        .map(|r| Span::new(r.start, r.end).color(theme.success.text).bold())
        .collect();
    let missing_decos: Vec<TextDecoration> = missing_ranges
        .iter()
        .map(|r| {
            TextDecoration::underline(r.clone())
                .color(theme.success.base)
                .thickness(1.5)
                .offset(2.0)
        })
        .collect();

    let mut summary_parts = Vec::new();
    if !diff.missing_words.is_empty() {
        summary_parts.push(format!("缺失：[{}]", diff.missing_words.join(", ")));
    }
    if !diff.wrong_or_extra_words.is_empty() {
        summary_parts.push(format!(
            "误写/多余：[{}]",
            diff.wrong_or_extra_words.join(", ")
        ));
    }
    let mut summary = if summary_parts.is_empty() {
        "（已自动忽略大小写与标点差异）".to_owned()
    } else {
        format!(
            "{}（已自动忽略大小写与标点差异）",
            summary_parts.join(" · ")
        )
    };
    if let Some(exp) = explanation.map(str::trim).filter(|s| !s.is_empty()) {
        summary.push_str(&format!(" · {exp}"));
    }

    el().w_full()
        .radius(10.0)
        .fill(theme.warning.bg)
        .border(1.0, theme.warning.border)
        .padding(14.0)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(10.0)
                        .child(
                            text("请检查划红波浪线的单词")
                                .font(theme.font_strong())
                                .color(theme.warning.text),
                        )
                        .children(extra_action),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("你的作答：")
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            el().grow(1.0).min_w(0.0).child(
                                text(user_answer)
                                    .font(TextStyle::new(15.0, 500.0).lh(24.0))
                                    .color(theme.color_text)
                                    .spans(wrong_spans)
                                    .text_decorations(wrong_decos)
                                    .wrap(),
                            ),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("参考答案：")
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            el().grow(1.0).min_w(0.0).child(
                                text(expected_answer)
                                    .font(TextStyle::new(15.0, 500.0).lh(24.0))
                                    .color(theme.color_text)
                                    .spans(missing_spans)
                                    .text_decorations(missing_decos)
                                    .wrap(),
                            ),
                        ),
                )
                .child(
                    text(summary)
                        .font(theme.font_sm())
                        .color(theme.color_text_secondary)
                        .wrap(),
                ),
        )
}

/// Compact live microphone level indicator displayed while recording.
pub fn render_recording_level_meter(ui: &UiCtx, level: f32, elapsed_ms: u64) -> El {
    let theme = ui.theme();
    let clamped = level.clamp(0.0, 1.0);
    let bars = (0..14).map(|idx| {
        let threshold = (idx as f32 + 1.0) / 14.0 * 0.85;
        let lit = clamped >= threshold;
        let bar_h = 8.0 + (idx % 4) as f32 * 2.5 + if lit { 3.0 } else { 0.0 };
        let color = if !lit {
            theme.color_fill_secondary
        } else if idx >= 11 {
            theme.error.base
        } else if idx >= 8 {
            theme.warning.base
        } else {
            theme.success.base
        };
        el().w(4.0).h(bar_h).radius(2.0).fill(color)
    });
    let cue = if clamped >= 0.08 {
        "检测到清晰人声"
    } else {
        "请靠近麦克风说话"
    };

    el().w_full()
        .radius(10.0)
        .fill(theme.error.bg)
        .border(1.0, theme.error.border)
        .px(14.0)
        .py(10.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(12.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(el().w(8.0).h(8.0).radius(4.0).fill(theme.error.base))
                        .child(
                            text(format!("录音中 {}", crate::state::format_mm_ss(elapsed_ms)))
                                .font(theme.font_strong())
                                .color(theme.error.text),
                        )
                        .child(row().h(20.0).gap(3.0).center_y().children(bars)),
                )
                .child(
                    text(cue)
                        .font(theme.font_sm())
                        .color(theme.color_text_secondary),
                ),
        )
}
