use std::sync::Arc;

use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    MannerOfArticulation, MinimalPairDrillKind, MinimalPairPack, MinimalPairQueueMode,
    PhonemeCategory, PhonemeEntry, PhonemeMasteryStatus, PlaceOfArticulation,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::state::{AppState, format_mm_ss};
use crate::state_phonetics::{
    MinimalPairSourceTab, PhonemeChartTab, PhoneticsSubTab, VowelChartMode,
};
use crate::state_shadowing::{ShadowingAsrStatus, ShadowingPhase, ShadowingTriggerMode};
use crate::views::common::{
    elevated_card_pad, render_microphone_selector, render_recording_level_meter,
    render_wavy_diff_panel, soft_shadow,
};
use crate::views::phonetics_diagrams::{
    VOWEL_TRAP_H, VOWEL_TRAP_W, trapezoid_point, vocal_tract_diagram, vowel_trapezoid_backdrop,
};
use crate::views::shadowing_charts::{dual_waveform_canvas_shared, pitch_contour_canvas_shared};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let mastered = s.practice.phonetics.mastered_count();
    let total = s.phoneme_catalog().len().max(48);

    let sub_switcher = Segmented::new(
        "phonetics-sub-switcher",
        vec![
            SegmentedOption::new(PhoneticsSubTab::Chart.key(), "48 音标总览"),
            SegmentedOption::new(PhoneticsSubTab::MinimalPairs.key(), "最小对立对辨音"),
            SegmentedOption::new(PhoneticsSubTab::Shadowing.key(), "跟读与语调"),
            SegmentedOption::new(PhoneticsSubTab::Diagnostic.key(), "难点快速诊断"),
        ],
        s.practice.phonetics.sub_tab.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.practice.phonetics.sub_tab = match val {
            "minimal_pairs" => PhoneticsSubTab::MinimalPairs,
            "shadowing" => {
                st.ensure_shadowing_default_target();
                PhoneticsSubTab::Shadowing
            }
            "diagnostic" => PhoneticsSubTab::Diagnostic,
            _ => PhoneticsSubTab::Chart,
        };
    })
    .build(ui);

    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .gap(16.0)
        .child(sub_switcher)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    Tag::new(format!("已掌握 {mastered} / {total}"))
                        .color(if mastered >= total {
                            TagColor::Success
                        } else {
                            TagColor::Processing
                        })
                        .build(ui),
                )
                .children((!s.profile.phonetics_onboarding_done).then(|| {
                    Button::new("完成入门引导")
                        .key("ph-mark-onboarding-done-top")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.mark_phonetics_onboarding_done(true))
                        .build(ui)
                })),
        );

    let audio_notice = s.practice.phonetics.audio_notice.as_deref().map(|msg| {
        Alert::new(msg)
            .key("ph-audio-notice")
            .alert_type(AlertType::Warning)
            .show_icon(true)
            .build(ui)
    });

    let body = match s.practice.phonetics.sub_tab {
        PhoneticsSubTab::Chart => render_chart_view(s, ui),
        PhoneticsSubTab::MinimalPairs => render_minimal_pairs_view(s, ui),
        PhoneticsSubTab::Shadowing => render_shadowing_view(s, ui),
        PhoneticsSubTab::Diagnostic => render_diagnostic_view(s, ui),
    };

    col()
        .w_full()
        .gap(12.0)
        .child(
            col()
                .gap(2.0)
                .child(Title::new("音标与辨音工作台", 2).build(ui))
                .child(
                    text("美式 GA 音标为主（附英式 RP 对照）· 内置 48 个真人孤立音素录音与 25,000+ 离线 CMUdict 最小对立对")
                        .font(theme.font_sm())
                        .color(theme.color_text_secondary)
                        .wrap(),
                ),
        )
        .child(header)
        .children(audio_notice)
        .child(body)
        .children((!s.practice.phonetics.progress_by_id.is_empty()).then(|| {
            el().w_full().child(
                text(format!(
                    "已跟听 {} 个音素 · 提示：辨音训练支持 Space 重播、1/2 选择、Enter 下一题、R 连听对比",
                    s.practice.phonetics.practiced_count()
                ))
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
            )
        }))
}

// ─── Sub-view 1: 48-Phoneme Interactive Chart ───────────────────────────────

fn render_chart_view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let catalog = s.phoneme_catalog();
    let selected = s
        .find_phoneme(&s.practice.phonetics.selected_phoneme_id)
        .or_else(|| catalog.first());

    let category_switch = Segmented::new(
        "ph-chart-tab",
        vec![
            SegmentedOption::new(PhonemeChartTab::Vowels.key(), "元音 (20)"),
            SegmentedOption::new(PhonemeChartTab::Consonants.key(), "辅音 (28)"),
        ],
        s.practice.phonetics.chart_tab.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.practice.phonetics.chart_tab = if val == "consonants" {
            PhonemeChartTab::Consonants
        } else {
            PhonemeChartTab::Vowels
        };
    })
    .build(ui);

    let cn_active = s.practice.phonetics.cn_priority_only;
    let priority_toggle = el()
        .key("ph-cn-priority-pill")
        .px(10.0)
        .py(4.0)
        .radius(999.0)
        .fill(if cn_active {
            theme.warning.bg
        } else {
            theme.color_bg_layout
        })
        .border(
            1.0,
            if cn_active {
                theme.warning.base
            } else {
                theme.color_border
            },
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    Switch::new("ph-cn-priority-toggle", cn_active)
                        .size(ComponentSize::Small)
                        .on_change(|st: &mut AppState| {
                            st.practice.phonetics.cn_priority_only =
                                !st.practice.phonetics.cn_priority_only;
                        })
                        .build(ui),
                )
                .child(
                    el().key("ph-cn-priority-label")
                        .cursor(Cursor::Pointer)
                        .on_press(|st: &mut AppState| {
                            st.practice.phonetics.cn_priority_only =
                                !st.practice.phonetics.cn_priority_only;
                        })
                        .child(text("高亮中国学习者高频难点").font(theme.font_sm()).color(
                            if cn_active {
                                theme.warning.text
                            } else {
                                theme.color_text
                            },
                        )),
                )
                .child(
                    Tag::new(if cn_active {
                        "已开启"
                    } else {
                        "点击开启"
                    })
                    .color(if cn_active {
                        TagColor::Warning
                    } else {
                        TagColor::Default
                    })
                    .build(ui),
                ),
        );

    let legend = row()
        .gap(12.0)
        .center_y()
        .child(status_dot_legend(theme.success.base, "已掌握", ui))
        .child(status_dot_legend(theme.primary.base, "学习中", ui))
        .child(status_dot_legend(theme.warning.base, "高频难点", ui));

    let chart_content = match s.practice.phonetics.chart_tab {
        PhonemeChartTab::Vowels => render_vowel_panel(s, ui, catalog),
        PhonemeChartTab::Consonants => render_consonant_matrix(s, ui, catalog),
    };

    let left_card = elevated_card_pad(
        Card::new().key("ph-chart-card").child(
            col()
                .w_full()
                .gap(16.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(category_switch)
                                .child(priority_toggle),
                        )
                        .child(legend),
                )
                .child(chart_content),
        ),
        20.0,
        ui,
    );

    let right_card = if let Some(entry) = selected {
        render_phoneme_detail_card(s, ui, entry)
    } else {
        Empty::new()
            .simple(true)
            .description("未加载到音标目录")
            .build(ui)
    };

    Row::new()
        .gutter(18.0, 18.0)
        .cols(vec![
            Col::new(15, left_card),
            Col::new(9, el().w_full().min_w(0.0).child(right_card)),
        ])
        .build(ui)
}

fn status_dot_legend(color: rune::Color, label: &str, ui: &UiCtx) -> El {
    let theme = ui.theme();
    row()
        .gap(5.0)
        .center_y()
        .child(el().w(7.0).h(7.0).radius(4.0).fill(color))
        .child(
            text(label)
                .font(theme.font_sm())
                .color(theme.color_text_secondary),
        )
}

fn render_vowel_panel(s: &AppState, ui: &UiCtx, catalog: &[PhonemeEntry]) -> El {
    let theme = ui.theme();
    let is_diph = s.practice.phonetics.vowel_mode == VowelChartMode::Diphthongs;
    let target_cat = if is_diph {
        PhonemeCategory::Diphthong
    } else {
        PhonemeCategory::Monophthong
    };
    let vowels: Vec<&PhonemeEntry> = catalog
        .iter()
        .filter(|p| p.category == target_cat)
        .collect();
    let all_diphthongs: Vec<PhonemeEntry> = catalog
        .iter()
        .filter(|p| p.category == PhonemeCategory::Diphthong)
        .cloned()
        .collect();

    let mode_switch = Segmented::new(
        "ph-vowel-mode",
        vec![
            SegmentedOption::new(VowelChartMode::Monophthongs.key(), "单元音 (12)"),
            SegmentedOption::new(VowelChartMode::Diphthongs.key(), "双元音 (8)"),
        ],
        s.practice.phonetics.vowel_mode.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.practice.phonetics.vowel_mode = if val == "diphthongs" {
            VowelChartMode::Diphthongs
        } else {
            VowelChartMode::Monophthongs
        };
    })
    .build(ui);

    // Axis captions around the IPA trapezoid.
    let backdrop = vowel_trapezoid_backdrop(
        is_diph,
        &all_diphthongs,
        &s.practice.phonetics.selected_phoneme_id,
        ui,
    );

    let mut overlay = el()
        .key(format!(
            "ph-vowel-trap-{}",
            s.practice.phonetics.vowel_mode.key()
        ))
        .w(VOWEL_TRAP_W)
        .h(VOWEL_TRAP_H)
        .child(backdrop)
        .child(
            el().absolute(66.0, 8.0).child(
                text("前元音 Front")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        )
        .child(
            el().absolute(256.0, 8.0).child(
                text("央")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        )
        .child(
            el().absolute(420.0, 8.0).child(
                text("后元音 Back")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        )
        .child(
            el().absolute(10.0, 30.0).child(
                text("高")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        )
        .child(
            el().absolute(10.0, 128.0).child(
                text("中")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        )
        .child(
            el().absolute(10.0, 226.0).child(
                text("低")
                    .font(theme.font_sm())
                    .color(theme.color_text_tertiary),
            ),
        );

    for v in &vowels {
        let f = v.articulation.vowel_frontness.unwrap_or(0.5);
        let h = v.articulation.vowel_height.unwrap_or(0.5);
        let pt = trapezoid_point(f, h, VOWEL_TRAP_W, VOWEL_TRAP_H);
        let tile = phoneme_tile(s, ui, v, 48.0, 28.0, "trap");
        overlay = overlay.child(
            el().absolute(
                (pt[0] - 24.0).clamp(4.0, VOWEL_TRAP_W - 52.0),
                (pt[1] - 14.0).clamp(4.0, VOWEL_TRAP_H - 32.0),
            )
            .child(tile),
        );
    }

    // Secondary clean grid below the trapezoid for guaranteed zero-overlap scanning & quick tap.
    let grid_tiles = vowels
        .iter()
        .map(|v| phoneme_tile(s, ui, v, 78.0, 42.0, "vgrid"));
    let grid_row = Flex::new()
        .wrap(true)
        .gap(FlexGap::Px(8.0))
        .children(grid_tiles)
        .build(ui);

    col()
        .w_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(mode_switch)
                .child(
                    text(if is_diph {
                        "箭头表示舌位从起点滑向终点"
                    } else {
                        "点击任意音标即播放真人孤立录音"
                    })
                    .font(theme.font_sm())
                    .color(theme.color_text_secondary),
                ),
        )
        .child(row().w_full().center().child(overlay))
        .child(Divider::new().build(ui))
        .child(
            col()
                .gap(8.0)
                .child(
                    text(if is_diph {
                        "双元音快速选择"
                    } else {
                        "单元音快速选择"
                    })
                    .font(theme.font_sm())
                    .color(theme.color_text_secondary),
                )
                .child(grid_row),
        )
}

fn render_consonant_matrix(s: &AppState, ui: &UiCtx, catalog: &[PhonemeEntry]) -> El {
    let theme = ui.theme();
    let places = PlaceOfArticulation::ALL;
    let manners = MannerOfArticulation::ALL;

    let mut header_row = row().w_full().gap(4.0).center_y();
    header_row = header_row.child(
        el().w(68.0).shrink_by(0.0).child(
            text("方式 \\ 部位")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        ),
    );
    for place in places {
        header_row = header_row.child(
            el().grow(1.0).min_w(0.0).center().py(4.0).child(
                text(place.label_zh())
                    .font(TextStyle::new(12.0, 600.0).lh(16.0))
                    .color(theme.color_text_secondary),
            ),
        );
    }

    let mut rows_col = col().w_full().gap(6.0).child(header_row);
    for manner in manners {
        let mut r = row().w_full().gap(4.0).center_y();
        r = r.child(
            el().w(68.0).shrink_by(0.0).child(
                text(manner.label_zh())
                    .font(TextStyle::new(12.0, 600.0).lh(16.0))
                    .color(theme.color_text_secondary),
            ),
        );
        for place in places {
            let mut matching: Vec<&PhonemeEntry> = catalog
                .iter()
                .filter(|p| {
                    p.category == PhonemeCategory::Consonant
                        && p.articulation.place == Some(place)
                        && p.articulation.manner == Some(manner)
                })
                .collect();
            matching.sort_by_key(|p| i32::from(p.voiced)); // voiceless first, voiced second

            let cell = if matching.is_empty() {
                el().grow(1.0)
                    .min_w(0.0)
                    .h(46.0)
                    .radius(6.0)
                    .fill(theme.color_border_secondary.alpha(0.28))
            } else {
                let is_pair = matching.len() > 1;
                let tile_w = if is_pair { 27.0 } else { 36.0 };
                let pills = matching
                    .into_iter()
                    .map(|p| phoneme_tile(s, ui, p, tile_w, 36.0, "cmat"));
                el().grow(1.0)
                    .min_w(0.0)
                    .h(46.0)
                    .radius(6.0)
                    .px(2.0)
                    .fill(theme.color_bg_layout)
                    .border(1.0, theme.color_border_secondary)
                    .center()
                    .child(row().gap(2.0).center_y().children(pills))
            };
            r = r.child(cell);
        }
        rows_col = rows_col.child(r);
    }

    let clusters: Vec<_> = catalog
        .iter()
        .filter(|p| p.category == PhonemeCategory::Cluster)
        .map(|p| phoneme_tile(s, ui, p, 72.0, 42.0, "cluster"))
        .collect();

    col()
        .w_full()
        .gap(14.0)
        .child(
            text("同格左侧为清辅音（声带不振），右侧为浊辅音（声带振动）；点击任意音标即发声。")
                .font(theme.font_sm())
                .color(theme.color_text_secondary),
        )
        .child(rows_col)
        .child(Divider::new().build(ui))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text("教学常见辅音连缀：")
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .child(row().gap(8.0).children(clusters)),
        )
}

fn phoneme_tile(s: &AppState, ui: &UiCtx, entry: &PhonemeEntry, w: f32, h: f32, scope: &str) -> El {
    let theme = ui.theme();
    let selected = s.practice.phonetics.selected_phoneme_id == entry.id;
    let status = s.practice.phonetics.status_of(&entry.id);
    let dim_non_priority = s.practice.phonetics.cn_priority_only && !entry.cn_priority;

    let bg = if selected {
        theme.primary.base
    } else if s.practice.phonetics.cn_priority_only && entry.cn_priority {
        theme.warning.bg
    } else {
        theme.color_bg_container
    };
    let border = if selected {
        theme.primary.base
    } else if s.practice.phonetics.cn_priority_only && entry.cn_priority {
        theme.warning.base
    } else {
        theme.color_border_secondary
    };
    let fg = if selected {
        rune::Color::WHITE
    } else if dim_non_priority {
        theme.color_text_tertiary
    } else {
        theme.color_text
    };
    let dot_color = match status {
        PhonemeMasteryStatus::Mastered => Some(if selected {
            rune::Color::WHITE
        } else {
            theme.success.base
        }),
        PhonemeMasteryStatus::Learning => Some(if selected {
            rune::Color::WHITE
        } else {
            theme.primary.base
        }),
        PhonemeMasteryStatus::Unseen if entry.cn_priority && !selected => Some(theme.warning.base),
        PhonemeMasteryStatus::Unseen => None,
    };

    let pid = entry.id.clone();
    let label = if entry.id == "ao_short" && scope != "cmat" {
        "ɑː/ɒ"
    } else {
        entry.ipa_us.trim_matches('/')
    };
    el().key(format!("ph-tile-{scope}-{}", entry.id))
        .w(w)
        .h(h)
        .radius(7.0)
        .fill(bg)
        .border(if selected { 1.5 } else { 1.0 }, border)
        .cursor(Cursor::Pointer)
        .center()
        .on_press(move |st: &mut AppState| st.select_and_play_phoneme(&pid))
        .child(
            text(label)
                .font(
                    TextStyle::new(
                        if w <= 30.0 {
                            12.0
                        } else if w <= 48.0 {
                            13.0
                        } else {
                            15.0
                        },
                        600.0,
                    )
                    .lh(16.0),
                )
                .color(fg),
        )
        .children(dot_color.map(|dc| {
            el().absolute(w - 9.0, 4.0)
                .w(5.0)
                .h(5.0)
                .radius(3.0)
                .fill(dc)
        }))
}

fn render_phoneme_detail_card(s: &AppState, ui: &UiCtx, entry: &PhonemeEntry) -> El {
    let theme = ui.theme();
    let status = s.practice.phonetics.status_of(&entry.id);
    let pid_play = entry.id.clone();
    let pid_contrast = entry.id.clone();

    let pair_btn = entry.pair_id.as_ref().and_then(|pair_id| {
        let mate = s.find_phoneme(pair_id)?;
        let mate_id = mate.id.clone();
        let label = format!(
            "对比{}音 {}",
            if mate.voiced { "浊" } else { "清" },
            mate.ipa_us
        );
        Some(
            Button::new(label)
                .key(format!("ph-jump-pair-{}", entry.id))
                .size(ComponentSize::Small)
                .on_press(move |st: &mut AppState| st.select_and_play_phoneme(&mate_id))
                .build(ui),
        )
    });

    let examples = entry.examples.iter().enumerate().map(|(i, ex)| {
        let word_play = ex.word.clone();
        soft_shadow(
            el().key(format!("ph-ex-{}-{i}", entry.id))
                .w_full()
                .radius(8.0)
                .fill(theme.color_bg_layout)
                .border(1.0, theme.color_border_secondary)
                .px(10.0)
                .py(5.0)
                .cursor(Cursor::Pointer)
                .on_press(move |st: &mut AppState| {
                    st.set_phonetics_rate(st.practice.phonetics.drill_rate);
                    st.speak_english(&word_play);
                })
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(8.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(&ex.word)
                                        .font(theme.font_strong())
                                        .color(theme.color_text),
                                )
                                .child(
                                    text(&ex.ipa)
                                        .font(theme.font_sm())
                                        .color(theme.primary.base),
                                )
                                .child(
                                    Tag::new(format!("拼写: {}", ex.highlight))
                                        .color(TagColor::Default)
                                        .build(ui),
                                ),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(&ex.zh)
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary),
                                )
                                .child(
                                    AntIcon::new(&icons::AUDIO)
                                        .size(13.0)
                                        .color(theme.primary.base)
                                        .build(ui),
                                ),
                        ),
                ),
            theme,
        )
    });

    let pid_status = entry.id.clone();
    let status_switch = Segmented::new(
        format!("ph-status-{}", entry.id),
        vec![
            SegmentedOption::new("unseen", "未学"),
            SegmentedOption::new("learning", "学习中"),
            SegmentedOption::new("mastered", "已掌握"),
        ],
        status.as_str(),
    )
    .on_change::<AppState>(move |st, val, _| {
        let next = match val {
            "mastered" => PhonemeMasteryStatus::Mastered,
            "learning" => PhonemeMasteryStatus::Learning,
            _ => PhonemeMasteryStatus::Unseen,
        };
        st.set_phoneme_mastery_status(&pid_status, next);
    })
    .build(ui);

    elevated_card_pad(
        Card::new().key("ph-detail-card").child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(8.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(&entry.ipa_us)
                                        .font(TextStyle::new(26.0, 700.0).lh(32.0))
                                        .color(theme.primary.base),
                                )
                                .children(entry.ipa_uk.as_ref().map(|uk| {
                                    Tag::new(format!("英 {uk}"))
                                        .color(TagColor::Default)
                                        .build(ui)
                                })),
                        )
                        .child(
                            Tag::new(if entry.voiced {
                                "声带振动 (浊)"
                            } else {
                                "声带不振 (清)"
                            })
                            .color(if entry.voiced {
                                TagColor::Error
                            } else {
                                TagColor::Default
                            })
                            .build(ui),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            Tag::new(entry.category.label_zh())
                                .color(TagColor::Processing)
                                .build(ui),
                        )
                        .child(
                            Tag::new(entry.articulation.lip_shape.label_zh())
                                .color(TagColor::Default)
                                .build(ui),
                        )
                        .children(
                            entry.cn_priority.then(|| {
                                Tag::new("中文高频难点").color(TagColor::Warning).build(ui)
                            }),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            Button::new("播放真人音素")
                                .key("ph-play-isolated-btn")
                                .primary()
                                .size(ComponentSize::Small)
                                .icon(&icons::AUDIO)
                                .on_press(move |st: &mut AppState| st.play_phoneme_only(&pid_play))
                                .build(ui),
                        )
                        .children(pair_btn),
                )
                .child(
                    row()
                        .w_full()
                        .center()
                        .child(vocal_tract_diagram(entry, false, ui)),
                )
                .child(
                    el().w_full()
                        .min_w(0.0)
                        .radius(8.0)
                        .fill(theme.primary.bg)
                        .border(1.0, theme.primary.border)
                        .px(10.0)
                        .py(8.0)
                        .child(
                            col()
                                .w_full()
                                .min_w(0.0)
                                .gap(4.0)
                                .child(
                                    text(format!("口型要领：{}", entry.mouth_tip_zh))
                                        .w_full()
                                        .font(theme.font_sm())
                                        .color(theme.color_text)
                                        .wrap(),
                                )
                                .child(
                                    text(format!("中文近音：{}", entry.cn_near_sound))
                                        .w_full()
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                ),
                        ),
                )
                .child(
                    el().w_full()
                        .min_w(0.0)
                        .radius(8.0)
                        .fill(theme.warning.bg)
                        .border(1.0, theme.warning.border)
                        .px(10.0)
                        .py(6.0)
                        .child(
                            text(format!("常见误区：{}", entry.cn_pitfall))
                                .w_full()
                                .font(theme.font_sm())
                                .color(theme.warning.text)
                                .wrap(),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(
                            text("示范例词（点击发音）")
                                .font(theme.font_strong())
                                .color(theme.color_text),
                        )
                        .children(examples),
                )
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(8.0)
                        .child(status_switch)
                        .child(
                            Button::new("练此音素辨音")
                                .key("ph-go-contrast-btn")
                                .size(ComponentSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    st.start_phoneme_contrast_from_chart(&pid_contrast)
                                })
                                .build(ui),
                        ),
                ),
        ),
        14.0,
        ui,
    )
}

// ─── Sub-view 2: Minimal-Pair Trainer ───────────────────────────────────────

fn render_minimal_pairs_view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let source_switch = Segmented::new(
        "ph-pair-source-switch",
        vec![
            SegmentedOption::new(MinimalPairSourceTab::CuratedPacks.key(), "8 组高频难点包"),
            SegmentedOption::new(MinimalPairSourceTab::CustomPair.key(), "任意双音素对比"),
            SegmentedOption::new(MinimalPairSourceTab::WeakReview.key(), "混淆错题巩固"),
        ],
        s.practice.phonetics.pair_source_tab.key(),
    )
    .on_change::<AppState>(|st, val, _| match val {
        "custom" => {
            st.practice.phonetics.pair_source_tab = MinimalPairSourceTab::CustomPair;
            let a = st.practice.phonetics.custom_phoneme_a.clone();
            let b = st.practice.phonetics.custom_phoneme_b.clone();
            st.start_custom_minimal_pairs(&a, &b);
        }
        "weak" => st.start_weak_confusion_review(),
        _ => st.practice.phonetics.pair_source_tab = MinimalPairSourceTab::CuratedPacks,
    })
    .build(ui);

    let selector_area = match s.practice.phonetics.pair_source_tab {
        MinimalPairSourceTab::CuratedPacks => render_pack_cards(s, ui),
        MinimalPairSourceTab::CustomPair => render_custom_pair_picker(s, ui),
        MinimalPairSourceTab::WeakReview => render_weak_confusion_summary(s, ui),
    };

    let drill_area = if let Some(ref notice) = s.practice.phonetics.custom_empty_notice {
        Alert::new(notice)
            .key("ph-custom-empty-alert")
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui)
    } else if let Some(sess) = s.practice.phonetics.session.as_ref() {
        render_active_minimal_pair_card(s, ui, sess)
    } else {
        elevated_card_pad(
            Card::new().child(
                Empty::new()
                    .simple(true)
                    .description("选择上方任意难点包，或切换「任意双音素对比」立即开始辨音训练")
                    .build(ui),
            ),
            24.0,
            ui,
        )
    };

    col()
        .w_full()
        .gap(16.0)
        .child(source_switch)
        .child(selector_area)
        .child(drill_area)
        .children((s.practice.phonetics.session.is_none() && !s.practice.phonetics.confusions.is_empty()).then(|| {
            text("提示：每次答题都会实时更新混淆统计，错得最多的音素对会自动置顶在「混淆错题巩固」。")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary)
        }))
}

fn render_pack_cards(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let weak_ids = s.practice.phonetics.latest_weak_packs();
    let active_pack_id = match s.practice.phonetics.session.as_ref().map(|ss| &ss.mode) {
        Some(MinimalPairQueueMode::CuratedPack(id)) => Some(id.as_str()),
        _ => None,
    };

    let cols = s.minimal_pair_packs().iter().map(|pack| {
        let is_weak = weak_ids.iter().any(|w| w == &pack.id);
        let is_active = active_pack_id == Some(pack.id.as_str());
        let pid = pack.id.clone();
        let card = soft_shadow(
            el().key(format!("ph-pack-{}", pack.id))
                .w_full()
                .radius(10.0)
                .fill(if is_active {
                    theme.primary.bg
                } else {
                    theme.color_bg_container
                })
                .border(
                    1.0,
                    if is_active {
                        theme.primary.base
                    } else if is_weak {
                        theme.warning.base
                    } else {
                        theme.color_border_secondary
                    },
                )
                .padding(14.0)
                .cursor(Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.start_minimal_pair_pack(&pid))
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(6.0)
                                .child(
                                    text(&pack.title)
                                        .font(theme.font_strong())
                                        .color(theme.color_text)
                                        .wrap(),
                                )
                                .children(is_weak.then(|| {
                                    Tag::new("建议巩固").color(TagColor::Warning).build(ui)
                                })),
                        )
                        .child(
                            text(&pack.subtitle)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            text(format!("{} 组精选词对 · 点击开练", pack.pairs.len()))
                                .font(theme.font_sm())
                                .color(theme.primary.base),
                        ),
                ),
            theme,
        );
        Col::new(6, card)
    });

    Row::new().gutter(12.0, 12.0).cols(cols).build(ui)
}

fn render_custom_pair_picker(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let opts: Vec<SelectOption> = s
        .phoneme_catalog()
        .iter()
        .map(|p| {
            SelectOption::new(
                p.id.clone(),
                format!("{} ({})", p.ipa_us, p.category.label_zh()),
            )
        })
        .collect();

    let sel_a = Select::new("ph-custom-a", opts.clone())
        .value(Some(s.practice.phonetics.custom_phoneme_a.as_str()))
        .width(200.0)
        .on_choose::<AppState>(|st, val, _| {
            let b = st.practice.phonetics.custom_phoneme_b.clone();
            st.start_custom_minimal_pairs(val, &b);
        })
        .build(ui);
    let sel_b = Select::new("ph-custom-b", opts)
        .value(Some(s.practice.phonetics.custom_phoneme_b.as_str()))
        .width(200.0)
        .on_choose::<AppState>(|st, val, _| {
            let a = st.practice.phonetics.custom_phoneme_a.clone();
            st.start_custom_minimal_pairs(&a, val);
        })
        .build(ui);

    elevated_card_pad(
        Card::new().key("ph-custom-picker").child(
            row()
                .w_full()
                .gap(14.0)
                .center_y()
                .child(
                    text("音素 A：")
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .child(el().w(200.0).child(sel_a))
                .child(
                    text("vs")
                        .font(theme.font_strong())
                        .color(theme.color_text_secondary),
                )
                .child(
                    text("音素 B：")
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .child(el().w(200.0).child(sel_b))
                .child(
                    Button::new("生成最小对立对")
                        .key("ph-gen-custom-btn")
                        .primary()
                        .on_press(|st: &mut AppState| {
                            let a = st.practice.phonetics.custom_phoneme_a.clone();
                            let b = st.practice.phonetics.custom_phoneme_b.clone();
                            st.start_custom_minimal_pairs(&a, &b);
                        })
                        .build(ui),
                ),
        ),
        16.0,
        ui,
    )
}

fn render_weak_confusion_summary(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let rows: Vec<_> = s
        .practice
        .phonetics
        .confusions
        .iter()
        .filter(|c| c.wrong > 0)
        .take(6)
        .map(|c| {
            let pa = c.phoneme_a.clone();
            let pb = c.phoneme_b.clone();
            let ia = s
                .find_phoneme(&pa)
                .map(|p| p.ipa_us.as_str())
                .unwrap_or(&pa);
            let ib = s
                .find_phoneme(&pb)
                .map(|p| p.ipa_us.as_str())
                .unwrap_or(&pb);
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
                            Tag::new(format!("{ia} ↔ {ib}"))
                                .color(TagColor::Error)
                                .build(ui),
                        )
                        .child(
                            text(format!(
                                "错 {} 次 / 共 {} 次 · 正确率 {}% · 连对 {}",
                                c.wrong,
                                c.attempts,
                                c.accuracy_pct(),
                                c.streak
                            ))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary),
                        ),
                )
                .child(
                    Button::new("专项强化")
                        .key(format!("ph-conf-btn-{}", c.pair_key))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| st.start_custom_minimal_pairs(&pa, &pb))
                        .build(ui),
                )
        })
        .collect();

    if rows.is_empty() {
        return el();
    }
    elevated_card_pad(
        Card::new().key("ph-confusion-card").child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    text("历史易混淆音素对")
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .children(rows),
        ),
        16.0,
        ui,
    )
}

fn render_active_minimal_pair_card(
    s: &AppState,
    ui: &UiCtx,
    sess: &english_core::MinimalPairSession,
) -> El {
    let theme = ui.theme();
    if sess.is_finished() {
        let acc = english_core::percent_ratio(sess.correct_total, sess.answered_total, 0);
        return elevated_card_pad(
            Card::new().key("ph-drill-done-card").child(
                ResultView::new(
                    ResultStatus::Success,
                    format!(
                        "本轮辨音完成！得分 {}/{}（{}%）",
                        sess.correct_total, sess.answered_total, acc
                    ),
                )
                .key("ph-drill-done")
                .sub_title("混淆统计与音素掌握度已自动保存。")
                .extra(
                    row()
                        .gap(10.0)
                        .child(
                            Button::new("再来一轮")
                                .key("ph-drill-restart")
                                .primary()
                                .on_press(|st: &mut AppState| {
                                    let kind = st.practice.phonetics.drill_kind;
                                    st.set_minimal_pair_drill_kind(kind);
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new("查看 48 音标总览")
                                .key("ph-drill-back-chart")
                                .on_press(|st: &mut AppState| {
                                    st.practice.phonetics.sub_tab = PhoneticsSubTab::Chart;
                                })
                                .build(ui),
                        ),
                )
                .build(ui),
            ),
            20.0,
            ui,
        );
    }

    let q = sess.current_question().expect("checked non-finished");
    let kind_switch = Segmented::new(
        "ph-drill-kind-switch",
        vec![
            SegmentedOption::new(MinimalPairDrillKind::AbChoice.key(), "听音选词 (A/B)"),
            SegmentedOption::new(MinimalPairDrillKind::SameDifferent.key(), "同异判断"),
        ],
        s.practice.phonetics.drill_kind.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        let k = if val == "same_diff" {
            MinimalPairDrillKind::SameDifferent
        } else {
            MinimalPairDrillKind::AbChoice
        };
        st.set_minimal_pair_drill_kind(k);
    })
    .build(ui);

    let rate_switch = Segmented::new(
        "ph-drill-rate-switch",
        vec![
            SegmentedOption::new("0.75", "0.75× 慢速"),
            SegmentedOption::new("1.0", "1.0× 常速"),
        ],
        if s.practice.phonetics.drill_rate < 0.9 {
            "0.75"
        } else {
            "1.0"
        },
    )
    .on_change::<AppState>(|st, val, _| {
        st.set_phonetics_rate(if val == "0.75" { 0.75 } else { 1.0 });
    })
    .build(ui);

    let pack_tip = q.pair.pack_id.as_deref().and_then(|pid| {
        s.minimal_pair_packs()
            .iter()
            .find(|pk| pk.id == pid)
            .map(|pk| (pk.why_confused_zh.as_str(), pk.articulation_tip_zh.as_str()))
    });

    let answered = sess.last_feedback.as_ref();
    let (label_0, label_1) = match q.drill_kind {
        MinimalPairDrillKind::AbChoice => (
            format!("1. {}   （{}）", q.pair.word_a, q.pair.zh_a),
            format!("2. {}   （{}）", q.pair.word_b, q.pair.zh_b),
        ),
        MinimalPairDrillKind::SameDifferent => (
            "1. 两个词读音相同 (Same)".to_owned(),
            "2. 两个词读音不同 (Different)".to_owned(),
        ),
    };

    let choice_btn = |idx: usize, label: String| {
        let mut btn = Button::new(label)
            .key(format!("ph-choice-btn-{idx}"))
            .size(ComponentSize::Large)
            .block(true)
            .disabled(answered.is_some())
            .on_press(move |st: &mut AppState| st.submit_minimal_pair_choice(idx));
        if let Some(fb) = answered {
            if idx == q.correct_choice {
                btn = btn.primary();
            } else if idx == fb.chosen_choice && !fb.correct {
                btn = btn.danger(true);
            }
        }
        btn.build(ui)
    };

    let feedback_section = answered.map(|fb| {
        let pa = s.find_phoneme(&q.pair.phoneme_a);
        let pb = s.find_phoneme(&q.pair.phoneme_b);
        let banner = Alert::new(if fb.correct {
            format!(
                "回答正确！{} {}  vs  {} {}",
                q.pair.word_a,
                q.pair.ipa_a.as_deref().unwrap_or(""),
                q.pair.word_b,
                q.pair.ipa_b.as_deref().unwrap_or("")
            )
        } else {
            format!(
                "听混啦！正确答案是第 {} 项 · {} {}  vs  {} {}",
                q.correct_choice + 1,
                q.pair.word_a,
                q.pair.ipa_a.as_deref().unwrap_or(""),
                q.pair.word_b,
                q.pair.ipa_b.as_deref().unwrap_or("")
            )
        })
        .key("ph-feedback-alert")
        .alert_type(if fb.correct {
            AlertType::Success
        } else {
            AlertType::Error
        })
        .show_icon(true)
        .build(ui);

        let contrast_diagrams = (!fb.correct)
            .then(|| {
                let (Some(ea), Some(eb)) = (pa, pb) else {
                    return None;
                };
                Some(
                    el().w_full()
                        .radius(10.0)
                        .fill(theme.color_bg_layout)
                        .border(1.0, theme.color_border_secondary)
                        .padding(14.0)
                        .child(
                            col()
                                .w_full()
                                .gap(10.0)
                                .child(
                                    text("混淆双音素口型并排对比")
                                        .font(theme.font_strong())
                                        .color(theme.color_text),
                                )
                                .child(
                                    Row::new()
                                        .gutter(14.0, 14.0)
                                        .cols(vec![
                                            Col::new(
                                                12,
                                                compact_phoneme_compare(ea, &q.pair.word_a, ui),
                                            ),
                                            Col::new(
                                                12,
                                                compact_phoneme_compare(eb, &q.pair.word_b, ui),
                                            ),
                                        ])
                                        .build(ui),
                                )
                                .children(pack_tip.map(|(_, tip)| {
                                    text(format!("辨别要点：{tip}"))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap()
                                })),
                        ),
                )
            })
            .flatten();

        col()
            .w_full()
            .gap(12.0)
            .child(banner)
            .children(contrast_diagrams)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(10.0)
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                Button::new(format!("听 {}", q.pair.word_a))
                                    .key("ph-replay-a")
                                    .size(ComponentSize::Small)
                                    .icon(&icons::AUDIO)
                                    .on_press(|st: &mut AppState| {
                                        st.replay_minimal_pair_word(false)
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new(format!("听 {}", q.pair.word_b))
                                    .key("ph-replay-b")
                                    .size(ComponentSize::Small)
                                    .icon(&icons::AUDIO)
                                    .on_press(|st: &mut AppState| st.replay_minimal_pair_word(true))
                                    .build(ui),
                            )
                            .child(
                                Button::new("连听对比 (R)")
                                    .key("ph-replay-both")
                                    .size(ComponentSize::Small)
                                    .on_press(|st: &mut AppState| st.replay_minimal_pair_both())
                                    .build(ui),
                            ),
                    )
                    .child(
                        Button::new("下一题 (Enter)")
                            .key("ph-next-btn")
                            .primary()
                            .on_press(|st: &mut AppState| st.next_minimal_pair_question())
                            .build(ui),
                    ),
            )
    });

    let progress_pct =
        ((sess.current_index() + 1) as f32 / sess.total_questions().max(1) as f32) * 100.0;

    elevated_card_pad(
        Card::new().key("ph-active-drill-card").child(
            col()
                .w_full()
                .gap(16.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(
                                    Tag::new(format!(
                                        "第 {} / {} 题",
                                        sess.current_index() + 1,
                                        sess.total_questions()
                                    ))
                                    .color(TagColor::Processing)
                                    .build(ui),
                                )
                                .child(
                                    Progress::new(progress_pct)
                                        .line_size(140.0, 6.0)
                                        .show_info(false)
                                        .build(ui),
                                ),
                        )
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(kind_switch)
                                .child(rate_switch),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(14.0)
                        .center_y()
                        .child(
                            Button::new(if q.drill_kind == MinimalPairDrillKind::AbChoice {
                                "播放题目单词 (Space)"
                            } else {
                                "连续播放两词 (Space)"
                            })
                            .key("ph-play-prompt-btn")
                            .primary()
                            .size(ComponentSize::Large)
                            .icon(&icons::PLAY_CIRCLE)
                            .on_press(|st: &mut AppState| st.play_current_minimal_pair_prompt())
                            .build(ui),
                        )
                        .child(
                            text(if q.drill_kind == MinimalPairDrillKind::AbChoice {
                                "听到的单词是哪一个？"
                            } else {
                                "连续听到的两个词读音相同还是不同？"
                            })
                            .font(theme.font_lg_strong())
                            .color(theme.color_text),
                        ),
                )
                .child(
                    Row::new()
                        .gutter(12.0, 12.0)
                        .cols(vec![
                            Col::new(12, choice_btn(0, label_0)),
                            Col::new(12, choice_btn(1, label_1)),
                        ])
                        .build(ui),
                )
                .children(feedback_section),
        ),
        22.0,
        ui,
    )
}

fn compact_phoneme_compare(entry: &PhonemeEntry, sample_word: &str, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let pid = entry.id.clone();
    col()
        .w_full()
        .gap(6.0)
        .center()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(&entry.ipa_us)
                        .font(TextStyle::new(20.0, 700.0).lh(24.0))
                        .color(theme.primary.base),
                )
                .child(
                    text(sample_word)
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .child(
                    Button::new("听音素")
                        .key(format!("ph-cmp-play-{}", entry.id))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| st.play_phoneme_only(&pid))
                        .build(ui),
                ),
        )
        .child(vocal_tract_diagram(entry, true, ui))
        .child(
            text(&entry.mouth_tip_zh)
                .w_full()
                .font(theme.font_sm())
                .color(theme.color_text_secondary)
                .wrap(),
        )
}

// ─── Sub-view 3: Quick Pronunciation Diagnostic ─────────────────────────────

fn render_diagnostic_view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    if let Some(ref sum) = s.practice.phonetics.diagnostic_summary {
        let acc = english_core::percent_ratio(sum.correct_count, sum.total_questions, 0);
        let weak_cards: Vec<_> = sum
            .weak_pack_ids
            .iter()
            .filter_map(|wid| s.minimal_pair_packs().iter().find(|p| &p.id == wid))
            .map(|pk: &MinimalPairPack| {
                let pid = pk.id.clone();
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text(&pk.title)
                                    .font(theme.font_strong())
                                    .color(theme.color_text),
                            )
                            .child(
                                text(&pk.subtitle)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary),
                            ),
                    )
                    .child(
                        Button::new("立即专项训练")
                            .key(format!("ph-diag-go-{}", pk.id))
                            .primary()
                            .size(ComponentSize::Small)
                            .on_press(move |st: &mut AppState| st.start_minimal_pair_pack(&pid))
                            .build(ui),
                    )
            })
            .collect();

        return elevated_card_pad(
            Card::new().key("ph-diag-result-card").child(
                col()
                    .w_full()
                    .gap(16.0)
                    .child(
                        ResultView::new(
                            if weak_cards.is_empty() {
                                ResultStatus::Success
                            } else {
                                ResultStatus::Info
                            },
                            format!(
                                "诊断完成：答对 {}/{} 题（正确率 {}%）",
                                sum.correct_count, sum.total_questions, acc
                            ),
                        )
                        .sub_title(if weak_cards.is_empty() {
                            "你的基础辨音非常扎实！可以自由探索任意难点包或直接进入单词与引导课。"
                        } else {
                            "已自动标出需要优先突破的难点对比包，建议按顺序刷完。"
                        })
                        .build(ui),
                    )
                    .children((!weak_cards.is_empty()).then(|| {
                        col()
                            .w_full()
                            .gap(10.0)
                            .child(
                                text("推荐优先训练")
                                    .font(theme.font_strong())
                                    .color(theme.color_text),
                            )
                            .children(weak_cards)
                    }))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                Button::new("再测一次")
                                    .key("ph-diag-retest")
                                    .on_press(|st: &mut AppState| {
                                        st.start_phonetics_diagnostic(
                                            st.practice.phonetics.diagnostic_full_mode,
                                        )
                                    })
                                    .build(ui),
                            )
                            .child(
                                row()
                                    .gap(8.0)
                                    .child(
                                        Button::new("进入 48 音标总览")
                                            .key("ph-diag-to-chart")
                                            .on_press(|st: &mut AppState| {
                                                st.practice.phonetics.sub_tab =
                                                    PhoneticsSubTab::Chart;
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new("标记音标入门完成")
                                            .key("ph-diag-finish-onboard")
                                            .primary()
                                            .on_press(|st: &mut AppState| {
                                                st.mark_phonetics_onboarding_done(true)
                                            })
                                            .build(ui),
                                    ),
                            ),
                    ),
            ),
            24.0,
            ui,
        );
    }

    if let Some(engine) = s.practice.phonetics.diagnostic_engine.as_ref()
        && let Some(q) = engine.current_question()
    {
        let idx = engine.current_index() + 1;
        let total = engine.total_questions().max(1);
        return elevated_card_pad(
            Card::new().key("ph-diag-q-card").child(
                col()
                    .w_full()
                    .gap(18.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        Tag::new(format!("第 {idx} / {total} 题"))
                                            .color(TagColor::Processing)
                                            .build(ui),
                                    )
                                    .child(
                                        Tag::new(&q.pack_title).color(TagColor::Default).build(ui),
                                    ),
                            )
                            .child(
                                Progress::new((idx as f32 / total as f32) * 100.0)
                                    .line_size(140.0, 6.0)
                                    .show_info(false)
                                    .build(ui),
                            ),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .center_y()
                            .child(
                                Button::new("播放本题发音 (Space)")
                                    .key("ph-diag-play-btn")
                                    .primary()
                                    .size(ComponentSize::Large)
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(|st: &mut AppState| {
                                        st.play_current_diagnostic_prompt()
                                    })
                                    .build(ui),
                            )
                            .child(
                                Segmented::new(
                                    "ph-diag-rate",
                                    vec![
                                        SegmentedOption::new("0.75", "0.75×"),
                                        SegmentedOption::new("1.0", "1.0×"),
                                    ],
                                    if s.practice.phonetics.drill_rate < 0.9 {
                                        "0.75"
                                    } else {
                                        "1.0"
                                    },
                                )
                                .on_change::<AppState>(|st, val, _| {
                                    st.set_phonetics_rate(if val == "0.75" { 0.75 } else { 1.0 });
                                })
                                .build(ui),
                            ),
                    )
                    .child(
                        text("你听到的是下面哪一个单词？")
                            .font(theme.font_lg_strong())
                            .color(theme.color_text),
                    )
                    .child(
                        Row::new()
                            .gutter(12.0, 12.0)
                            .cols(vec![
                                Col::new(
                                    12,
                                    Button::new(format!(
                                        "1. {}   （{}）",
                                        q.pair.word_a, q.pair.zh_a
                                    ))
                                    .key("ph-diag-opt-0")
                                    .size(ComponentSize::Large)
                                    .block(true)
                                    .on_press(|st: &mut AppState| st.submit_diagnostic_choice(0))
                                    .build(ui),
                                ),
                                Col::new(
                                    12,
                                    Button::new(format!(
                                        "2. {}   （{}）",
                                        q.pair.word_b, q.pair.zh_b
                                    ))
                                    .key("ph-diag-opt-1")
                                    .size(ComponentSize::Large)
                                    .block(true)
                                    .on_press(|st: &mut AppState| st.submit_diagnostic_choice(1))
                                    .build(ui),
                                ),
                            ])
                            .build(ui),
                    ),
            ),
            24.0,
            ui,
        );
    }

    let latest_banner = s.practice.phonetics.diagnostics.first().map(|last| {
        let pct = if last.total_questions <= 0 {
            0
        } else {
            (last.correct_count * 100) / last.total_questions
        };
        Alert::new(format!(
            "上次诊断：答对 {}/{}（{}%）· 发现 {} 组待巩固难点包",
            last.correct_count,
            last.total_questions,
            pct,
            last.weak_packs.len()
        ))
        .alert_type(AlertType::Info)
        .show_icon(true)
        .build(ui)
    });

    elevated_card_pad(
        Card::new().key("ph-diag-start-card").child(
            col()
                .w_full()
                .gap(16.0)
                .child(Title::new("测出你最容易听混的英语发音", 3).build(ui))
                .child(
                    Paragraph::new(
                        "纯离线听音辨别中国学习者最高频的易混淆音素（/θ/-/s/、/v/-/w/、/l/-/n/-/r/、/ɪ/-/iː/、/æ/-/e/ 等），测完立刻推送专属训练包。",
                    )
                    .secondary()
                    .build(ui),
                )
                .children(latest_banner)
                .child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(
                            Button::new("开始 5 题快速诊断（约 30 秒）")
                                .key("ph-start-diag-quick")
                                .primary()
                                .size(ComponentSize::Large)
                                .on_press(|st: &mut AppState| st.start_phonetics_diagnostic(false))
                                .build(ui),
                        )
                        .child(
                            Button::new("8 题全量诊断（覆盖全部难点包）")
                                .key("ph-start-diag-full")
                                .size(ComponentSize::Large)
                                .on_press(|st: &mut AppState| st.start_phonetics_diagnostic(true))
                                .build(ui),
                        ),
                ),
        ),
        24.0,
        ui,
    )
}

// ─── Sub-view 4: Shadowing & Intonation Workbench ───────────────────────────

fn render_shadowing_view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let sh = &s.practice.shadowing;
    let is_recording = sh.phase == ShadowingPhase::Recording;
    let has_ref_file = sh
        .ref_audio_path
        .as_deref()
        .is_some_and(std::path::Path::is_file);
    let has_user_wav = sh.last_user_audio_path.is_some();

    let mut source_opts: Vec<SelectOption> = Vec::new();
    for u in s.curriculum.curriculum_units.iter().take(6) {
        for (li, line) in u.payload.lines.iter().take(2).enumerate() {
            source_opts.push(SelectOption::new(
                format!("unit|{}|{li}", u.id),
                format!("[微课] {}", short_label(&line.text, 44)),
            ));
        }
    }
    for mat in &s.practice.materials {
        if let Some(segs) = s.practice.segments_by_material.get(&mat.id) {
            for seg in segs.iter().take(3) {
                source_opts.push(SelectOption::new(
                    format!("seg|{}|{}", mat.id, seg.id),
                    format!("[精听] {}", short_label(&seg.text, 44)),
                ));
            }
        }
    }
    for sc in s.roleplay.scenarios.iter().take(4) {
        source_opts.push(SelectOption::new(
            format!("rp|{}", sc.id),
            format!("[口语] {}", short_label(&sc.starter_line, 44)),
        ));
    }
    for m in s.mistakes.items.iter().filter(|m| !m.resolved).take(5) {
        source_opts.push(SelectOption::new(
            format!("mis|{}", m.id),
            format!("[错题] {}", short_label(&m.corrected, 44)),
        ));
    }

    let source_card = elevated_card_pad(
        Card::new()
            .key("sh-source-card")
            .title("跟读目标句")
            .extra(
                Tag::new(sh.source_kind.label_zh())
                    .color(TagColor::Processing)
                    .build(ui),
            )
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .child(
                        Flex::new()
                            .wrap(true)
                            .align(FlexAlign::Center)
                            .gap(FlexGap::Px(10.0))
                            .child(
                                Select::new("sh-source-select", source_opts)
                                    .placeholder("从微课 / 听力片段 / 情景 / 错题中选取")
                                    .width(300.0)
                                    .on_choose::<AppState>(|st, v, _| {
                                        let parts: Vec<&str> = v.split('|').collect();
                                        match parts.as_slice() {
                                            ["unit", uid, li_s] => {
                                                if let Ok(li) = li_s.parse::<usize>()
                                                    && let Some(u) = st
                                                        .curriculum.curriculum_units
                                                        .iter()
                                                        .find(|x| x.id == *uid)
                                                    && let Some(line) = u.payload.lines.get(li)
                                                {
                                                    st.set_shadowing_target(
                                                        english_core::ShadowingSourceKind::Unit,
                                                        line.text.clone(),
                                                        Some(line.translation.clone()),
                                                        None,
                                                        None,
                                                    );
                                                }
                                            }
                                            ["seg", mid_s, sid_s] => {
                                                if let (Ok(mid), Ok(sid)) = (
                                                    uuid::Uuid::parse_str(mid_s),
                                                    uuid::Uuid::parse_str(sid_s),
                                                ) && let Some(mat) =
                                                    st.practice.materials.iter().find(|m| m.id == mid)
                                                    && let Some(seg) = st
                                                        .practice.segments_by_material
                                                        .get(&mid)
                                                        .and_then(|segs| {
                                                            segs.iter().find(|x| x.id == sid)
                                                        })
                                                {
                                                    st.set_shadowing_target(
                                                        english_core::ShadowingSourceKind::Listening,
                                                        seg.text.clone(),
                                                        seg.translation.clone(),
                                                        mat.audio_path
                                                            .clone()
                                                            .map(std::path::PathBuf::from),
                                                        Some((
                                                            seg.start_ms.max(0) as u64,
                                                            seg.end_ms.max(0) as u64,
                                                        )),
                                                    );
                                                }
                                            }
                                            ["rp", sc_id] => {
                                                if let Some(sc) = st
                                                    .roleplay
                                                    .scenarios
                                                    .iter()
                                                    .find(|x| x.id == *sc_id)
                                                {
                                                    st.set_shadowing_target(
                                                        english_core::ShadowingSourceKind::Roleplay,
                                                        sc.starter_line.clone(),
                                                        Some(sc.starter_translation.clone()),
                                                        None,
                                                        None,
                                                    );
                                                }
                                            }
                                            ["mis", mid_s] => {
                                                if let Ok(mid) = uuid::Uuid::parse_str(mid_s)
                                                    && let Some(m) =
                                                        st.mistakes.items.iter().find(|x| x.id == mid)
                                                {
                                                    st.set_shadowing_target(
                                                        english_core::ShadowingSourceKind::Mistake,
                                                        m.corrected.clone(),
                                                        None,
                                                        None,
                                                        None,
                                                    );
                                                }
                                            }
                                            _ => {}
                                        }
                                    })
                                    .build(ui),
                            )
                            .child(
                                Input::new("sh-custom-input", &sh.custom_text_edit)
                                    .placeholder("或输入任意英文句子...")
                                    .width(280.0)
                                    .on_edit(|st: &mut AppState| &mut st.practice.shadowing.custom_text_edit)
                                    .on_submit(|st: &mut AppState, _| {
                                        let txt = st.practice.shadowing.custom_text_edit.text.clone();
                                        st.set_shadowing_target(
                                            english_core::ShadowingSourceKind::Custom,
                                            txt,
                                            None,
                                            None,
                                            None,
                                        );
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("设为跟读句")
                                    .key("sh-apply-custom-btn")
                                    .on_press(|st: &mut AppState| {
                                        let txt = st.practice.shadowing.custom_text_edit.text.clone();
                                        st.set_shadowing_target(
                                            english_core::ShadowingSourceKind::Custom,
                                            txt,
                                            None,
                                            None,
                                            None,
                                        );
                                    })
                                    .build(ui),
                            )
                            .build(ui),
                    )
                    .child(
                        el().w_full()
                            .radius(12.0)
                            .fill(theme.color_fill_quaternary)
                            .padding(18.0)
                            .child(
                                col()
                                    .w_full()
                                    .min_w(0.0)
                                    .gap(10.0)
                                    .child(
                                        text(if sh.target_text.is_empty() {
                                            "请先选择或输入一句英文"
                                        } else {
                                            sh.target_text.as_str()
                                        })
                                        .font(TextStyle::new(20.0, 600.0).lh(30.0))
                                        .color(theme.color_text)
                                        .w_full()
                                        .wrap(),
                                    )
                                    .children(sh.target_translation.as_deref().map(|tr| {
                                        text(tr)
                                            .font(theme.font_base())
                                            .color(theme.color_text_secondary)
                                            .w_full()
                                            .wrap()
                                    }))
                                    .children(sh.intonation_guide.as_ref().map(|guide| {
                                        let word_chips = guide.words.iter().map(|wd| {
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
                                                    .children(word_chips)
                                                    .build(ui),
                                            )
                                            .child(
                                                text(&guide.tip_zh)
                                                    .font(theme.font_sm())
                                                    .color(theme.color_text_secondary)
                                                    .w_full()
                                                    .wrap(),
                                            )
                                    })),
                            ),
                    )
                    .child(
                        Flex::new()
                            .wrap(true)
                            .align(FlexAlign::Center)
                            .gap(FlexGap::Px(10.0))
                            .child(
                                Segmented::new(
                                    "sh-rate-select",
                                    vec![
                                        SegmentedOption::new("0.75", "0.75×"),
                                        SegmentedOption::new("0.85", "0.85×"),
                                        SegmentedOption::new("1.00", "1.0×"),
                                    ],
                                    if sh.rate <= 0.8 {
                                        "0.75"
                                    } else if sh.rate < 0.95 {
                                        "0.85"
                                    } else {
                                        "1.00"
                                    },
                                )
                                .on_change::<AppState>(|st, v, _| {
                                    st.practice.shadowing.rate = match v {
                                        "0.75" => 0.75,
                                        "0.85" => 0.85,
                                        _ => 1.0,
                                    };
                                })
                                .build(ui),
                            )
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(Text::new("影子跟读").secondary().build(ui))
                                    .child(
                                        Switch::new("sh-shadow-mode", sh.shadow_mode_enabled)
                                            .on_change(|st: &mut AppState| {
                                                st.practice.shadowing.shadow_mode_enabled =
                                                    !st.practice.shadowing.shadow_mode_enabled;
                                            })
                                            .build(ui),
                                    ),
                            )
                            .children(sh.shadow_mode_enabled.then(|| {
                                Select::new(
                                    "sh-trigger-mode",
                                    vec![
                                        SelectOption::new(
                                            ShadowingTriggerMode::AfterRef.key(),
                                            ShadowingTriggerMode::AfterRef.label_zh(),
                                        ),
                                        SelectOption::new(
                                            ShadowingTriggerMode::Overlap.key(),
                                            ShadowingTriggerMode::Overlap.label_zh(),
                                        ),
                                    ],
                                )
                                .value(Some(sh.shadow_trigger_mode.key()))
                                .width(156.0)
                                .on_choose::<AppState>(|st, v, _| {
                                    st.practice.shadowing.shadow_trigger_mode = if v == "overlap" {
                                        ShadowingTriggerMode::Overlap
                                    } else {
                                        ShadowingTriggerMode::AfterRef
                                    };
                                })
                                .build(ui)
                            }))
                            .build(ui),
                    )
                    .child(render_microphone_selector(s, ui, "sh", !is_recording))
                    .child(
                        Flex::new()
                            .wrap(true)
                            .align(FlexAlign::Center)
                            .gap(FlexGap::Px(10.0))
                            .child(
                                Button::new("播放示范 (Space)")
                                    .key("sh-play-ref-btn")
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(|st: &mut AppState| st.shadowing_play_reference())
                                    .build(ui),
                            )
                            .child(
                                Button::new(if is_recording && s.recorder_starting {
                                    "启动麦克风中...".to_owned()
                                } else if is_recording {
                                    format!(
                                        "停止录音 ({})",
                                        format_mm_ss(sh.recording_elapsed_ms)
                                    )
                                } else {
                                    "开始录音 (R)".to_owned()
                                })
                                .key("sh-record-btn")
                                .primary()
                                .danger(is_recording)
                                .icon(&icons::AUDIO)
                                .on_press(|st: &mut AppState| {
                                    if st.practice.shadowing.phase == ShadowingPhase::Recording {
                                        if let Err(e) = st.shadowing_stop_recording() {
                                            st.messages.warning(e);
                                        }
                                    } else if let Err(e) = st.shadowing_start_recording() {
                                        st.messages.warning(e);
                                    }
                                })
                                .build(ui),
                            )
                            .child(
                                Button::new("回放录音")
                                    .key("sh-replay-user-btn")
                                    .disabled(!has_user_wav || is_recording)
                                    .on_press(|st: &mut AppState| st.shadowing_replay_user())
                                    .build(ui),
                            )
                            .child(
                                Button::new("A/B 对比播放 (B)")
                                    .key("sh-ab-compare-btn")
                                    .disabled(!has_user_wav || is_recording)
                                    .on_press(|st: &mut AppState| st.shadowing_start_ab_compare())
                                    .build(ui),
                            )
                            .build(ui),
                    )
                    .children(is_recording.then(|| {
                        render_recording_level_meter(ui, s.recording_level, sh.recording_elapsed_ms)
                    }))
                    .children(match sh.phase {
                        ShadowingPhase::WaitingRefEndForShadow => Some(
                            Alert::new("影子跟读已开启：示范播放结束后将自动延迟 0.5 秒开始录音")
                                .key("sh-wait-ref")
                                .alert_type(AlertType::Info)
                                .show_icon(true)
                                .build(ui),
                        ),
                        ShadowingPhase::WaitingShadowDelay { .. } => Some(
                            Alert::new("0.5 秒准备中，马上自动开始录音...")
                                .key("sh-wait-delay")
                                .alert_type(AlertType::Warning)
                                .show_icon(true)
                                .build(ui),
                        ),
                        ShadowingPhase::PlayingRefForAb
                        | ShadowingPhase::AbGap { .. }
                        | ShadowingPhase::PlayingUserForAb => Some(
                            Alert::new("正在进行 A/B 交替对比回放（示范 → 350 ms 间隔 → 你的录音）")
                                .key("sh-ab-active")
                                .alert_type(AlertType::Info)
                                .show_icon(true)
                                .build(ui),
                        ),
                        _ => None,
                    }),
            ),
        20.0,
        ui,
    );

    let mode_tag = if has_ref_file {
        Tag::new("真实参考音频对比")
            .color(TagColor::Success)
            .build(ui)
    } else {
        Tag::new("本地 TTS · CMUdict 语调引导")
            .color(TagColor::Processing)
            .build(ui)
    };

    let stats_row = (sh.user_analysis.is_some() || sh.comparison.is_some()).then(|| {
        let mut items = row().gap(10.0).center_y();
        if let Some(cmp) = sh.comparison.as_ref() {
            if let Some(score) = cmp.score {
                items = items.child(
                    Tag::new(format!("语调相似度 {score} / 100"))
                        .color(if score >= 80 {
                            TagColor::Success
                        } else if score >= 60 {
                            TagColor::Processing
                        } else {
                            TagColor::Warning
                        })
                        .build(ui),
                );
            }
            if let Some(ref_a) = sh.ref_analysis.as_ref()
                && let Some(usr_a) = sh.user_analysis.as_ref()
            {
                items = items.child(
                    text(format!(
                        "示范 {:.1}s · 你的 {:.1}s（比值 {:.2}×）",
                        ref_a.duration_ms as f32 / 1000.0,
                        usr_a.duration_ms as f32 / 1000.0,
                        cmp.duration_ratio
                    ))
                    .font(theme.font_sm())
                    .color(theme.color_text_secondary),
                );
            }
        } else if let Some(usr_a) = sh.user_analysis.as_ref() {
            items = items.child(
                text(format!(
                    "录音时长 {:.1}s · 有效发声占比 {:.0}%{}",
                    usr_a.duration_ms as f32 / 1000.0,
                    usr_a.voiced_ratio * 100.0,
                    usr_a
                        .median_f0_hz
                        .map(|hz| format!(" · 中位音高 {:.0} Hz", hz))
                        .unwrap_or_default()
                ))
                .font(theme.font_sm())
                .color(theme.color_text_secondary),
            );
        }
        col()
            .w_full()
            .gap(6.0)
            .child(items)
            .children(sh.comparison.as_ref().map(|c| {
                text(&c.hint_zh)
                    .font(theme.font_sm())
                    .color(theme.color_text)
                    .w_full()
                    .wrap()
            }))
    });

    let acoustic_card = elevated_card_pad(
        Card::new()
            .key("sh-acoustic-card")
            .title("波形包络与 YIN 音高曲线对比")
            .extra(mode_tag)
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .children(sh.analysis_loading.then(|| {
                        Spin::new().spinning(true).tip("正在离线提取波形与音高曲线...").build(ui)
                    }))
                    .children(sh.ref_notice.as_deref().map(|n| {
                        Alert::new(n).alert_type(AlertType::Info).show_icon(true).build(ui)
                    }))
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(Text::new("双轨波形包络（上：参考音频 / 下：你的录音）").secondary().build(ui))
                            .child(dual_waveform_canvas_shared(
                                Arc::clone(&sh.ref_waveform_cache),
                                Arc::clone(&sh.user_waveform_cache),
                                ui,
                            )),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(
                                Text::new(if sh.ref_analysis.is_some() {
                                    "半音归一化音高曲线（蓝：示范 · 主色：你的语调，-8st ~ +8st）"
                                } else {
                                    "半音归一化音高曲线（柱状：CMUdict 重音参考 · 折线：你的真实语调）"
                                })
                                .secondary()
                                .build(ui),
                            )
                            .child(pitch_contour_canvas_shared(
                                Arc::clone(&sh.ref_pitch_plot_cache),
                                Arc::clone(&sh.user_pitch_plot_cache),
                                sh.intonation_guide.as_ref(),
                                ui,
                            )),
                    )
                    .children(stats_row),
            ),
        20.0,
        ui,
    );

    let asr_card = match &sh.asr_status {
        ShadowingAsrStatus::Idle => None,
        ShadowingAsrStatus::OfflineSelfCheck => Some(elevated_card_pad(
            Card::new()
                .key("sh-asr-offline")
                .title("单词级反馈（离线自检模式）")
                .child(
                    Alert::new(
                        "当前未配置本地 whisper.cpp 或远端 Whisper API，已保持离线声学自检体验（波形 + YIN 音高曲线与 A/B 回放可正常使用）。如需逐词标红/标绿与难点音素定位，可在「成长与设置」中配置 ASR。",
                    )
                    .alert_type(AlertType::Info)
                    .show_icon(true)
                    .build(ui),
                ),
            16.0,
            ui,
        )),
        ShadowingAsrStatus::Loading => Some(elevated_card_pad(
            Card::new()
                .key("sh-asr-loading")
                .title("单词级转写反馈")
                .child(
                    col()
                        .gap(10.0)
                        .child(Spin::new().spinning(true).tip("正在使用 Whisper 转写跟读录音...").build(ui))
                        .child(
                            Button::new("取消转写")
                                .key("sh-asr-cancel-btn")
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.cancel_shadowing_transcription())
                                .build(ui),
                        ),
                ),
            16.0,
            ui,
        )),
        ShadowingAsrStatus::Error(msg) => Some(elevated_card_pad(
            Card::new()
                .key("sh-asr-error")
                .title("单词级转写反馈")
                .child(Alert::new(msg).alert_type(AlertType::Warning).show_icon(true).build(ui)),
            16.0,
            ui,
        )),
        ShadowingAsrStatus::Ready {
            transcript,
            diff,
            weak_phonemes,
        } => {
            let has_missed = !diff.missing_words.is_empty();
            let weak_row = (!weak_phonemes.is_empty()).then(|| {
                let chips = weak_phonemes.iter().map(|h| {
                    let hint = h.clone();
                    Button::new(format!("练 {}（{}）", h.ipa, h.example_words.join("/")))
                        .key(format!("sh-weak-{}", h.phoneme_id))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.shadowing_open_weak_phoneme_drill(&hint);
                        })
                        .build(ui)
                });
                col()
                    .w_full()
                    .gap(6.0)
                    .child(Text::new("漏读词关联的高频难点音素（点击直达专项）：").secondary().build(ui))
                    .child(
                        Flex::new()
                            .wrap(true)
                            .gap(FlexGap::Px(8.0))
                            .children(chips)
                            .build(ui),
                    )
            });

            let mut card = Card::new()
                .key("sh-asr-ready")
                .title("Whisper 单词级反馈");
            if has_missed {
                card = card.extra(
                    Button::new("保存漏读词到错题本")
                        .key("sh-save-missed-btn")
                        .size(ComponentSize::Small)
                        .primary()
                        .on_press(|st: &mut AppState| {
                            st.shadowing_save_missed_words_to_mistakes();
                        })
                        .build(ui),
                );
            }
            Some(elevated_card_pad(
                card.child(
                        col()
                            .w_full()
                            .gap(10.0)
                            .child(if diff.passed {
                                Alert::new(format!("逐词匹配完美！识别文本：{transcript}"))
                                    .alert_type(AlertType::Success)
                                    .show_icon(true)
                                    .build(ui)
                            } else {
                                render_wavy_diff_panel(
                                    ui,
                                    transcript,
                                    &sh.target_text,
                                    diff,
                                    Some("红波浪线为误读/多余词，绿色加粗为漏读词"),
                                    None,
                                )
                            })
                            .children(weak_row),
                    ),
                16.0,
                ui,
            ))
        }
    };

    let history_card = (!sh.recent_attempts.is_empty()).then(|| {
        elevated_card_pad(
            Card::new()
                .key("sh-history-card")
                .title(format!("最近跟读记录（{} 条）", sh.recent_attempts.len()))
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .children(sh.recent_attempts.iter().take(5).map(|att| {
                            let p = att.user_audio_path.clone();
                            let aid_copy = att.id;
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
                                            text(short_label(&att.target_text, 64))
                                                .font(theme.font_base())
                                                .color(theme.color_text)
                                                .wrap(),
                                        )
                                        .child(
                                            text(format!(
                                                "{} · {}",
                                                att.source_kind.label_zh(),
                                                att.contour_score
                                                    .map(|sc| format!("语调相似度 {sc}/100"))
                                                    .unwrap_or_else(|| "离线波形自检".to_owned())
                                            ))
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary),
                                        ),
                                )
                                .child(
                                    row()
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            Button::new("回放")
                                                .key(format!("sh-hist-play-{}", att.id))
                                                .size(ComponentSize::Small)
                                                .on_press(move |st: &mut AppState| {
                                                    st.shadowing_replay_attempt(&p);
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            antd_rune::feedback::Popconfirm::uncontrolled(
                                                format!("sh-hist-delete-pop-{}", att.id),
                                                "删除这条跟读记录？",
                                                Button::new("删除")
                                                    .key(format!("sh-hist-delete-btn-{}", att.id))
                                                    .size(ComponentSize::Small)
                                                    .text_btn()
                                                    .danger(true)
                                                    .build(ui),
                                            )
                                            .description("删除该跟读历史；仅当个人录音无其他引用时一并删除录音文件，参考音频不受影响。")
                                            .ok_text("删除")
                                            .cancel_text("取消")
                                            .ok_danger(true)
                                            .disabled(s.backup.pending_deletions > 0)
                                            .on_confirm(move |st: &mut AppState, _tx| {
                                                st.request_delete_shadowing_attempt(aid_copy);
                                            })
                                            .build(ui),
                                        ),
                                )
                        })),
                ),
            16.0,
            ui,
        )
    });

    col()
        .w_full()
        .gap(16.0)
        .child(source_card)
        .child(acoustic_card)
        .children(asr_card)
        .children(history_card)
}

fn short_label(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.trim().chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
