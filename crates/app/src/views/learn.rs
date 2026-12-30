use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    CefrLevel, UnitOrigin, UnitStage, compute_daily_goal_progress_with_boundary, goal_tag_label_zh,
};
use rune::{El, TextStyle, col, el, row, text};

use crate::events::AsyncStatus;
use crate::state::{AppState, GrowthTab, now_utc_ms};
use crate::state_phonetics::PhoneticsSubTab;
use crate::views::common::{KpiItem, elevated_card, elevated_card_pad, kpi_row, page, soft_shadow};
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let rec_unit = s.recommended_unit();
    let vocab_est = s.estimated_vocab();
    let due_count = s.plan.due_cards.len();
    let completed_count = s.completed_units_count();
    let unresolved_count = s.mistakes.items.iter().filter(|m| !m.resolved).count();
    let unit_progress_vec: Vec<_> = s.curriculum.unit_progress.values().cloned().collect();
    let word_states_vec: Vec<_> = s.word_states().values().cloned().collect();
    let now_ms = now_utc_ms();
    let goal = compute_daily_goal_progress_with_boundary(
        now_ms,
        &s.profile,
        &s.reviews,
        &s.practice.speaking_sessions,
        &s.practice.shadowing_attempts,
        &unit_progress_vec,
        &word_states_vec,
        s.today_active_study_ms(now_ms),
        s.current_day_boundary(),
    );

    let show_phonetics_kickstart = !s.profile.phonetics_onboarding_done
        && (s.profile.cefr_level == CefrLevel::A1 || s.practice.phonetics.kickstart_opted_in);
    let phonetics_kickstart = show_phonetics_kickstart.then(|| {
        let mastered = s.practice.phonetics.mastered_count();
        let pct = (mastered as f32 / 48.0 * 100.0).clamp(0.0, 100.0);
        elevated_card_pad(
            Card::new().key("learn-phonetics-kickstart").child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(16.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(6.0)
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        Tag::new("零基础发音入门")
                                            .color(TagColor::Processing)
                                            .build(ui),
                                    )
                                    .child(
                                        text(format!("已掌握 {mastered} / 48 音标"))
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary),
                                    ),
                            )
                            .child(
                                text("推荐起步路线：音标与辨音 → 单词 → 句子 → 引导课")
                                    .font(theme.font_lg_strong())
                                    .color(theme.color_text),
                            )
                            .child(
                                Progress::new(pct)
                                    .line_size(240.0, 6.0)
                                    .show_info(false)
                                    .build(ui),
                            ),
                    )
                    .child(
                        row()
                            .shrink_by(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                Button::new("进入音标与辨音")
                                    .key("learn-kickstart-open-phonetics")
                                    .primary()
                                    .on_press(|st: &mut AppState| {
                                        st.open_phonetics_sub_tab(PhoneticsSubTab::Chart);
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("5 题难点快测")
                                    .key("learn-kickstart-open-diag")
                                    .on_press(|st: &mut AppState| {
                                        st.start_phonetics_diagnostic(false);
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("已完成 / 跳过")
                                    .key("learn-kickstart-dismiss")
                                    .on_press(|st: &mut AppState| {
                                        st.mark_phonetics_onboarding_done(true);
                                    })
                                    .build(ui),
                            ),
                    ),
            ),
            18.0,
            ui,
        )
    });

    let hero = elevated_card_pad(
        Card::new().key("learn-hero-card").child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(20.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    Tag::new(s.profile.cefr_level.label_zh())
                                        .color(cefr_tag_color(s.profile.cefr_level))
                                        .build(ui),
                                )
                                .child(
                                    text(format!("估算词汇量约 {vocab_est} 词"))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary),
                                ),
                        )
                        .child(
                            text(
                                rec_unit
                                    .as_ref()
                                    .map(|u| format!("今日推荐：{}", u.title))
                                    .unwrap_or_else(|| "全部推荐单元已完成".to_owned()),
                            )
                            .font(TextStyle::new(20.0, 600.0).lh(28.0))
                            .color(theme.color_text)
                            .wrap(),
                        )
                        .child(
                            Paragraph::new(
                                rec_unit
                                    .as_ref()
                                    .map(|u| {
                                        format!(
                                            "{} · 预计 {} 分钟（热身复习 → 听读 → 核心词 → 练习 → 开口）",
                                            u.summary, u.est_minutes
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        "可切换到更高 CEFR 阶段，或用下方 AI 定制一节新课。".to_owned()
                                    }),
                            )
                            .secondary()
                            .build(ui),
                        ),
                )
                .child(
                    row()
                        .shrink_by(0.0)
                        .gap(10.0)
                        .center_y()
                        .children(rec_unit.as_ref().map(|u| {
                            let uid = u.id.clone();
                            Button::new("继续今日学习")
                                .key("learn-primary-cta")
                                .primary()
                                .size(ComponentSize::Large)
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(move |st: &mut AppState| st.start_guided_session(&uid))
                                .build(ui)
                        }))
                        .children((due_count > 0).then(|| {
                            Button::new(format!("复习到期卡 ({due_count})"))
                                .key("learn-review-queue-btn")
                                .on_press(|st: &mut AppState| st.start_review_queue())
                                .build(ui)
                        })),
                ),
        ),
        24.0,
        ui,
    );

    let daily_goal_card = {
        let mastered_ph = s.practice.phonetics.mastered_count();
        let total_ph = s.phoneme_catalog().len().max(48);
        let shadow_total = s.practice.shadowing_attempts.len();

        let status_tag = if goal.goal_reached {
            Tag::new("今日已达标").color(TagColor::Success).build(ui)
        } else {
            Tag::new(format!("综合 {:.0}%", goal.overall_pct))
                .color(TagColor::Processing)
                .build(ui)
        };

        let bottom_actions = (unresolved_count > 0 || !show_phonetics_kickstart).then(|| {
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(12.0)
                .child(if unresolved_count > 0 {
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(Tag::new("待巩固").color(TagColor::Warning).build(ui))
                        .child(
                            Button::new(format!("错题 {unresolved_count} 条 · 立即回炉"))
                                .key("learn-mistake-remediation-btn")
                                .size(ComponentSize::Small)
                                .icon(&icons::BOOK)
                                .on_press(|st: &mut AppState| st.open_mistake_remediation())
                                .build(ui),
                        )
                } else {
                    el()
                })
                .children((!show_phonetics_kickstart).then(|| {
                    row()
                        .key("learn-phonetics-progress-strip")
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(format!(
                                "48 音标掌握 {mastered_ph}/{total_ph} · 跟读 {shadow_total} 次"
                            ))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary),
                        )
                        .child(
                            Button::new("音标与辨音")
                                .key("learn-strip-open-phonetics")
                                .size(ComponentSize::Small)
                                .text_btn()
                                .on_press(|st: &mut AppState| {
                                    st.open_phonetics_sub_tab(PhoneticsSubTab::Chart);
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new("跟读对比")
                                .key("learn-strip-open-shadowing")
                                .size(ComponentSize::Small)
                                .text_btn()
                                .on_press(|st: &mut AppState| {
                                    st.open_phonetics_sub_tab(PhoneticsSubTab::Shadowing);
                                })
                                .build(ui),
                        )
                }))
        });

        elevated_card_pad(
            Card::new()
                .key("learn-daily-goal-card")
                .title("今日学习目标")
                .extra(
                    row().gap(8.0).center_y().child(status_tag).child(
                        Button::new("调整目标")
                            .key("learn-goal-settings-btn")
                            .size(ComponentSize::Small)
                            .text_btn()
                            .on_press(|st: &mut AppState| st.open_growth(GrowthTab::Settings))
                            .build(ui),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(14.0)
                        .child(
                            Row::new()
                                .gutter(20.0, 12.0)
                                .cols([
                                    Col::new(
                                        12,
                                        col()
                                            .w_full()
                                            .gap(4.0)
                                            .child(
                                                row()
                                                    .w_full()
                                                    .justify_between()
                                                    .child(Text::new("今日学习时长").build(ui))
                                                    .child(
                                                        Text::new(format!(
                                                            "{:.1} / {} 分钟",
                                                            goal.active_minutes_today,
                                                            goal.target_minutes
                                                        ))
                                                        .secondary()
                                                        .build(ui),
                                                    ),
                                            )
                                            .child(
                                                Progress::new(goal.minutes_pct)
                                                    .stroke_color(theme.primary.base)
                                                    .show_info(false)
                                                    .build(ui),
                                            )
                                            .child(
                                                text(format!(
                                                    "今日复习 {} 次 · 开口/跟读 {} 次",
                                                    goal.reviews_today, goal.speaking_today
                                                ))
                                                .font(theme.font_sm())
                                                .color(theme.color_text_tertiary),
                                            )
                                            .child(
                                                el().key("learn-active-time-hint").w_full().child(
                                                    text("前台活跃计时：切后台或超 3 分钟无输入/点击不计时")
                                                        .font(theme.font_sm())
                                                        .color(theme.color_text_tertiary)
                                                        .wrap(),
                                                ),
                                            ),
                                    ),
                                    Col::new(
                                        12,
                                        col()
                                            .w_full()
                                            .gap(4.0)
                                            .child(
                                                row()
                                                    .w_full()
                                                    .justify_between()
                                                    .child(Text::new("今日词态目标").build(ui))
                                                    .child(
                                                        Text::new(format!(
                                                            "{} / {} 词",
                                                            goal.words_practiced_today,
                                                            goal.target_new_words
                                                        ))
                                                        .secondary()
                                                        .build(ui),
                                                    ),
                                            )
                                            .child(
                                                Progress::new(goal.words_pct)
                                                    .stroke_color(theme.success.base)
                                                    .show_info(false)
                                                    .build(ui),
                                            )
                                            .child(
                                                text("背词书或分级精读标词自动计入")
                                                    .font(theme.font_sm())
                                                    .color(theme.color_text_tertiary),
                                            ),
                                    ),
                                ])
                                .build(ui),
                        )
                        .children(bottom_actions),
                ),
            18.0,
            ui,
        )
    };

    let kpis = kpi_row(
        ui,
        vec![
            KpiItem {
                label: "估算词汇量",
                value: vocab_est.to_string(),
                hint: Some("随阅读与词书自动更新"),
                icon: &icons::BOOK,
                accent_bg: theme.primary.bg,
                accent_fg: theme.primary.base,
            },
            KpiItem {
                label: "待复习卡片",
                value: due_count.to_string(),
                hint: Some("FSRS 间隔重复"),
                icon: &icons::CLOCK_CIRCLE,
                accent_bg: theme.warning.bg,
                accent_fg: theme.warning.base,
            },
            KpiItem {
                label: "已完成单元",
                value: format!(
                    "{completed_count} / {}",
                    s.curriculum.curriculum_units.len()
                ),
                hint: Some("内置 + AI 定制课"),
                icon: &icons::CHECK_CIRCLE,
                accent_bg: theme.success.bg,
                accent_fg: theme.success.base,
            },
            KpiItem {
                label: "连续学习",
                value: format!("{} 天", s.stats.streak_days),
                hint: Some("今日已复习记录"),
                icon: &icons::FIRE,
                accent_bg: theme.info.bg,
                accent_fg: theme.info.base,
            },
        ],
    );

    // Filter pills for unit roadmap.
    let active_filter = s.curriculum.roadmap_cefr_filter;
    let mut filter_row = row().gap(8.0).center_y();
    filter_row = filter_row.child(
        CheckableTag::new("roadmap-filter-all", "全部阶段", active_filter.is_none())
            .on_change(|st: &mut AppState| st.curriculum.roadmap_cefr_filter = None)
            .build(ui),
    );
    for lvl in CefrLevel::ALL {
        filter_row = filter_row.child(
            CheckableTag::new(
                format!("roadmap-filter-{}", lvl.as_str()),
                lvl.as_str(),
                active_filter == Some(lvl),
            )
            .on_change(move |st: &mut AppState| st.curriculum.roadmap_cefr_filter = Some(lvl))
            .build(ui),
        );
    }

    let visible_units: Vec<_> = s
        .curriculum
        .curriculum_units
        .iter()
        .filter(|u| active_filter.is_none_or(|lvl| u.cefr == lvl))
        .collect();

    let unit_cols = visible_units.into_iter().enumerate().map(|(idx, unit)| {
        let prog = s.curriculum.unit_progress.get(&unit.id);
        let stage = prog.map(|p| p.stage).unwrap_or(UnitStage::NotStarted);
        let best_score = prog.and_then(|p| p.best_score);
        let status_color = match stage {
            UnitStage::Completed => TagColor::Success,
            UnitStage::InProgress => TagColor::Processing,
            UnitStage::NotStarted => TagColor::Default,
        };
        let cta_label = match stage {
            UnitStage::Completed => "重新练习",
            UnitStage::InProgress => "继续学习",
            UnitStage::NotStarted => "开始学习",
        };
        let uid = unit.id.clone();

        let card = soft_shadow(
            el().key(format!("roadmap-unit-{}", unit.id))
                .w_full()
                .radius(12.0)
                .fill(theme.color_bg_container)
                .border(
                    1.0,
                    if stage == UnitStage::Completed {
                        theme.success.border
                    } else {
                        theme.color_border_secondary
                    },
                )
                .padding(18.0)
                .child(
                    col()
                        .w_full()
                        .gap(10.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .child(
                                    row()
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            Tag::new(unit.cefr.as_str())
                                                .color(cefr_tag_color(unit.cefr))
                                                .build(ui),
                                        )
                                        .children((unit.origin == UnitOrigin::AiGenerated).then(
                                            || {
                                                Tag::new("AI 定制")
                                                    .color(TagColor::Custom(hex(0xC41D7F)))
                                                    .build(ui)
                                            },
                                        ))
                                        .child(
                                            Tag::new(stage.label_zh())
                                                .color(status_color)
                                                .build(ui),
                                        ),
                                )
                                .child(
                                    text(format!("#{} · {} 分钟", idx + 1, unit.est_minutes))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_tertiary),
                                ),
                        )
                        .child(
                            text(&unit.title)
                                .font(theme.font_lg_strong())
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .child(
                            text(&unit.summary)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap(),
                        )
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .child(
                                    text(
                                        best_score
                                            .map(|sc| format!("最高分 {sc}%"))
                                            .unwrap_or_else(|| {
                                                format!(
                                                    "目标：{}",
                                                    goal_tag_label_zh(&unit.goal_tag)
                                                )
                                            }),
                                    )
                                    .font(theme.font_sm())
                                    .color(theme.color_text_tertiary),
                                )
                                .child({
                                    let mut btn = Button::new(cta_label)
                                        .key(format!("roadmap-start-{}", unit.id))
                                        .size(ComponentSize::Small)
                                        .on_press(move |st: &mut AppState| {
                                            st.start_guided_session(&uid);
                                        });
                                    if stage == UnitStage::NotStarted {
                                        btn = btn.primary();
                                    }
                                    btn.build(ui)
                                }),
                        ),
                ),
            theme,
        );
        Col::new(12, card)
    });

    let roadmap = elevated_card(
        Card::new()
            .key("learn-roadmap-card")
            .title("分级课程路线图")
            .extra(filter_row)
            .child(Row::new().gutter(16.0, 16.0).cols(unit_cols).build(ui)),
        ui,
    );

    let ai_status_view = match &s.curriculum.custom_unit_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
        AsyncStatus::Ready(u) => {
            let uid = u.id.clone();
            Some(
                Alert::new(format!("定制课已就绪：{}", u.title))
                    .key("ai-unit-ready")
                    .alert_type(AlertType::Success)
                    .show_icon(true)
                    .action(
                        Button::new("立即学习")
                            .key("ai-unit-open-btn")
                            .primary()
                            .size(ComponentSize::Small)
                            .on_press(move |st: &mut AppState| st.start_guided_session(&uid))
                            .build(ui),
                    )
                    .build(ui),
            )
        }
        AsyncStatus::Error { message, retryable } => {
            let mut alert = Alert::new(message)
                .key("ai-unit-err")
                .alert_type(AlertType::Warning)
                .show_icon(true);
            if *retryable {
                alert = alert.action(
                    Button::new("重试")
                        .key("ai-unit-retry")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| {
                            let topic = st.curriculum.custom_unit_prompt_edit.text.clone();
                            st.request_generate_custom_unit(topic);
                        })
                        .build(ui),
                );
            } else {
                alert = alert.action(
                    Button::new("前往设置")
                        .key("ai-unit-go-settings")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.open_growth(GrowthTab::Settings))
                        .build(ui),
                );
            }
            Some(alert.build(ui))
        }
    };

    let ai_card = elevated_card(
        Card::new()
            .key("learn-ai-custom-card")
            .title("AI 一句话定制课")
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        Paragraph::new("输入任何你想练的真实场景，AI 会结合你的 CEFR 等级与近期错题生成一节包含双语文本、核心词组、练习题与开口提示的微课。")
                            .secondary()
                            .build(ui),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(10.0)
                            .center_y()
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    Input::new("ai-custom-topic-input", &s.curriculum.custom_unit_prompt_edit)
                                        .placeholder("例如：下周全英文产品评审汇报 / 酒店办理入住与换房")
                                        .on_edit(|st: &mut AppState| &mut st.curriculum.custom_unit_prompt_edit)
                                        .on_submit(|st: &mut AppState, _| {
                                            let topic = st.curriculum.custom_unit_prompt_edit.text.clone();
                                            st.request_generate_custom_unit(topic);
                                        })
                                        .build(ui),
                                ),
                            )
                            .child(
                                Button::new("生成今日定制课")
                                    .key("ai-custom-gen-btn")
                                    .primary()
                                    .disabled(s.curriculum.custom_unit_status.is_loading())
                                    .on_press(|st: &mut AppState| {
                                        let topic = st.curriculum.custom_unit_prompt_edit.text.clone();
                                        st.request_generate_custom_unit(topic);
                                    })
                                    .build(ui),
                            ),
                    )
                    .children(ai_status_view),
            ),
        ui,
    );

    let body = col()
        .w_full()
        .gap(22.0)
        .children(phonetics_kickstart)
        .child(hero)
        .child(daily_goal_card)
        .child(kpis)
        .child(roadmap)
        .child(ai_card);
    page(
        ui,
        Some("每天 15 分钟 · 零配置即学".to_owned()),
        "学习",
        Some("按你的阶段自动衔接热身复习、分级听读、词汇巩固与开口表达".to_owned()),
        None,
        body,
    )
}
