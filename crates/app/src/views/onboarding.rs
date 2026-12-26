use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{CefrLevel, LearnerGoal, PlacementQuestionKind, StageProfile};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::state::{AppState, NavRoute};
use crate::views::common::{elevated_card_pad, soft_shadow};
use crate::views::word_lookup::cefr_tag_color;

fn wordbook_title_for_stage<'a>(s: &'a AppState, stage: &StageProfile) -> &'a str {
    s.wordbooks
        .iter()
        .find(|w| w.slug == stage.default_wordbook_slug || w.id == stage.default_wordbook_slug)
        .map(|w| w.title.as_str())
        .unwrap_or(stage.default_wordbook_title_zh)
}

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let _theme = ui.theme();

    let header = col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(Tag::new("60 秒快速设置").color(TagColor::Processing).build(ui))
                .children(s.onboarding.retest_only.then(|| {
                    Tag::new("重新定级").color(TagColor::Warning).build(ui)
                })),
        )
        .child(Title::new("定制你的英语学习路线", 2).build(ui))
        .child(
            Paragraph::new("无需自己找资料。告诉我们你的目标与当前水平，立即解锁分级词书、精读、精听与口语情景。")
                .secondary()
                .build(ui),
        );

    let v1_banner = s.v1_upgrade_banner.then(|| {
        Alert::new("已保留你原有的所有词句、复习卡片、听写与错题记录；选择目标与水平即可开启 v2 分级路线。")
            .key("onboarding-v1-banner")
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui)
    });

    let steps = Steps::new(
        "onboarding-steps",
        s.onboarding.step,
        vec![
            StepItem::new("学习目标").description("可多选"),
            StepItem::new("英语水平").description("自选或 10 题测验"),
            StepItem::new("每日节奏").description("立即开练"),
        ],
    )
    .build(ui);

    let step_body = match s.onboarding.step {
        0 => render_goals_step(s, ui),
        1 => render_level_step(s, ui),
        _ => render_rhythm_step(s, ui),
    };

    col()
        .w_full()
        .gap(24.0)
        .child(header)
        .children(v1_banner)
        .child(elevated_card_pad(
            Card::new()
                .key("onboarding-card")
                .child(
                    col()
                        .w_full()
                        .gap(24.0)
                        .child(steps)
                        .child(Divider::new().build(ui))
                        .child(step_body),
                ),
            28.0,
            ui,
        ))
        .children(s.tts_state.notice.as_deref().map(|note| {
            Alert::new(note)
                .key("onboarding-tts-notice")
                .alert_type(AlertType::Warning)
                .show_icon(true)
                .build(ui)
        }))
}

fn render_goals_step(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let goal_cards = LearnerGoal::ALL.into_iter().map(|goal| {
        let selected = s.onboarding.selected_goals.contains(&goal);
        let desc = match goal {
            LearnerGoal::Daily => "轻松聊生活、点餐、闲聊与日常表达",
            LearnerGoal::Travel => "机场、酒店、问路、购物实用救急",
            LearnerGoal::Career => "会议、邮件、技术讨论与职场沟通",
            LearnerGoal::Exam => "高频核心词、阅读长难句与应试巩固",
            LearnerGoal::Immersion => "无痛过渡到英文播客、文章与原版内容",
        };
        let card = soft_shadow(
            el().key(format!("ob-goal-{}", goal.as_str()))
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
                .padding(16.0)
                .cursor(Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.toggle_onboarding_goal(goal))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(4.0)
                                .child(
                                    text(goal.label_zh())
                                        .font(theme.font_strong())
                                        .color(theme.color_text),
                                )
                                .child(
                                    text(desc)
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                ),
                        )
                        .children(selected.then(|| {
                            AntIcon::new(&icons::CHECK_CIRCLE)
                                .size(18.0)
                                .color(theme.primary.base)
                                .build(ui)
                        })),
                ),
            theme,
        );
        Col::new(12, card)
    });

    col()
        .w_full()
        .gap(20.0)
        .child(
            text("你最想先用英语解决哪些场景？（至少选 1 项）")
                .font(theme.font_lg_strong())
                .color(theme.color_text),
        )
        .child(Row::new().gutter(14.0, 14.0).cols(goal_cards).build(ui))
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(el())
                .child(
                    Button::new("下一步：确定英语水平")
                        .key("ob-step0-next")
                        .primary()
                        .size(ComponentSize::Large)
                        .on_press(|st: &mut AppState| st.onboarding.step = 1)
                        .build(ui),
                ),
        )
}

fn render_level_step(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let mode_switch = Segmented::new(
        "ob-level-mode",
        vec![
            SegmentedOption::new("self", "自选水平"),
            SegmentedOption::new("test", "10 题自适应定级测验"),
        ],
        if s.onboarding.mode_test { "test" } else { "self" },
    )
    .on_change::<AppState>(|st, val, _| {
        if val == "test" {
            st.start_placement_test(st.onboarding.retest_only);
        } else {
            st.onboarding.mode_test = false;
        }
    })
    .build(ui);

    let body = if !s.onboarding.mode_test {
        let level_cards = CefrLevel::ALL.into_iter().map(|lvl| {
            let selected = s.onboarding.selected_cefr == lvl;
            let stage = StageProfile::for_level(lvl);
            let card = soft_shadow(
                el().key(format!("ob-cefr-{}", lvl.as_str()))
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
                    .padding(14.0)
                    .cursor(Cursor::Pointer)
                    .on_press(move |st: &mut AppState| {
                        st.onboarding.selected_cefr = lvl;
                        st.onboarding.start_with_phonetics = lvl == CefrLevel::A1;
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .gap(12.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(4.0)
                                    .child(
                                        row()
                                            .gap(8.0)
                                            .center_y()
                                            .child(
                                                Tag::new(lvl.as_str())
                                                    .color(cefr_tag_color(lvl))
                                                    .build(ui),
                                            )
                                            .child(
                                                text(lvl.label_zh())
                                                    .font(theme.font_strong())
                                                    .color(theme.color_text),
                                            ),
                                    )
                                    .child(
                                        text(format!(
                                            "默认语速 {:.2}× · 推荐词书 {}",
                                            stage.default_rate,
                                            wordbook_title_for_stage(s, &stage)
                                        ))
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                    ),
                            )
                            .children(selected.then(|| {
                                AntIcon::new(&icons::CHECK_CIRCLE)
                                    .size(18.0)
                                    .color(theme.primary.base)
                                    .build(ui)
                            })),
                    ),
                theme,
            );
            card
        });
        col().w_full().gap(10.0).children(level_cards).child(
            el().key("ob-phonetics-opt-in")
                .w_full()
                .radius(10.0)
                .fill(if s.onboarding.start_with_phonetics {
                    theme.info.bg
                } else {
                    theme.color_bg_layout
                })
                .border(
                    1.0,
                    if s.onboarding.start_with_phonetics {
                        theme.info.base
                    } else {
                        theme.color_border_secondary
                    },
                )
                .padding(14.0)
                .cursor(Cursor::Pointer)
                .on_press(|st: &mut AppState| {
                    st.onboarding.start_with_phonetics = !st.onboarding.start_with_phonetics;
                })
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text("从零基础音标与辨音起步（推荐零基础/发音薄弱用户）")
                                        .font(theme.font_strong())
                                        .color(theme.color_text),
                                )
                                .child(
                                    text("在学习首页前置「音标 → 单词 → 引导课」入门卡，内置 48 真人音素与 8 组易混音训练。")
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap(),
                                ),
                        )
                        .child(
                            Tag::new(if s.onboarding.start_with_phonetics {
                                "已开启"
                            } else {
                                "点击开启"
                            })
                            .color(if s.onboarding.start_with_phonetics {
                                TagColor::Processing
                            } else {
                                TagColor::Default
                            })
                            .build(ui),
                        ),
                ),
        )
    } else if let Some(ref res) = s.onboarding.placement_result {
        let accuracy = if res.total_questions == 0 {
            0
        } else {
            (res.correct_count * 100) / res.total_questions
        };
        ResultView::new(
            ResultStatus::Success,
            format!("推荐起点：{}", res.recommended_level.label_zh()),
        )
        .key("ob-placement-result")
        .sub_title(format!(
            "答对 {}/{} 题（正确率 {accuracy}%）· 估算词汇量约 {} 词",
            res.correct_count, res.total_questions, res.estimated_vocab
        ))
            .extra(
                row()
                    .gap(10.0)
                    .child(
                        Button::new("重测一次")
                            .key("ob-retest-btn")
                            .on_press(|st: &mut AppState| {
                                st.start_placement_test(st.onboarding.retest_only);
                            })
                            .build(ui),
                    )
                    .child(
                        Button::new("顺手做 5 题发音难点快测（30 秒）")
                            .key("ob-placement-phonetics-diag")
                            .on_press(|st: &mut AppState| {
                                st.onboarding.start_with_phonetics = true;
                                st.complete_onboarding();
                                st.start_phonetics_diagnostic(false);
                            })
                            .build(ui),
                    )
                    .child(
                        Button::new("采纳该水平")
                            .key("ob-accept-result")
                            .primary()
                            .on_press(|st: &mut AppState| {
                                if st.onboarding.retest_only {
                                    st.complete_onboarding();
                                } else {
                                    st.onboarding.step = 2;
                                }
                            })
                            .build(ui),
                    ),
            )
            .build(ui)
    } else if let Some(q) = s
        .onboarding
        .placement_engine
        .as_ref()
        .and_then(|e| e.current_question())
    {
        let idx = s
            .onboarding
            .placement_engine
            .as_ref()
            .map(|e| e.answered_count() + 1)
            .unwrap_or(1);
        let total = s
            .onboarding
            .placement_engine
            .as_ref()
            .map(|e| e.total_questions())
            .unwrap_or(10);
        let audio_text = q.audio_text.clone();
        let kind_label = match q.kind {
            PlacementQuestionKind::Vocab => "词汇理解",
            PlacementQuestionKind::Listening => "听音辨义",
            PlacementQuestionKind::Context => "语境填空",
        };
        let opts = q.options.iter().enumerate().map(|(opt_idx, label)| {
            Button::new(format!("{}. {}", (b'A' + opt_idx as u8) as char, label))
                .key(format!("ob-q-{}-opt-{opt_idx}", q.id))
                .size(ComponentSize::Large)
                .block(true)
                .on_press(move |st: &mut AppState| st.answer_placement_question(opt_idx))
                .build(ui)
        });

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
                            .child(
                                Tag::new(format!("第 {idx} / {total} 题"))
                                    .color(TagColor::Processing)
                                    .build(ui),
                            )
                            .child(
                                Tag::new(q.cefr.as_str())
                                    .color(cefr_tag_color(q.cefr))
                                    .build(ui),
                            )
                            .child(Tag::new(kind_label).color(TagColor::Default).build(ui)),
                    )
                    .child(
                        Progress::new((idx as f32 / total as f32) * 100.0)
                            .line_size(140.0, 6.0)
                            .show_info(false)
                            .build(ui),
                    ),
            )
            .child(
                text(&q.prompt)
                    .font(TextStyle::new(18.0, 600.0).lh(28.0))
                    .color(theme.color_text)
                    .wrap(),
            )
            .children(audio_text.map(|txt| {
                row().child(
                    Button::new("播放本题语音")
                        .key(format!("ob-q-audio-{}", q.id))
                        .icon(&icons::PLAY_CIRCLE)
                        .on_press(move |st: &mut AppState| st.speak_english(&txt))
                        .build(ui),
                )
            }))
            .child(col().w_full().gap(10.0).children(opts))
    } else {
        Empty::new().simple(true).description("定级题库未就绪").build(ui)
    };

    col()
        .w_full()
        .gap(20.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("选择你的当前水平，或花 1 分钟完成自适应测验")
                        .font(theme.font_lg_strong())
                        .color(theme.color_text),
                )
                .child(mode_switch),
        )
        .child(body)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    Button::new(if s.onboarding.retest_only {
                        "取消返回设置"
                    } else {
                        "上一步"
                    })
                    .key("ob-step1-back")
                    .on_press(|st: &mut AppState| {
                        if st.onboarding.retest_only {
                            st.onboarding.retest_only = false;
                            st.navigate(NavRoute::GrowthSettings);
                        } else {
                            st.onboarding.step = 0;
                        }
                    })
                    .build(ui),
                )
                .children((!s.onboarding.mode_test).then(|| {
                    Button::new("下一步：每日时长")
                        .key("ob-step1-next")
                        .primary()
                        .size(ComponentSize::Large)
                        .on_press(|st: &mut AppState| st.onboarding.step = 2)
                        .build(ui)
                })),
        )
}

fn render_rhythm_step(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let stage = StageProfile::for_level(s.onboarding.selected_cefr);

    let min_opts = [10, 20, 30, 45].into_iter().map(|mins| {
        let selected = s.onboarding.daily_minutes == mins;
        let mut btn = Button::new(format!("{mins} 分钟"))
            .key(format!("ob-mins-{mins}"))
            .on_press(move |st: &mut AppState| st.onboarding.daily_minutes = mins);
        if selected {
            btn = btn.primary();
        }
        btn.build(ui)
    });

    let word_opts = [10, 15, 20, 30].into_iter().map(|n| {
        let selected = s.onboarding.daily_new_words == n;
        let mut btn = Button::new(format!("{n} 词/天"))
            .key(format!("ob-words-{n}"))
            .on_press(move |st: &mut AppState| st.onboarding.daily_new_words = n);
        if selected {
            btn = btn.primary();
        }
        btn.build(ui)
    });

    col()
        .w_full()
        .gap(20.0)
        .child(
            text("设定每天可以坚持的学习节奏")
                .font(theme.font_lg_strong())
                .color(theme.color_text),
        )
        .child(
            col()
                .gap(8.0)
                .child(Text::new("每日学习时长").secondary().build(ui))
                .child(row().gap(10.0).children(min_opts)),
        )
        .child(
            col()
                .gap(8.0)
                .child(Text::new("每日新词目标").secondary().build(ui))
                .child(row().gap(10.0).children(word_opts)),
        )
        .child(
            Alert::new(format!(
                "已为你匹配：{} · 默认语速 {:.2}× · 推荐词书 {} · 全部课程支持离线学习",
                s.onboarding.selected_cefr.label_zh(),
                stage.default_rate,
                wordbook_title_for_stage(s, &stage)
            ))
            .alert_type(AlertType::Success)
            .show_icon(true)
            .build(ui),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    Button::new("上一步")
                        .key("ob-step2-back")
                        .on_press(|st: &mut AppState| st.onboarding.step = 1)
                        .build(ui),
                )
                .child(
                    Button::new("开始我的学习路线")
                        .key("ob-complete-btn")
                        .primary()
                        .size(ComponentSize::Large)
                        .on_press(|st: &mut AppState| st.complete_onboarding())
                        .build(ui),
                ),
        )
}
