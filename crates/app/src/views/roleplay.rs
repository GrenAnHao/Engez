use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{CefrLevel, DialogueRole, LearnerGoal, ShadowingSourceKind};
use rune::{El, TextStyle, col, el, row, text};

use crate::events::AsyncStatus;
use crate::state::{AppState, GrowthTab};
use crate::views::common::{
    elevated_card, elevated_card_pad, page, render_recording_level_meter, soft_shadow,
};
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let has_ai = s.ai.has_api_key();

    let filtered_scenarios: Vec<_> = s
        .roleplay_scenarios
        .iter()
        .filter(|sc| s.roleplay.cefr_filter.is_none_or(|c| sc.cefr == c))
        .filter(|sc| s.roleplay.goal_filter.is_none_or(|g| sc.goal_tag == g))
        .collect();

    let mut cefr_filters = row().gap(6.0).center_y();
    cefr_filters = cefr_filters.child(
        CheckableTag::new("rp-cefr-all", "全部等级", s.roleplay.cefr_filter.is_none())
            .on_change(|st: &mut AppState| st.roleplay.cefr_filter = None)
            .build(ui),
    );
    for lvl in CefrLevel::ALL {
        cefr_filters = cefr_filters.child(
            CheckableTag::new(
                format!("rp-cefr-{}", lvl.as_str()),
                lvl.as_str(),
                s.roleplay.cefr_filter == Some(lvl),
            )
            .on_change(move |st: &mut AppState| st.roleplay.cefr_filter = Some(lvl))
            .build(ui),
        );
    }

    let mut goal_filters = row().gap(6.0).center_y();
    goal_filters = goal_filters.child(
        CheckableTag::new("rp-goal-all", "全部目标", s.roleplay.goal_filter.is_none())
            .on_change(|st: &mut AppState| st.roleplay.goal_filter = None)
            .build(ui),
    );
    for goal in LearnerGoal::ALL {
        goal_filters = goal_filters.child(
            CheckableTag::new(
                format!("rp-goal-{}", goal.as_str()),
                goal.label_zh(),
                s.roleplay.goal_filter == Some(goal),
            )
            .on_change(move |st: &mut AppState| st.roleplay.goal_filter = Some(goal))
            .build(ui),
        );
    }

    let active_sc = s.active_roleplay_scenario().cloned();
    let scenario_cols = filtered_scenarios.into_iter().take(12).map(|sc| {
        let selected = active_sc.as_ref().is_some_and(|a| a.id == sc.id);
        let sc_id = sc.id.clone();
        let card = soft_shadow(
            el().key(format!("rp-sc-{}", sc.id))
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
                .cursor(rune::Cursor::Pointer)
                .on_press(move |st: &mut AppState| st.start_roleplay_scenario(sc_id.clone()))
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(8.0)
                                .child(
                                    Tag::new(sc.cefr.as_str())
                                        .color(cefr_tag_color(sc.cefr))
                                        .build(ui),
                                )
                                .child(
                                    Tag::new(sc.goal_tag.label_zh())
                                        .color(TagColor::Default)
                                        .build(ui),
                                ),
                        )
                        .child(
                            text(&sc.title)
                                .font(theme.font_strong())
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .child(
                            text(&sc.setting)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap(),
                        ),
                ),
            theme,
        );
        Col::new(12, card)
    });

    let browser_card = elevated_card(
        Card::new()
            .key("rp-browser-card")
            .title(format!(
                "情景剧本库（共 {} 个）",
                s.roleplay_scenarios.len()
            ))
            .child(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(cefr_filters)
                    .child(goal_filters)
                    .child(Row::new().gutter(12.0, 12.0).cols(scenario_cols).build(ui)),
            ),
        ui,
    );

    let offline_banner = (!has_ai).then(|| {
        Alert::new("尚未配置 AI API Key：已自动开启离线跟读模式（可使用全部情景句型、本地 TTS 示范与录音回放）。配置 API Key 后即可解锁多轮 AI 角色扮演与表达纠错。")
            .key("rp-offline-banner")
            .alert_type(AlertType::Info)
            .show_icon(true)
            .action(
                Button::new("前往设置")
                    .key("rp-go-settings")
                    .size(ComponentSize::Small)
                    .on_press(|st: &mut AppState| st.open_growth(GrowthTab::Settings))
                    .build(ui),
            )
            .build(ui)
    });

    let conversation_card = active_sc.map(|sc| {
        let header_extra = row()
            .gap(8.0)
            .center_y()
            .child(Text::new("显示译文").secondary().build(ui))
            .child(
                Switch::new("rp-trans-switch", s.roleplay.show_translation)
                    .on_change(|st: &mut AppState| {
                        st.roleplay.show_translation = !st.roleplay.show_translation;
                    })
                    .build(ui),
            )
            .child(
                Button::new("重新开局")
                    .key("rp-restart-btn")
                    .size(ComponentSize::Small)
                    .on_press({
                        let id = sc.id.clone();
                        move |st: &mut AppState| st.start_roleplay_scenario(id.clone())
                    })
                    .build(ui),
            );

        let turns_view = if s.roleplay.turns.is_empty() {
            let start_tts = sc.starter_line.clone();
            col().gap(10.0).child(
                el().w_full()
                    .radius(10.0)
                    .fill(theme.color_fill_quaternary)
                    .padding(14.0)
                    .child(
                        col()
                            .w_full()
                            .gap(6.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .center_y()
                                    .child(Tag::new(&sc.ai_role).color(TagColor::Processing).build(ui))
                                    .child(
                                        Button::new("播放开场")
                                            .key("rp-starter-tts")
                                            .text_btn()
                                            .size(ComponentSize::Small)
                                            .icon(&icons::PLAY_CIRCLE)
                                            .on_press(move |st: &mut AppState| {
                                                st.speak_english(&start_tts);
                                            })
                                            .build(ui),
                                    ),
                            )
                            .child(
                                text(&sc.starter_line)
                                    .font(theme.font_base())
                                    .color(theme.color_text)
                                    .wrap(),
                            )
                            .children(s.roleplay.show_translation.then(|| {
                                text(&sc.starter_translation)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .wrap()
                            })),
                    ),
            )
        } else {
            col().w_full().gap(10.0).children(s.roleplay.turns.iter().enumerate().map(|(ti, t)| {
                let is_user = t.role == DialogueRole::User;
                let tts_txt = t.text.clone();
                el().w_full()
                    .radius(10.0)
                    .fill(if is_user {
                        theme.primary.bg
                    } else {
                        theme.color_fill_quaternary
                    })
                    .padding(14.0)
                    .child(
                        col()
                            .w_full()
                            .gap(6.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .center_y()
                                    .child(
                                        Tag::new(if is_user { "你" } else { "AI 教练" })
                                            .color(if is_user {
                                                TagColor::Processing
                                            } else {
                                                TagColor::Success
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new("朗读")
                                            .key(format!("rp-turn-tts-{ti}"))
                                            .text_btn()
                                            .size(ComponentSize::Small)
                                            .icon(&icons::PLAY_CIRCLE)
                                            .on_press(move |st: &mut AppState| {
                                                st.speak_english(&tts_txt);
                                            })
                                            .build(ui),
                                    ),
                            )
                            .child(
                                text(&t.text)
                                    .font(theme.font_base())
                                    .color(theme.color_text)
                                    .wrap(),
                            )
                            .children(
                                (s.roleplay.show_translation && t.translation.is_some()).then(|| {
                                    text(t.translation.as_deref().unwrap_or_default())
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .wrap()
                                }),
                            ),
                    )
            }))
        };

        let feedback_panel = match &s.roleplay.reply_status {
            AsyncStatus::Idle => None,
            AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
            AsyncStatus::Error { message, retryable } => Some(
                Alert::new(message)
                    .key("rp-reply-err")
                    .alert_type(if *retryable {
                        AlertType::Error
                    } else {
                        AlertType::Warning
                    })
                    .show_icon(true)
                    .build(ui),
            ),
            AsyncStatus::Ready(reply) => {
                let mut fb = col().w_full().gap(10.0);
                if let Some(ref rewrite) = reply.natural_rewrite {
                    fb = fb.child(
                        Alert::new(format!("更自然的说法：{rewrite}"))
                            .alert_type(AlertType::Success)
                            .show_icon(true)
                            .build(ui),
                    );
                }
                if !reply.issues.is_empty() {
                    fb = fb.child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                text("表达与语法建议（不做音素评分，最多 3 条）")
                                    .font(theme.font_strong())
                                    .color(theme.color_text),
                            )
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(Text::new("同步生成口语卡").secondary().build(ui))
                                    .child(
                                        Switch::new(
                                            "rp-issue-card-toggle",
                                            s.roleplay.create_card_with_issue,
                                        )
                                        .on_change(|st: &mut AppState| {
                                            st.roleplay.create_card_with_issue =
                                                !st.roleplay.create_card_with_issue;
                                        })
                                        .build(ui),
                                    ),
                            ),
                    );
                    for (ii, issue) in reply.issues.iter().take(3).enumerate() {
                        let key = format!("{}|{}", issue.original, issue.corrected);
                        let saved = s.roleplay.saved_issue_keys.contains(&key);
                        let issue_clone = issue.clone();
                        fb = fb.child(
                            el().w_full()
                                .radius(8.0)
                                .fill(theme.warning.bg)
                                .border(1.0, theme.warning.border)
                                .padding(12.0)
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
                                                .gap(4.0)
                                                .child(
                                                    text(format!(
                                                        "{}  →  {}",
                                                        issue.original, issue.corrected
                                                    ))
                                                    .font(theme.font_strong())
                                                    .color(theme.color_text)
                                                    .wrap(),
                                                )
                                                .child(
                                                    text(format!(
                                                        "[{}] {}",
                                                        issue.error_type, issue.explanation
                                                    ))
                                                    .font(theme.font_sm())
                                                    .color(theme.color_text_secondary)
                                                    .wrap(),
                                                ),
                                        )
                                        .child(
                                            el().shrink_by(0.0).child(
                                                Button::new(if saved {
                                                    "已保存"
                                                } else {
                                                    "保存到错题本"
                                                })
                                                .key(format!("rp-save-issue-{ii}"))
                                                .size(ComponentSize::Small)
                                                .disabled(saved)
                                                .on_press(move |st: &mut AppState| {
                                                    let create_card =
                                                        st.roleplay.create_card_with_issue;
                                                    st.save_roleplay_issue_to_mistake(
                                                        issue_clone.clone(),
                                                        create_card,
                                                    );
                                                })
                                                .build(ui),
                                            ),
                                        ),
                                ),
                        );
                    }
                }
                if !reply.next_turn_hints.is_empty() {
                    let hint_chips = reply.next_turn_hints.iter().enumerate().map(|(hi, h)| {
                        let h_txt = h.clone();
                        Button::new(h)
                            .key(format!("rp-hint-{hi}"))
                            .size(ComponentSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.roleplay.input_edit = rune::TextEdit::new(&h_txt);
                            })
                            .build(ui)
                    });
                    fb = fb.child(
                        col()
                            .gap(6.0)
                            .child(Text::new("下一句回复提示（点击填入）：").secondary().build(ui))
                            .child(
                                Flex::new()
                                    .wrap(true)
                                    .gap(FlexGap::Px(8.0))
                                    .children(hint_chips)
                                    .build(ui),
                            ),
                    );
                }
                Some(fb)
            }
        };

        let offline_shadow_box = (!has_ai).then(|| {
            col()
                .w_full()
                .gap(8.0)
                .child(Divider::new().build(ui))
                .child(
                    text("离线跟读句型（点播示范 + 本地录音）")
                        .font(theme.font_strong())
                        .color(theme.color_text),
                )
                .children(sc.offline_shadow_lines.iter().enumerate().map(|(li, line)| {
                    let tts_l = line.clone();
                    el().w_full()
                        .radius(8.0)
                        .fill(theme.color_fill_quaternary)
                        .padding(10.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(10.0)
                                .child(
                                    el().grow(1.0).min_w(0.0).child(
                                        text(line)
                                            .font(theme.font_base())
                                            .color(theme.color_text)
                                            .wrap(),
                                    ),
                                )
                                .child(
                                    row()
                                        .shrink_by(0.0)
                                        .gap(6.0)
                                        .child(
                                            Button::new("示范")
                                                .key(format!("rp-shadow-tts-{li}"))
                                                .size(ComponentSize::Small)
                                                .icon(&icons::PLAY_CIRCLE)
                                                .on_press(move |st: &mut AppState| {
                                                    st.speak_english(&tts_l)
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("送去跟读对比")
                                                .key(format!("rp-shadow-send-{li}"))
                                                .size(ComponentSize::Small)
                                                .text_btn()
                                                .icon(&icons::AUDIO)
                                                .on_press({
                                                    let send_txt = line.clone();
                                                    move |st: &mut AppState| {
                                                        st.open_shadowing_with_target(
                                                            ShadowingSourceKind::Roleplay,
                                                            send_txt.clone(),
                                                            None,
                                                            None,
                                                            None,
                                                        );
                                                    }
                                                })
                                                .build(ui),
                                        ),
                                ),
                        )
                }))
        });

        let input_bar = row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(
                el().grow(1.0).min_w(0.0).child(
                    Input::new("rp-input", &s.roleplay.input_edit)
                        .placeholder(if has_ai {
                            "输入你的英文回复，或点击右侧录音发言..."
                        } else {
                            "离线跟读模式：录音自测或配置 AI 开启多轮对话"
                        })
                        .on_edit(|st: &mut AppState| &mut st.roleplay.input_edit)
                        .on_submit(|st: &mut AppState, _| {
                            let msg = st.roleplay.input_edit.text.clone();
                            st.send_roleplay_turn(msg);
                        })
                        .build(ui),
                ),
            )
            .child(
                Button::new(if s.speaking_is_recording {
                    "停止录音"
                } else {
                    "录音"
                })
                .key("rp-rec-btn")
                .danger(true)
                .icon(&icons::AUDIO)
                .on_press(|st: &mut AppState| {
                    if st.speaking_is_recording {
                        let stop_res = st
                            .hybrid_audio
                            .lock()
                            .map_err(|e| e.to_string())
                            .and_then(|mut h| {
                                h.audio_mut().stop_recording().map_err(|e| e.to_string())
                            });
                        st.speaking_is_recording = false;
                        st.recorder_starting = false;
                        st.recording_level = 0.0;
                        match stop_res {
                            Ok(path) => {
                                st.roleplay.last_audio_path = Some(path.clone());
                                if st.ai.has_asr_backend() {
                                    st.transcribe_and_send_roleplay_audio(path);
                                } else if st.ai.has_api_key() {
                                    st.messages.info("录音完成，可回放自查或文字发送（当前接口不支持远端 Whisper，配置本地 whisper.cpp 后可自动转写）");
                                } else {
                                    st.messages.success("离线录音完成，可点击回放自查");
                                }
                            }
                            Err(e) => {
                                st.messages.warning(e);
                            }
                        }
                    } else if let Err(e) = st.paths.ensure_dirs() {
                        st.messages.warning(e.to_string());
                    } else {
                        let out = st.paths.next_recording_path();
                        let start_res = st
                            .hybrid_audio
                            .lock()
                            .map_err(|e| e.to_string())
                            .and_then(|mut h| {
                                h.audio_mut().start_recording(&out).map_err(|e| e.to_string())
                            });
                        match start_res {
                            Ok(()) => {
                                st.speaking_is_recording = true;
                            }
                            Err(e) => {
                                st.messages.warning(e);
                            }
                        }
                    }
                })
                .build(ui),
            )
            .children(s.roleplay.last_audio_path.clone().map(|p| {
                Button::new("回放")
                    .key("rp-replay-btn")
                    .on_press(move |st: &mut AppState| {
                        if let Ok(mut hybrid) = st.hybrid_audio.lock()
                            && hybrid.audio_mut().load_audio(&p).is_ok()
                        {
                            hybrid.audio_mut().play();
                            st.listening_is_playing = true;
                        }
                    })
                    .build(ui)
            }))
            .child(
                Button::new("发送")
                    .key("rp-send-btn")
                    .primary()
                    .disabled(s.roleplay.reply_status.is_loading())
                    .on_press(|st: &mut AppState| {
                        let msg = st.roleplay.input_edit.text.clone();
                        st.send_roleplay_turn(msg);
                    })
                    .build(ui),
            );

        elevated_card_pad(
            Card::new()
                .key("rp-conversation-card")
                .title(format!("{} · 你扮演 {}", sc.title, sc.user_role))
                .extra(header_extra)
                .child(
                    col()
                        .w_full()
                        .gap(14.0)
                        .child(
                            text(format!("场景：{}", sc.setting))
                                .font(TextStyle::new(13.0, 400.0).lh(20.0))
                                .color(theme.color_text_secondary)
                                .wrap(),
                        )
                        .child(turns_view)
                        .children(feedback_panel)
                        .children(offline_shadow_box)
                        .children(s.speaking_is_recording.then(|| {
                            render_recording_level_meter(
                                ui,
                                s.recording_level,
                                s.speaking_recording_elapsed_ms,
                            )
                        }))
                        .child(input_bar),
                ),
            20.0,
            ui,
        )
    });

    let mut content = col().w_full().gap(18.0);
    if let Some(b) = offline_banner {
        content = content.child(b);
    }
    if let Some(conv) = conversation_card {
        content = content.child(conv);
    }
    content = content.child(browser_card);

    page(
        ui,
        Some("专项练 · 真实情景表达".to_owned()),
        "情景口语",
        Some("30+ 内置真实情景；配 Key 解锁多轮 AI 对练与表达纠错，无 Key 也能完整跟读".to_owned()),
        None,
        content,
    )
}
