use std::rc::Rc;

use antd_rune::desktop::FilePicker;
use antd_rune::icons;
use antd_rune::prelude::*;
use english_ai::ConfigValueSource;
use english_core::{
    CefrLevel, TtsMode, WordFamiliarity, compute_activity_heatmap_with_boundary,
    compute_shadowing_summary_with_boundary,
};
use rune::{El, col, el, row, text};

use crate::asr_manager::SMALL_TIER_RECOMMENDED_TIMEOUT_SECS;
use crate::events::AsyncStatus;
use crate::state::{AppState, GrowthTab, now_utc_ms};
use crate::state_phonetics::PhoneticsSubTab;
use crate::views::common::{
    KpiItem, elevated_card, format_wordbook_option_label, kpi_row, page, render_microphone_selector,
};
use crate::views::growth_charts;
use crate::views::stats;
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let switcher = Segmented::new(
        "growth-tab-switcher",
        vec![
            SegmentedOption::new(GrowthTab::Overview.key(), "学习成长"),
            SegmentedOption::new(GrowthTab::Settings.key(), "学习与系统设置"),
        ],
        s.growth_tab.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.growth_tab = if val == "settings" {
            GrowthTab::Settings
        } else {
            GrowthTab::Overview
        };
    })
    .build(ui);

    let inner = match s.growth_tab {
        GrowthTab::Overview => render_overview(s, ui),
        GrowthTab::Settings => render_settings(s, ui),
    };

    col().w_full().gap(20.0).child(switcher).child(inner)
}

fn render_overview(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let now_ms = now_utc_ms();
    let vocab_est = s.estimated_vocab();
    let known = s
        .word_states()
        .values()
        .filter(|w| w.state == WordFamiliarity::Known)
        .count();
    let learning = s
        .word_states()
        .values()
        .filter(|w| w.state == WordFamiliarity::Learning)
        .count();
    let ignored = s
        .word_states()
        .values()
        .filter(|w| w.state == WordFamiliarity::Ignored)
        .count();
    let total_tracked = (known + learning + ignored).max(1);

    let total_phonemes = s.phoneme_catalog().len().max(48);
    let mastered_phonemes = s.practice.phonetics.mastered_count();
    let practiced_phonemes = s.practice.phonetics.practiced_count();
    let unresolved_count = s.mistakes.items.iter().filter(|m| !m.resolved).count();

    let unit_progress_vec: Vec<_> = s.curriculum.unit_progress.values().cloned().collect();
    let day_boundary = s.current_day_boundary();
    let heatmap = compute_activity_heatmap_with_boundary(
        now_ms,
        12,
        &s.reviews,
        &s.practice.speaking_sessions,
        &s.practice.shadowing_attempts,
        &unit_progress_vec,
        day_boundary,
    );
    let shadow_summary = compute_shadowing_summary_with_boundary(
        now_ms,
        &s.practice.shadowing_attempts,
        day_boundary,
    );

    let export_btn = Button::new("导出数据")
        .key("stats-export-btn")
        .primary()
        .icon(&icons::DOWNLOAD)
        .disabled(s.backup.export_status.is_loading())
        .on_press_tx(|st: &mut AppState, tx| stats::prompt_export(st, tx))
        .build(ui);

    let streak_hint = format!(
        "今日复习 {} · 近 7 天 {}",
        s.stats.reviews_today, s.stats.reviews_this_week
    );
    let course_hint = format!(
        "已完成 {} / {} 节课程",
        s.completed_units_count(),
        s.curriculum.curriculum_units.len()
    );
    let phonetics_hint = format!(
        "已练 {} 音素 · 跟读 {} 次",
        practiced_phonemes, shadow_summary.total_attempts
    );
    let mistake_hint = format!(
        "情景对话 {} 场 · 待回炉巩固",
        s.roleplay.dialogue_sessions.len()
    );

    let growth_kpis = kpi_row(
        ui,
        vec![
            KpiItem {
                label: "当前等级 / 词汇量",
                value: format!("{} · {vocab_est}", s.profile.cefr_level.as_str()),
                hint: Some(&course_hint),
                icon: &icons::BOOK,
                accent_bg: theme.primary.bg,
                accent_fg: theme.primary.base,
            },
            KpiItem {
                label: "连续学习",
                value: format!("{} 天", s.stats.streak_days),
                hint: Some(&streak_hint),
                icon: &icons::FIRE,
                accent_bg: theme.success.bg,
                accent_fg: theme.success.base,
            },
            KpiItem {
                label: "48 音标掌握",
                value: format!("{mastered_phonemes} / {total_phonemes}"),
                hint: Some(&phonetics_hint),
                icon: &icons::AUDIO,
                accent_bg: theme.info.bg,
                accent_fg: theme.info.base,
            },
            KpiItem {
                label: "未解决错题",
                value: unresolved_count.to_string(),
                hint: Some(&mistake_hint),
                icon: &icons::CHECK_CIRCLE,
                accent_bg: theme.warning.bg,
                accent_fg: theme.warning.base,
            },
        ],
    );

    let heatmap_card = elevated_card(
        Card::new()
            .key("growth-heatmap-card")
            .title("近 12 周学习活跃热力图")
            .extra(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Tag::new(format!("活跃 {} 天", heatmap.active_days_count))
                            .color(TagColor::Success)
                            .build(ui),
                    )
                    .child(
                        Tag::new(format!("累计 {} 次练习", heatmap.total_events))
                            .color(TagColor::Processing)
                            .build(ui),
                    ),
            )
            .child(growth_charts::activity_heatmap_canvas(&heatmap, ui)),
        ui,
    );

    let mastery_card = elevated_card(
        Card::new()
            .key("growth-mastery-card")
            .title("词汇掌握分布")
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(metric_bar(
                        ui,
                        "已掌握",
                        known,
                        total_tracked,
                        theme.success.base,
                    ))
                    .child(metric_bar(
                        ui,
                        "学习中",
                        learning,
                        total_tracked,
                        theme.warning.base,
                    ))
                    .child(metric_bar(
                        ui,
                        "已忽略",
                        ignored,
                        total_tracked,
                        theme.color_text_tertiary,
                    )),
            ),
        ui,
    );

    let phoneme_pct = (mastered_phonemes as f32 / total_phonemes as f32 * 100.0).clamp(0.0, 100.0);
    let diag_summary_text = s
        .practice
        .phonetics
        .diagnostics
        .first()
        .map(|d| {
            let pct = if d.total_questions <= 0 {
                0
            } else {
                (d.correct_count * 100) / d.total_questions
            };
            format!(
                "最近快测：{}/{}（{}%），待巩固难点包 {} 组",
                d.correct_count,
                d.total_questions,
                pct,
                d.weak_packs.len()
            )
        })
        .unwrap_or_else(|| "尚未完成发音难点快测，可花 30 秒定位高频易混音".to_owned());

    let shadow_detail_line = format!(
        "累计跟读 {} 次 · 近 7 天 {} 次 · 平均语调分 {} · 最高分 {} · 平均有效发声 {}",
        shadow_summary.total_attempts,
        shadow_summary.attempts_last_7_days,
        shadow_summary
            .avg_contour_score
            .map(|v| format!("{v}/100"))
            .unwrap_or_else(|| "—".to_owned()),
        shadow_summary
            .best_contour_score
            .map(|v| format!("{v}/100"))
            .unwrap_or_else(|| "—".to_owned()),
        shadow_summary
            .avg_voiced_ratio_pct
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "—".to_owned()),
    );

    let phonetics_shadow_card = elevated_card(
        Card::new()
            .key("growth-phonetics-shadowing-card")
            .title("音标掌握与跟读统计")
            .extra(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("音标工作台")
                            .key("growth-open-phonetics-btn")
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| {
                                st.open_phonetics_sub_tab(PhoneticsSubTab::Chart);
                            })
                            .build(ui),
                    )
                    .child(
                        Button::new("跟读台")
                            .key("growth-open-shadowing-btn")
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| {
                                st.open_phonetics_sub_tab(PhoneticsSubTab::Shadowing);
                            })
                            .build(ui),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .child(Text::new("48 音标掌握进度").build(ui))
                                    .child(
                                        Text::new(format!(
                                            "{mastered_phonemes} / {total_phonemes}"
                                        ))
                                        .secondary()
                                        .build(ui),
                                    ),
                            )
                            .child(
                                Progress::new(phoneme_pct)
                                    .stroke_color(theme.info.base)
                                    .show_info(false)
                                    .build(ui),
                            ),
                    )
                    .child(
                        text(diag_summary_text)
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary)
                            .wrap(),
                    )
                    .child(Divider::new().build(ui))
                    .child(
                        text(shadow_detail_line)
                            .font(theme.font_sm())
                            .color(theme.color_text)
                            .wrap(),
                    ),
            ),
        ui,
    );

    let middle_row = Row::new()
        .gutter(20.0, 20.0)
        .cols([
            Col::new(12, mastery_card),
            Col::new(12, phonetics_shadow_card),
        ])
        .build(ui);

    let body = col()
        .w_full()
        .gap(20.0)
        .children(stats::render_export_feedback(s, ui))
        .children(stats::render_error_banner(s, ui))
        .child(growth_kpis)
        .child(heatmap_card)
        .child(middle_row)
        .child(stats::render_distributions_row(s, ui))
        .children(stats::render_unresolved_mistakes_card(s, ui));

    page(
        ui,
        Some("成长总览 · 本地离线聚合".to_owned()),
        "学习成长",
        Some("汇总词汇量、连续学习、近 12 周活跃度、音标掌握与跟读对比统计".to_owned()),
        Some(export_btn),
        body,
    )
}

fn metric_bar(ui: &UiCtx, label: &str, count: usize, total: usize, color: rune::Color) -> El {
    let pct = (count as f32 / total.max(1) as f32) * 100.0;
    col()
        .w_full()
        .gap(4.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(Text::new(label).build(ui))
                .child(Text::new(format!("{count} 词")).secondary().build(ui)),
        )
        .child(
            Progress::new(pct)
                .stroke_color(color)
                .show_info(false)
                .build(ui),
        )
}

fn render_settings(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();

    // 1. Learner Profile Card
    let level_btns = CefrLevel::ALL.into_iter().map(|lvl| {
        let active = s.profile.cefr_level == lvl;
        let mut btn = Button::new(lvl.label_zh())
            .key(format!("set-cefr-{}", lvl.as_str()))
            .size(ComponentSize::Small)
            .on_press(move |st: &mut AppState| st.switch_cefr_level(lvl));
        if active {
            btn = btn.primary();
        }
        btn.build(ui)
    });

    let wb_options: Vec<SelectOption> = s
        .wordbook
        .wordbooks
        .iter()
        .map(|w| {
            SelectOption::new(
                w.id.clone(),
                format_wordbook_option_label(&w.title, &w.cefr_range),
            )
        })
        .collect();

    let rollover_label = s.profile.day_rollover_hour.clamp(0, 23).to_string();
    let rollover_options: Vec<SelectOption> = (0..24)
        .map(|h| {
            SelectOption::new(
                h.to_string(),
                format!(
                    "{h:02}:00{}",
                    if h == 4 {
                        "（默认凌晨切日）"
                    } else if h == 0 {
                        "（午夜切日）"
                    } else {
                        ""
                    }
                ),
            )
        })
        .collect();
    let profile_card = elevated_card(
        Card::new()
            .key("set-profile-card")
            .title("学习档案与分级")
            .extra(
                Button::new("重新做 10 题定级测验")
                    .key("set-retest-btn")
                    .on_press(|st: &mut AppState| st.start_placement_test(true))
                    .build(ui),
            )
            .child(
                col()
                    .w_full()
                    .gap(14.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(Text::new("当前 CEFR 水平：").secondary().build(ui))
                            .child(
                                Tag::new(s.profile.cefr_level.label_zh())
                                    .color(cefr_tag_color(s.profile.cefr_level))
                                    .build(ui),
                            )
                            .children(level_btns),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .center_y()
                            .child(Text::new("当前词书：").secondary().build(ui))
                            .child(
                                Select::new("set-wordbook-select", wb_options)
                                    .value(s.profile.active_wordbook_id.as_deref())
                                    .width(260.0)
                                    .on_choose::<AppState>(|st, val, _| {
                                        st.select_wordbook(val.to_owned());
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(Text::new("每日学习时长：").secondary().build(ui))
                            .children([10, 15, 20, 30, 45].into_iter().map(|mins| {
                                let active = s.profile.daily_minutes == mins;
                                let cur_words = s.profile.daily_new_words;
                                let mut btn = Button::new(format!("{mins} 分钟"))
                                    .key(format!("set-daily-min-{mins}"))
                                    .size(ComponentSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.set_daily_goals(mins, cur_words);
                                    });
                                if active {
                                    btn = btn.primary();
                                }
                                btn.build(ui)
                            })),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(Text::new("每日新词目标：").secondary().build(ui))
                            .children([10, 15, 20, 30, 50].into_iter().map(|words| {
                                let active = s.profile.daily_new_words == words;
                                let cur_mins = s.profile.daily_minutes;
                                let mut btn = Button::new(format!("{words} 词"))
                                    .key(format!("set-daily-words-{words}"))
                                    .size(ComponentSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.set_daily_goals(cur_mins, words);
                                    });
                                if active {
                                    btn = btn.primary();
                                }
                                btn.build(ui)
                            })),
                    )
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(
                                Text::new(format!(
                                    "期望记忆保持率：{:.0}%",
                                    s.profile.desired_retention * 100.0
                                ))
                                .secondary()
                                .build(ui),
                            )
                            .child(
                                Slider::new(
                                    "set-desired-retention",
                                    s.profile.desired_retention as f32,
                                )
                                .range(0.75, 0.95)
                                .step(0.01)
                                .width(180.0)
                                .on_change_complete::<AppState>(|st, v, _| {
                                    st.set_desired_retention_preference(f64::from(v));
                                })
                                .build(ui),
                            )
                            .child(Text::new("切日时间：").secondary().build(ui))
                            .child(
                                Select::new("set-day-rollover-hour", rollover_options)
                                    .value(Some(rollover_label.as_str()))
                                    .width(200.0)
                                    .on_choose::<AppState>(|st, val, _| {
                                        if let Ok(h) = val.parse::<i32>() {
                                            st.set_day_rollover_hour_preference(h);
                                        }
                                    })
                                    .build(ui),
                            ),
                    ),
            ),
        ui,
    );

    // 2. Offline Lexicon & External ECDICT
    let ecdict_status_label = if s.settings.ecdict_attached {
        match s.settings.ecdict_entry_count {
            Some(count) => format!("外部 ECDICT 已挂载（{count} 词条）"),
            None => "外部 ECDICT 已挂载".to_owned(),
        }
    } else {
        "未挂载外部词典".to_owned()
    };

    let ecdict_card = elevated_card(
        Card::new()
            .key("set-ecdict-card")
            .title("离线词典与外部 ECDICT")
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(
                                Tag::new(format!("内置离线词典 {} 词", s.lexicon.lexicon_count))
                                    .color(TagColor::Processing)
                                    .build(ui),
                            )
                            .child(
                                Tag::new(ecdict_status_label)
                                    .color(if s.settings.ecdict_attached {
                                        TagColor::Success
                                    } else {
                                        TagColor::Default
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(
                        Paragraph::new("内置覆盖牛津 3000、柯林斯星级、中高考、四六级、考研、雅思、托福、GRE 及高频词；也可一键下载官方完整版 ECDICT（约 340 万词条，MIT 协议）作为离线兜底词库。压缩包约 207 MB，解压后约 600 MB，请预留至少 900 MB 临时磁盘空间（挂载后自动清理临时包）。")
                            .secondary()
                            .build(ui),
                    )
                    .children(s.profile.external_ecdict_path.as_deref().map(|p| {
                        text(format!("当前路径：{p}"))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary)
                            .wrap()
                    }))
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(
                                Button::new(if s.settings.settings_draft.ecdict_downloading {
                                    "正在下载并挂载..."
                                } else {
                                    "一键下载完整 ECDICT（约 207 MB）"
                                })
                                .key("set-ecdict-download-btn")
                                .primary()
                                .icon(&icons::DOWNLOAD)
                                .disabled(s.settings.settings_draft.ecdict_downloading)
                                .on_press(|st: &mut AppState| st.download_and_attach_ecdict())
                                .build(ui),
                            )
                            .children(s.settings.settings_draft.ecdict_downloading.then(|| {
                                Button::new("取消下载")
                                    .key("set-ecdict-cancel-btn")
                                    .danger(true)
                                    .on_press(|st: &mut AppState| st.cancel_ecdict_download())
                                    .build(ui)
                            }))
                            .child(
                                FilePicker::new("set-ecdict-picker")
                                    .label("手动选择 ecdict.sqlite")
                                    .allowed_extensions(["sqlite", "db"])
                                    .show_selected(false)
                                    .on_change::<AppState>(|st, paths, _| {
                                        if let Some(first) = paths.first() {
                                            st.attach_external_ecdict_path(first.clone());
                                        }
                                    })
                                    .build(ui),
                            )
                            .children(s.settings.ecdict_attached.then(|| {
                                Button::new("卸载外部词典")
                                    .key("set-ecdict-detach")
                                    .disabled(s.settings.settings_draft.ecdict_downloading)
                                    .on_press(|st: &mut AppState| st.detach_external_ecdict())
                                    .build(ui)
                            })),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(Text::new("下载地址").secondary().build(ui))
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    Input::new(
                                        "set-ecdict-url",
                                        &s.settings.settings_draft.ecdict_url_edit,
                                    )
                                    .placeholder(crate::state_v2::DEFAULT_ECDICT_DOWNLOAD_URL)
                                    .disabled(s.settings.settings_draft.ecdict_downloading)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st.settings.settings_draft.ecdict_url_edit
                                    })
                                    .build(ui),
                                ),
                            )
                            .child(
                                Button::new("国内加速镜像")
                                    .key("set-ecdict-url-mirror")
                                    .text_btn()
                                    .size(ComponentSize::Small)
                                    .disabled(s.settings.settings_draft.ecdict_downloading)
                                    .on_press(|st: &mut AppState| {
                                        st.settings.settings_draft.ecdict_url_edit =
                                            rune::TextEdit::new(
                                                crate::ecdict_manager::MIRROR_ECDICT_DOWNLOAD_URL,
                                            );
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("恢复官方源")
                                    .key("set-ecdict-url-reset")
                                    .text_btn()
                                    .size(ComponentSize::Small)
                                    .disabled(s.settings.settings_draft.ecdict_downloading)
                                    .on_press(|st: &mut AppState| {
                                        st.settings.settings_draft.ecdict_url_edit =
                                            rune::TextEdit::new(
                                                crate::ecdict_manager::DEFAULT_ECDICT_DOWNLOAD_URL,
                                            );
                                    })
                                    .build(ui),
                            ),
                    )
                    .children(s.settings.settings_draft.ecdict_downloading.then(|| {
                        col()
                            .w_full()
                            .gap(6.0)
                            .child(
                                Progress::new(s.settings.settings_draft.ecdict_download_pct)
                                    .show_info(true)
                                    .build(ui),
                            )
                            .children(
                                s.settings
                                    .settings_draft
                                    .ecdict_download_stage
                                    .as_deref()
                                    .map(|stage| {
                                        text(stage)
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary)
                                            .wrap()
                                    }),
                            )
                    }))
                    .children(
                        s.settings
                            .settings_draft
                            .ecdict_notice
                            .as_ref()
                            .map(|(ok, msg)| {
                                Alert::new(msg)
                                    .alert_type(if *ok {
                                        AlertType::Success
                                    } else {
                                        AlertType::Warning
                                    })
                                    .show_icon(true)
                                    .build(ui)
                            }),
                    ),
            ),
        ui,
    );

    // 3. TTS Engine & Voice Selector (reads background-cached voice catalog; never probes OS speech on UI render)
    let en_voices = &s.settings.tts_state.local_tts_voices;
    let voice_opts: Vec<SelectOption> = en_voices
        .iter()
        .map(|v| SelectOption::new(v.id.clone(), format!("{} ({})", v.name, v.language)))
        .collect();
    let tts_mode_key = match s.profile.tts_mode {
        TtsMode::OpenAi => "openai",
        TtsMode::Local => "local",
    };

    let tts_card = elevated_card(
        Card::new()
            .key("set-tts-card")
            .title("有声与 TTS 语音引擎")
            .extra(
                Button::new("试听当前音色")
                    .key("set-tts-preview")
                    .icon(&icons::PLAY_CIRCLE)
                    .on_press(|st: &mut AppState| {
                        st.speak_english(
                            "Welcome to English Studio. Small daily steps build lasting fluency.",
                        );
                    })
                    .build(ui),
            )
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        Segmented::new(
                            "set-tts-mode",
                            vec![
                                SegmentedOption::new("local", "本地系统语音（离线）"),
                                SegmentedOption::new("openai", "在线神经语音（/audio/speech）"),
                            ],
                            tts_mode_key,
                        )
                        .on_change::<AppState>(|st, val, _| {
                            let mode = val.parse::<TtsMode>().unwrap_or(TtsMode::Local);
                            st.set_tts_mode_preference(mode);
                        })
                        .build(ui),
                    )
                    .child(if tts_mode_key == "openai" {
                        const ONLINE_VOICES: &[(&str, &str)] = &[
                            ("alloy", "alloy（默认均衡）"),
                            ("ash", "ash（自然清晰）"),
                            ("ballad", "ballad（柔和叙事）"),
                            ("coral", "coral（温暖友好）"),
                            ("echo", "echo（沉稳男声）"),
                            ("fable", "fable（英式叙事）"),
                            ("onyx", "onyx（低沉有力）"),
                            ("nova", "nova（明亮活泼）"),
                            ("sage", "sage（沉稳知性）"),
                            ("shimmer", "shimmer（清亮女声）"),
                            ("verse", "verse（多变表达）"),
                        ];
                        const ONLINE_MODELS: &[&str] = &["tts-1", "tts-1-hd", "gpt-4o-mini-tts"];
                        let cur_voice = s.profile.openai_tts_voice.trim();
                        let mut voice_options: Vec<SelectOption> = ONLINE_VOICES
                            .iter()
                            .map(|(id, label)| SelectOption::new(*id, *label))
                            .collect();
                        if !cur_voice.is_empty()
                            && !ONLINE_VOICES.iter().any(|(id, _)| *id == cur_voice)
                        {
                            voice_options.insert(
                                0,
                                SelectOption::new(cur_voice, format!("{cur_voice}（自定义）")),
                            );
                        }
                        let cur_model = s.profile.openai_tts_model.trim();
                        let mut model_options: Vec<SelectOption> = ONLINE_MODELS
                            .iter()
                            .map(|m| SelectOption::new(*m, *m))
                            .collect();
                        if !cur_model.is_empty()
                            && !ONLINE_MODELS.contains(&cur_model)
                        {
                            model_options.insert(
                                0,
                                SelectOption::new(cur_model, format!("{cur_model}（自定义）")),
                            );
                        }
                        col()
                            .w_full()
                            .gap(10.0)
                            .child(
                                row()
                                    .gap(10.0)
                                    .center_y()
                                    .child(Text::new("在线音色：").secondary().build(ui))
                                    .child(
                                        Select::new("set-openai-tts-voice", voice_options)
                                            .value(Some(s.profile.openai_tts_voice.as_str()))
                                            .width(240.0)
                                            .on_choose::<AppState>(|st, val, _| {
                                                st.set_openai_tts_voice_preference(val.to_owned());
                                            })
                                            .build(ui),
                                    )
                                    .child(Text::new("模型：").secondary().build(ui))
                                    .child(
                                        Select::new("set-openai-tts-model", model_options)
                                            .value(Some(s.profile.openai_tts_model.as_str()))
                                            .width(190.0)
                                            .on_choose::<AppState>(|st, val, _| {
                                                st.set_openai_tts_model_preference(val.to_owned());
                                            })
                                            .build(ui),
                                    ),
                            )
                            .child(
                                text("在线合成固定以 1.0× 生成，播放时按上方默认语速在本地变速一次；同一句同一音色与模型只缓存一份 MP3。首次播放需联网与对应接口的 /audio/speech 权限。")
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .wrap(),
                            )
                    } else if !s.settings.tts_state.local_tts_voices_ready {
                        Text::new("正在检测系统英文音色...").secondary().build(ui)
                    } else if en_voices.is_empty() {
                        Alert::new("未检测到系统英文语音包。可在 Windows 设置 → 时间和语言 → 语音 中添加 English (US)，或切换到在线神经语音（/audio/speech）。")
                            .alert_type(AlertType::Warning)
                            .show_icon(true)
                            .build(ui)
                    } else {
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(Text::new("本地英文音色：").secondary().build(ui))
                            .child(
                                Select::new("set-local-tts-voice", voice_opts)
                                    .value(s.profile.local_tts_voice.as_deref())
                                    .width(260.0)
                                    .on_choose::<AppState>(|st, val, _| {
                                        st.set_local_tts_voice_preference(val.to_owned());
                                    })
                                    .build(ui),
                            )
                    })
                    .child(
                        row()
                            .gap(10.0)
                            .center_y()
                            .child(Text::new(format!("TTS 语速：{:.2}×", s.profile.tts_rate)).secondary().build(ui))
                            .child(
                                Slider::new("set-tts-rate", s.profile.tts_rate as f32)
                                    .range(0.5, 1.5)
                                    .step(0.05)
                                    .width(180.0)
                                    .on_change::<AppState>(|st, v, _| {
                                        st.set_tts_rate(v);
                                    })
                                    .on_change_complete::<AppState>(|st, v, _| {
                                        st.commit_tts_rate_preference(v);
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("试听")
                                    .size(ComponentSize::Small)
                                    .on_press(|st: &mut AppState| {
                                        st.speak_english("Nice to meet you.");
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(
                        text("提示：DeepSeek 仅提供对话接口（无 TTS 与 Whisper 语音转写）。使用 DeepSeek 时请保持「本地系统语音（离线）」，如需语音识别请填写下方本地 whisper.cpp 路径与模型。")
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary)
                            .wrap(),
                    )
                    .child(Divider::new().build(ui))
                    .child(
                        col()
                            .w_full()
                            .gap(8.0)
                            .child(
                                text("录音麦克风设备（仅存本机 config.toml，不入库不入备份）")
                                    .font(theme.font_strong())
                                    .color(theme.color_text),
                            )
                            .child(render_microphone_selector(s, ui, "set", true)),
                    ),
            ),
        ui,
    );

    // 4. AI / ASR Credentials (persisted to config.toml, never SQLite)
    let src = &s.settings.ai_config_sources;
    let test_feedback = match &s.settings.settings_draft.test_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
        AsyncStatus::Ready(res) => Some(
            Alert::new(format!(
                "连接测试成功：模型 {}（耗时 {} ms）",
                res.model, res.latency_ms
            ))
            .key("set-ai-test-ok")
            .alert_type(AlertType::Success)
            .show_icon(true)
            .build(ui),
        ),
        AsyncStatus::Error {
            message,
            retryable: _,
        } => Some(
            Alert::new(message)
                .key("set-ai-test-err")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .build(ui),
        ),
    };

    let cur_base = s
        .settings
        .settings_draft
        .base_url_edit
        .text
        .trim()
        .trim_end_matches('/');
    let cur_model = s.settings.settings_draft.model_edit.text.trim();
    let preset_buttons = english_ai::PROVIDER_PRESETS.iter().map(|preset| {
        let is_active = cur_base == preset.base_url && cur_model == preset.model;
        let mut btn = Button::new(preset.label)
            .key(format!("set-ai-preset-{}", preset.id))
            .size(ComponentSize::Small)
            .on_press(move |st: &mut AppState| {
                st.apply_ai_preset(preset);
            });
        if is_active {
            btn = btn.primary();
        }
        btn.build(ui)
    });
    let resolved_chat_url = english_ai::resolve_chat_url(
        &s.settings.settings_draft.base_url_edit.text,
        &s.settings.settings_draft.chat_path_edit.text,
    );

    let ai_card = elevated_card(
        Card::new()
            .key("set-ai-card")
            .title("AI 对话接口（OpenAI Chat 兼容协议 · 默认 DeepSeek，仅写入 config.toml）")
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(12.0)
                            .child(el().w(200.0).child(Text::new("常用预设").build(ui)))
                            .child(
                                Flex::new()
                                    .wrap(true)
                                    .gap(FlexGap::Px(8.0))
                                    .children(preset_buttons)
                                    .build(ui),
                            ),
                    )
                    .child(config_field(
                        ui,
                        "接口 Base URL",
                        src.base_url,
                        Input::new("set-ai-url", &s.settings.settings_draft.base_url_edit)
                            .placeholder(
                                "https://api.deepseek.com/v1（可填任意 OpenAI Chat 兼容地址）",
                            )
                            .width(420.0)
                            .on_edit(|st: &mut AppState| {
                                &mut st.settings.settings_draft.base_url_edit
                            })
                            .build(ui),
                    ))
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(config_field(
                                ui,
                                "Chat 接口路径",
                                src.chat_path,
                                Input::new(
                                    "set-ai-chat-path",
                                    &s.settings.settings_draft.chat_path_edit,
                                )
                                .placeholder("/chat/completions（或填完整 https://... 接口地址）")
                                .width(420.0)
                                .on_edit(|st: &mut AppState| {
                                    &mut st.settings.settings_draft.chat_path_edit
                                })
                                .build(ui),
                            ))
                            .child(
                                row().w_full().gap(12.0).child(el().w(200.0)).child(
                                    text(format!("实际请求地址：{resolved_chat_url}"))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                ),
                            ),
                    )
                    .child(config_field(
                        ui,
                        "API Key",
                        src.api_key,
                        PasswordInput::new(
                            "set-ai-key",
                            &s.settings.settings_draft.api_key_edit,
                            s.settings.settings_draft.api_key_visible,
                        )
                        .placeholder(
                            if s.settings.settings_draft.api_key_from_env
                                && s.settings
                                    .settings_draft
                                    .api_key_edit
                                    .text
                                    .trim()
                                    .is_empty()
                            {
                                "由环境变量提供（保存不会写入文件）"
                            } else {
                                "sk-...（留空仅用离线；Ollama 填 ollama）"
                            },
                        )
                        .width(420.0)
                        .on_edit(|st: &mut AppState| {
                            st.settings.settings_draft.api_key_dirty = true;
                            &mut st.settings.settings_draft.api_key_edit
                        })
                        .on_toggle_visible(|st: &mut AppState| {
                            st.settings.settings_draft.api_key_visible =
                                !st.settings.settings_draft.api_key_visible;
                        })
                        .build(ui),
                    ))
                    .child(config_field(
                        ui,
                        "对话模型",
                        src.model,
                        Input::new("set-ai-model", &s.settings.settings_draft.model_edit)
                            .placeholder("deepseek-chat（可自定义任意模型名）")
                            .width(320.0)
                            .on_edit(|st: &mut AppState| &mut st.settings.settings_draft.model_edit)
                            .build(ui),
                    ))
                    .child(config_field(
                        ui,
                        "Whisper 模型",
                        src.whisper_model,
                        Input::new(
                            "set-whisper-model",
                            &s.settings.settings_draft.whisper_model_edit,
                        )
                        .width(320.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st.settings.settings_draft.whisper_model_edit
                        })
                        .build(ui),
                    ))
                    .child(config_field(
                        ui,
                        "本地 whisper.cpp 路径（可选）",
                        src.whisper_cpp_bin,
                        Input::new(
                            "set-whisper-bin",
                            &s.settings.settings_draft.whisper_cpp_bin_edit,
                        )
                        .placeholder("留空则使用远端 Whisper API")
                        .width(420.0)
                        .disabled(
                            s.settings.asr_installing || s.settings.homebrew_whisper_detecting,
                        )
                        .on_edit(|st: &mut AppState| {
                            st.settings.settings_draft.whisper_paths_dirty = true;
                            &mut st.settings.settings_draft.whisper_cpp_bin_edit
                        })
                        .build(ui),
                    ))
                    .child(config_field(
                        ui,
                        "本地 whisper 模型路径（可选）",
                        src.whisper_cpp_model,
                        Input::new(
                            "set-whisper-cpp-model",
                            &s.settings.settings_draft.whisper_cpp_model_edit,
                        )
                        .placeholder("例如：ggml-base.en.bin（配合本地 whisper.cpp 使用）")
                        .width(420.0)
                        .disabled(
                            s.settings.asr_installing || s.settings.homebrew_whisper_detecting,
                        )
                        .on_edit(|st: &mut AppState| {
                            st.settings.settings_draft.whisper_paths_dirty = true;
                            &mut st.settings.settings_draft.whisper_cpp_model_edit
                        })
                        .build(ui),
                    ))
                    .child(render_offline_whisper_controls(s, ui, src))
                    .child(config_field(
                        ui,
                        "超时秒数",
                        src.timeout_secs,
                        Input::new(
                            "set-ai-timeout",
                            &s.settings.settings_draft.timeout_secs_edit,
                        )
                        .width(120.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st.settings.settings_draft.timeout_secs_edit
                        })
                        .build(ui),
                    ))
                    .child(config_field(
                        ui,
                        "本地转写超时秒数",
                        src.whisper_timeout_secs,
                        Input::new(
                            "set-whisper-timeout",
                            &s.settings.settings_draft.whisper_timeout_secs_edit,
                        )
                        .placeholder("默认 180，本地 CPU 推理可调大")
                        .width(220.0)
                        .on_edit(|st: &mut AppState| {
                            &mut st.settings.settings_draft.whisper_timeout_secs_edit
                        })
                        .build(ui),
                    ))
                    .child(
                        row()
                            .gap(10.0)
                            .child(
                                Button::new("仅保存配置")
                                    .key("set-ai-save-only")
                                    .disabled(
                                        s.settings.asr_installing
                                            || s.settings.homebrew_whisper_detecting,
                                    )
                                    .on_press(|st: &mut AppState| st.save_and_test_ai_config(false))
                                    .build(ui),
                            )
                            .child(
                                Button::new("保存并测试连接")
                                    .key("set-ai-save-test")
                                    .primary()
                                    .disabled(
                                        s.settings.settings_draft.test_status.is_loading()
                                            || s.settings.asr_installing
                                            || s.settings.homebrew_whisper_detecting,
                                    )
                                    .on_press(|st: &mut AppState| st.save_and_test_ai_config(true))
                                    .build(ui),
                            ),
                    )
                    .children(test_feedback),
            ),
        ui,
    );

    // 5. v2 JSON Export & Restore
    let import_feedback = match &s.backup.import_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(msg) => Some(
            Alert::new(msg)
                .key("set-import-loading")
                .alert_type(AlertType::Info)
                .show_icon(true)
                .build(ui),
        ),
        AsyncStatus::Ready(report) => Some(
            Alert::new(format!("恢复完成：{}", report.summary_zh()))
                .key("set-import-success")
                .alert_type(AlertType::Success)
                .show_icon(true)
                .build(ui),
        ),
        AsyncStatus::Error { message, .. } => Some(
            Alert::new(format!("恢复失败：{message}"))
                .key("set-import-error")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .build(ui),
        ),
    };
    let export_feedback = match &s.backup.export_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(msg) => Some(
            Alert::new(msg)
                .key("set-export-loading")
                .alert_type(AlertType::Info)
                .show_icon(true)
                .build(ui),
        ),
        AsyncStatus::Ready(path) => Some(
            Alert::new(format!("最近导出：{}", path.display()))
                .key("set-export-success")
                .alert_type(AlertType::Success)
                .show_icon(true)
                .build(ui),
        ),
        AsyncStatus::Error { message, .. } => Some(
            Alert::new(format!("导出失败：{message}"))
                .key("set-export-error")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .build(ui),
        ),
    };
    let backup_busy = s.backup.is_transfer_busy();
    let restore_confirm_banner = s.backup.pending_restore_path.as_ref().map(|pending| {
        let fname = pending
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| pending.display().to_string());
        Alert::new(format!(
            "确认恢复所选备份「{fname}」？合并规则：按时间戳保留本机较新记录、旧数据不被回滚；写库前自动生成 .pre-import.bak 快照（导入/导出进行中已禁止并发覆盖快照）。"
        ))
        .key("set-restore-confirm-banner")
        .alert_type(AlertType::Warning)
        .show_icon(true)
        .action(
            row()
                .gap(8.0)
                .child(
                    Button::new("确认合并恢复")
                        .key("set-restore-confirm-btn")
                        .primary()
                        .disabled(backup_busy)
                        .on_press(|st: &mut AppState| st.confirm_pending_backup_restore())
                        .build(ui),
                )
                .child(
                    Button::new("取消")
                        .key("set-restore-cancel-btn")
                        .on_press(|st: &mut AppState| st.cancel_pending_backup_restore())
                        .build(ui),
                ),
        )
        .build(ui)
    });

    let logs_dir_label = s.logger.log_dir().display().to_string();
    let path_rows = col()
        .w_full()
        .gap(4.0)
        .child(
            text(format!(
                "个人数据目录 (user/)：{}（含 user-data.db 与个人录音/音频）",
                s.paths.user_dir.display()
            ))
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        )
        .child(
            text(format!(
                "语音缓存目录 (cache/tts/)：{}（可随时清理，不影响个人数据）",
                s.paths.tts_cache_dir.display()
            ))
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        )
        .child(
            text(format!(
                "外部静态词典 (assets/dict/)：{}",
                s.paths.dict_dir.display()
            ))
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        )
        .child(
            text(format!(
                "本地凭据配置 (config.toml)：{}（独立于个人数据与备份文件）",
                s.paths.config_path.display()
            ))
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        )
        .child(
            text(format!(
                "本地滚动诊断日志目录 (logs/)：{logs_dir_label}（最多保留 4 个滚动日志文件，自动脱敏 API Key）"
            ))
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        );

    let export_card = elevated_card(
        Card::new()
            .key("set-export-card")
            .title("本地数据分离与备份恢复")
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(path_rows)
                    .child(
                        col()
                            .w_full()
                            .gap(10.0)
                            .child(
                                Paragraph::new(
                                    "JSON 仅含个人学习记录且剥离内置静态数据、本机绝对路径与 AI Key；完整 ZIP 额外打包 user/audio/ 下全部个人音频文件。默认关闭外部音频副本开关时，ZIP 与旧版双向完全兼容；开启后会以只读方式将引用的外部普通音频复制进 external_audio/（超预算或不可读文件自动跳过且绝不移动原文件），恢复时写入本机 user/audio/ 下新的 UUID 文件并映射引用，且含外部副本的 ZIP 仅新版可完整恢复、旧版会拒绝导入。恢复前自动生成 .pre-import.bak 快照，保留较新的本机记录，且绝不覆盖已有同名音频文件。",
                                )
                                .secondary()
                                .build(ui),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(10.0)
                                    .center_y()
                                    .child(
                                        Switch::new(
                                            "set-export-include-external-audio",
                                            s.backup.include_external_audio_in_zip,
                                        )
                                        .label("包含引用的外部音频副本")
                                        .disabled(backup_busy)
                                        .on_change(|st: &mut AppState| {
                                            st.backup.include_external_audio_in_zip =
                                                !st.backup.include_external_audio_in_zip;
                                        })
                                        .build(ui),
                                    )
                                    .child(
                                        Text::new(
                                            "包含引用的外部音频副本（本次会话有效，默认关闭以兼容旧版）",
                                        )
                                        .secondary()
                                        .build(ui),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        Button::new("导出个人数据备份（JSON）")
                                            .key("set-export-btn")
                                            .primary()
                                            .icon(&icons::DOWNLOAD)
                                            .disabled(backup_busy)
                                            .on_press_tx(|st: &mut AppState, tx| {
                                                let host = Rc::clone(&st.host);
                                                let opts = FileDialogOptions::new()
                                                    .title("导出个人学习数据备份 (JSON)")
                                                    .file_name("english-studio-user-data.json")
                                                    .filter(FileFilter::new("JSON", ["json"]));
                                                host.request_save_file(
                                                    HostState::Any(st),
                                                    &opts,
                                                    tx,
                                                    Box::new(|state, picked, _| {
                                                        if let Some(st) = state.cast::<AppState>()
                                                            && let Some(path) = picked
                                                        {
                                                            st.export_user_data_to_path(path);
                                                        }
                                                    }),
                                                );
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new("导出完整 ZIP（含音频）")
                                            .key("set-export-zip-btn")
                                            .icon(&icons::DOWNLOAD)
                                            .disabled(backup_busy)
                                            .on_press_tx(|st: &mut AppState, tx| {
                                                let host = Rc::clone(&st.host);
                                                let opts = FileDialogOptions::new()
                                                    .title("导出完整备份（JSON + 个人音频 ZIP）")
                                                    .file_name("english-studio-full-backup.zip")
                                                    .filter(FileFilter::new("ZIP", ["zip"]));
                                                host.request_save_file(
                                                    HostState::Any(st),
                                                    &opts,
                                                    tx,
                                                    Box::new(|state, picked, _| {
                                                        if let Some(st) = state.cast::<AppState>()
                                                            && let Some(path) = picked
                                                        {
                                                            st.export_user_data_zip_to_path(path);
                                                        }
                                                    }),
                                                );
                                            })
                                            .build(ui),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        FilePicker::new("set-import-backup-picker")
                                            .label("从 JSON / ZIP 备份恢复")
                                            .allowed_extensions(["json", "zip"])
                                            .show_selected(false)
                                            .disabled(backup_busy)
                                            .on_change::<AppState>(|st, paths, _| {
                                                if let Some(first) = paths.first() {
                                                    st.request_backup_restore(first.clone());
                                                }
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new(if s.settings.tts_cache_clearing {
                                            "正在清理缓存..."
                                        } else {
                                            "清理 TTS 缓存"
                                        })
                                        .key("set-clear-tts-cache")
                                        .disabled(s.settings.tts_cache_clearing)
                                        .on_press(|st: &mut AppState| st.clear_tts_cache())
                                        .build(ui),
                                    ),
                            ),
                    )
                    .children(restore_confirm_banner)
                    .children(import_feedback)
                    .children(export_feedback),
            ),
        ui,
    );

    page(
        ui,
        Some("系统与个性化配置".to_owned()),
        "学习与系统设置",
        Some("所有 AI 凭据仅存于本地 config.toml；环境变量优先级高于配置文件".to_owned()),
        None,
        col()
            .w_full()
            .gap(20.0)
            .child(profile_card)
            .child(ecdict_card)
            .child(tts_card)
            .child(ai_card)
            .child(export_card),
    )
}

fn config_field(ui: &UiCtx, label: &str, source: ConfigValueSource, control: El) -> El {
    let badge_color = match source {
        ConfigValueSource::Env => TagColor::Warning,
        ConfigValueSource::File => TagColor::Processing,
        ConfigValueSource::Default => TagColor::Default,
    };
    row()
        .w_full()
        .center_y()
        .gap(12.0)
        .child(
            el().w(200.0).child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(Text::new(label).build(ui))
                    .children(
                        (source == ConfigValueSource::Env)
                            .then(|| Tag::new(source.label_zh()).color(badge_color).build(ui)),
                    ),
            ),
        )
        .child(control)
}

#[cfg(target_os = "macos")]
fn render_macos_homebrew_whisper_button(s: &AppState, ui: &UiCtx) -> Option<El> {
    Some(
        Button::new(if s.settings.homebrew_whisper_detecting {
            "正在检测 Homebrew whisper-cli..."
        } else {
            "自动检测 Homebrew whisper-cli"
        })
        .key("set-detect-homebrew-whisper")
        .disabled(s.settings.homebrew_whisper_detecting || s.settings.asr_installing)
        .on_press(|st: &mut AppState| {
            st.detect_homebrew_whisper_cli();
        })
        .build(ui),
    )
}

#[cfg(not(target_os = "macos"))]
fn render_macos_homebrew_whisper_button(_s: &AppState, _ui: &UiCtx) -> Option<El> {
    None
}

fn render_offline_whisper_controls(
    s: &AppState,
    ui: &UiCtx,
    src: &english_ai::AiConfigSources,
) -> El {
    let theme = ui.theme();
    let busy = s.settings.asr_installing || s.settings.homebrew_whisper_detecting;
    let asr_root = s.paths.assets_dir.join("asr");
    let custom_model_path = s
        .settings
        .ai_config
        .whisper_cpp_model
        .as_deref()
        .filter(|p| !p.as_os_str().is_empty())
        .filter(|p| !english_storage::WhisperModelTier::is_managed_model_path(&asr_root, p));

    let tier_options: Vec<SelectOption> = english_storage::WhisperModelTier::ALL
        .iter()
        .map(|tier| SelectOption::new(tier.as_str(), tier.label_zh()))
        .collect();

    let download_label = if s.settings.asr_installing {
        "正在下载并应用离线模型..."
    } else if english_storage::official_bin_bundle_for_current_platform().is_some() {
        if s.settings.ai_config.whisper_cpp_bin.is_some() {
            "下载并应用所选模型档位（含校验程序包）"
        } else {
            "一键下载离线转写组件（应用所选档位）"
        }
    } else {
        "下载并应用所选离线模型档位"
    };

    let small_timeout_hint: Option<El> = if s.settings.selected_whisper_model_tier
        == english_storage::WhisperModelTier::Small
        && s.settings.ai_config.whisper_timeout_secs < SMALL_TIER_RECOMMENDED_TIMEOUT_SECS
    {
        let cur = s.settings.ai_config.whisper_timeout_secs;
        let el_hint = match src.whisper_timeout_secs {
            ConfigValueSource::Default => col()
                .w_full()
                .gap(6.0)
                .child(
                    Alert::new(format!(
                        "small.en 模型在纯 CPU 上推理较慢，当前使用默认本地转写超时 {cur} 秒，建议提高至 {SMALL_TIER_RECOMMENDED_TIMEOUT_SECS} 秒（系统绝不会静默改写超时，点击下方按钮才会写入 config.toml）。"
                    ))
                    .key("set-whisper-small-timeout-hint")
                    .alert_type(AlertType::Info)
                    .show_icon(true)
                    .build(ui),
                )
                .child(
                    row().child(
                        Button::new("采用建议超时 300 秒")
                            .key("set-apply-whisper-timeout-300")
                            .disabled(busy)
                            .on_press(|st: &mut AppState| {
                                st.apply_whisper_timeout_suggestion_300();
                            })
                            .build(ui),
                    ),
                ),
            ConfigValueSource::File => Alert::new(format!(
                "small.en 模型在纯 CPU 上推理较慢；检测到 config.toml 已自定义本地转写超时 {cur} 秒，系统已保留你的设置，建议按需手动调高至 ≥{SMALL_TIER_RECOMMENDED_TIMEOUT_SECS} 秒。"
            ))
            .key("set-whisper-small-timeout-hint")
            .alert_type(AlertType::Warning)
            .show_icon(true)
            .build(ui),
            ConfigValueSource::Env => Alert::new(format!(
                "small.en 模型在纯 CPU 上推理较慢；当前本地转写超时 {cur} 秒由环境变量 ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS 覆盖，系统不会写入 config.toml，建议将环境变量调高至 ≥{SMALL_TIER_RECOMMENDED_TIMEOUT_SECS} 秒。"
            ))
            .key("set-whisper-small-timeout-hint")
            .alert_type(AlertType::Warning)
            .show_icon(true)
            .build(ui),
        };
        Some(el_hint)
    } else {
        None
    };

    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(12.0)
                .center_y()
                .child(el().w(200.0).child(Text::new("离线模型档位（仅本地）").build(ui)))
                .child(
                    Select::new("set-offline-whisper-tier", tier_options)
                        .value(Some(s.settings.selected_whisper_model_tier.as_str()))
                        .width(420.0)
                        .disabled(busy)
                        .on_choose::<AppState>(|st, val, _| {
                            st.select_whisper_model_tier(
                                english_storage::WhisperModelTier::from_str_lossy(val),
                            );
                        })
                        .build(ui),
                ),
        )
        .children(custom_model_path.map(|p| {
            text(format!(
                "当前使用自定义模型路径：{}（仅切换上方档位下拉框不会覆盖；点击下载并应用成功后才会切换为托管模型路径）",
                p.display()
            ))
            .font(theme.font_sm())
            .color(theme.seed.color_warning)
            .wrap()
        }))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    Button::new(download_label)
                        .key("set-download-offline-asr")
                        .primary()
                        .disabled(busy)
                        .on_press(|st: &mut AppState| {
                            st.download_and_install_offline_asr();
                        })
                        .build(ui),
                )
                .child(
                    Button::new("取消下载")
                        .key("set-cancel-offline-asr")
                        .disabled(
                            !s.settings.asr_installing && !s.settings.homebrew_whisper_detecting,
                        )
                        .on_press(|st: &mut AppState| {
                            st.cancel_offline_asr_install();
                        })
                        .build(ui),
                )
                .children(render_macos_homebrew_whisper_button(s, ui)),
        )
        .children(s.settings.asr_installing.then(|| {
            Progress::new(s.settings.asr_install_pct)
                .show_info(true)
                .build(ui)
        }))
        .children(s.settings.asr_install_stage.as_deref().map(|stage| {
            text(stage)
                .font(theme.font_sm())
                .color(theme.color_text_secondary)
                .wrap()
        }))
        .children(s.settings.asr_install_notice.as_ref().map(|(ok, msg)| {
            Alert::new(msg)
                .key("set-asr-install-notice")
                .alert_type(if *ok {
                    AlertType::Success
                } else {
                    AlertType::Warning
                })
                .show_icon(true)
                .build(ui)
        }))
        .children(
            s.settings
                .homebrew_whisper_notice
                .as_ref()
                .map(|(ok, msg)| {
                    Alert::new(msg)
                        .key("set-homebrew-whisper-notice")
                        .alert_type(if *ok {
                            AlertType::Success
                        } else {
                            AlertType::Warning
                        })
                        .show_icon(true)
                        .build(ui)
                }),
        )
        .children(small_timeout_hint)
        .child(
            text(
                "支持 tiny.en（约 74 MB）、base.en（约 141 MB，默认）、small.en（约 465 MB）三档经 SHA-256 与 GGML 头校验的官方模型；仅点击「下载并应用」且校验全部通过后才会把本地模型路径切到 assets/asr/models/ 下的对应文件（保留其他已下载档位，不覆盖自定义路径直到显式应用）。机器路径仅写入 config.toml，绝不入库或进入备份。",
            )
            .font(theme.font_sm())
            .color(theme.color_text_secondary)
            .wrap(),
        )
}
