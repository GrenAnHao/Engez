use antd_rune::desktop::FilePicker;
use antd_rune::icons;
use antd_rune::prelude::*;
use rune::{El, TextStyle, col, el, row, text};
use uuid::Uuid;

use crate::events::ErrorScope;
use crate::state::AppState;
use crate::views::common::{elevated_card, elevated_card_pad, empty_block, page};
use crate::views::{right_panel, word_lookup};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();

    let article_materials: Vec<_> = s
        .practice
        .materials
        .iter()
        .filter(|m| m.raw_text.is_some())
        .collect();

    let extra = (!article_materials.is_empty()).then(|| {
        let options: Vec<SelectOption> = article_materials
            .iter()
            .map(|m| SelectOption::new(m.id.to_string(), m.title.clone()))
            .collect();
        let active_val = s.practice.active_material_id.map(|id| id.to_string());
        row()
            .gap(10.0)
            .center_y()
            .child(
                Select::new("reader-material-select", options)
                    .value(active_val.as_deref())
                    .width(260.0)
                    .on_choose::<AppState>(|st, val, _| {
                        if let Ok(id) = Uuid::parse_str(val) {
                            st.practice.active_material_id = Some(id);
                            st.practice.selection_popover_open = false;
                            st.lexicon.reader_lookup_popover = None;
                        }
                    })
                    .build(ui),
            )
            .children(s.practice.active_material_id.into_iter().map(|mid| {
                antd_rune::feedback::Popconfirm::uncontrolled(
                    format!("reader-delete-material-pop-{}", mid),
                    "删除当前阅读材料？",
                    Button::new("删除材料")
                        .key(format!("reader-delete-material-btn-{}", mid))
                        .size(ComponentSize::Small)
                        .text_btn()
                        .danger(true)
                        .build(ui),
                )
                .description(
                    "将删除该材料正文与关联字幕片段；已收藏的词句与复习卡片会保留（来源置空）。",
                )
                .ok_text("删除")
                .cancel_text("取消")
                .ok_danger(true)
                .disabled(s.backup.pending_deletions > 0)
                .on_confirm(move |st: &mut AppState, _tx| st.request_delete_material(mid))
                .build(ui)
            }))
            .child(
                Button::new(if s.practice.reader_import_open {
                    "收起新建"
                } else {
                    "新建材料"
                })
                .key("reader-toggle-import")
                .primary()
                .icon(&icons::PLUS)
                .on_press(|st: &mut AppState| {
                    st.practice.reader_import_open = !st.practice.reader_import_open
                })
                .build(ui),
            )
    });

    let show_import = article_materials.is_empty() || s.practice.reader_import_open;
    let import_card = show_import.then(|| {
        elevated_card(
            Card::new()
                .key("reader-import-card")
                .title("创建或导入阅读材料")
                .child(
                    col()
                        .gap(14.0)
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(
                                    Input::new(
                                        "reader-title-input",
                                        &s.practice.material_title_edit,
                                    )
                                    .placeholder("材料标题（可选）")
                                    .width(260.0)
                                    .on_edit(|st: &mut AppState| {
                                        &mut st.practice.material_title_edit
                                    })
                                    .build(ui),
                                )
                                .child(
                                    FilePicker::new("reader-file-picker")
                                        .label("选择文本文件")
                                        .allowed_extensions(["txt", "md"])
                                        .show_selected(false)
                                        .on_change::<AppState>(|st, paths, _| {
                                            if let Some(first) = paths.first() {
                                                st.import_text_file(first);
                                            }
                                        })
                                        .on_error::<AppState>(|st, msg, _| {
                                            st.last_error =
                                                Some((ErrorScope::Reader, msg.to_owned(), false));
                                            st.messages.error(msg);
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("创建文本材料")
                                        .key("reader-create-btn")
                                        .primary()
                                        .on_press(|st: &mut AppState| {
                                            let title =
                                                st.practice.material_title_edit.text.clone();
                                            let body = st.practice.material_paste_edit.text.clone();
                                            st.create_text_material(title, body);
                                        })
                                        .build(ui),
                                ),
                        )
                        .child(
                            TextArea::new("reader-paste-area", &s.practice.material_paste_edit)
                                .rows(6)
                                .placeholder("在此粘贴英文文章正文（支持约 300 词及以上长文）")
                                .on_edit(|st: &mut AppState| &mut st.practice.material_paste_edit)
                                .build(ui),
                        ),
                ),
            ui,
        )
    });

    let error_banner = s
        .last_error
        .as_ref()
        .filter(|(sc, _, _)| *sc == ErrorScope::Reader)
        .map(|(_, msg, _)| {
            Alert::new(msg)
                .key("reader-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .action(
                    Button::new("关闭")
                        .key("reader-error-dismiss")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.last_error = None)
                        .build(ui),
                )
                .build(ui)
        });

    let active_mat = s
        .practice
        .active_material_id
        .and_then(|id| s.practice.materials.iter().find(|m| m.id == id))
        .and_then(|m| m.raw_text.as_deref().map(|t| (m.title.as_str(), t)));

    let content = if article_materials.is_empty() {
        empty_block(
            ui,
            "还没有阅读材料。粘贴一段英文或选择 .txt / .md 文件导入。",
            None,
        )
    } else if let Some((title, raw_text)) = active_mat {
        let word_count = raw_text.split_whitespace().count();
        let action_bar_content = col()
            .gap(8.0)
            .child(
                text(format!(
                    "已选：{}",
                    truncate_preview(&s.practice.selected_text, 48)
                ))
                .font(theme.font_sm())
                .color(theme.color_text_secondary),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("离线查词")
                            .key("sel-offline-lookup")
                            .size(ComponentSize::Small)
                            .icon(&icons::SEARCH)
                            .on_press(|st: &mut AppState| st.lookup_selected_text_offline())
                            .build(ui),
                    )
                    .child(
                        Button::new("加入词句库")
                            .key("sel-add-vocab")
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| st.add_selected_to_vocab())
                            .build(ui),
                    )
                    .child(
                        Button::new("AI 解释")
                            .key("sel-ai-explain")
                            .size(ComponentSize::Small)
                            .primary()
                            .on_press(|st: &mut AppState| st.request_ai_for_selection())
                            .build(ui),
                    )
                    .child(
                        Button::new("生成句子卡")
                            .key("sel-make-card")
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| st.prepare_draft_from_selection())
                            .build(ui),
                    ),
            );

        let anchor_label = if s.practice.selected_text.is_empty() {
            "划词或点击下方句子打开操作栏".to_owned()
        } else {
            format!("已选：{}", truncate_preview(&s.practice.selected_text, 28))
        };

        let selection_bar = Popover::new(
            "reader-selection-popover",
            Button::new(anchor_label)
                .key("reader-selection-trigger")
                .size(ComponentSize::Small)
                .disabled(s.practice.selected_text.is_empty())
                .on_press(|st: &mut AppState| {
                    if !st.practice.selected_text.is_empty() {
                        st.practice.selection_popover_open = !st.practice.selection_popover_open;
                    }
                })
                .build(ui),
            action_bar_content,
        )
        .width(400.0)
        .placement(Placement::Bottom)
        .open(s.practice.selection_popover_open && !s.practice.selected_text.is_empty())
        .on_open_change::<AppState>(|st, open, _| st.practice.selection_popover_open = open)
        .on_close(|st: &mut AppState, _| st.practice.selection_popover_open = false)
        .build(ui);

        let raw_owned = raw_text.to_owned();
        let paragraphs: Vec<String> = raw_text
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let sentences = split_sentences(raw_text);

        let text_surface = col()
            .key("reader-selectable-body")
            .w_full()
            .gap(20.0)
            .selectable(true)
            .on_selection_change(
                move |st: &mut AppState, change: &rune::SelectionChange, _| {
                    if !change.dragging()
                        && let Some(sel) = change.selection()
                    {
                        let picked = sel.text().trim().to_owned();
                        if !picked.is_empty() {
                            let ctx = extract_enclosing_sentence(&raw_owned, &picked);
                            st.set_reader_selection(picked, ctx);
                        }
                    }
                },
            )
            .children(paragraphs.into_iter().map(|para| {
                text(para)
                    .font(TextStyle::new(17.0, 400.0).lh(30.0))
                    .color(theme.color_text)
                    .wrap()
            }));

        let quick_sentences = col()
            .w_full()
            .gap(8.0)
            .child(
                Text::new("快速选句（点击任意句子打开操作条）")
                    .secondary()
                    .build(ui),
            )
            .children(
                sentences
                    .into_iter()
                    .enumerate()
                    .take(24)
                    .map(|(idx, sent)| {
                        let s_clone = sent.clone();
                        let num_pill = el()
                            .w(26.0)
                            .h(22.0)
                            .radius(4.0)
                            .fill(theme.color_bg_container)
                            .center()
                            .child(
                                text(format!("{:02}", idx + 1))
                                    .font(theme.font_tabular(11.0))
                                    .color(theme.color_text_tertiary),
                            );
                        row()
                            .key(format!("reader-sent-{idx}"))
                            .w_full()
                            .px(14.0)
                            .py(10.0)
                            .radius(8.0)
                            .fill(theme.color_fill_quaternary)
                            .hover_fill(theme.primary.bg)
                            .cursor(rune::Cursor::Pointer)
                            .center_y()
                            .gap(12.0)
                            .on_press(move |st: &mut AppState| {
                                st.set_reader_selection(s_clone.clone(), s_clone.clone());
                            })
                            .child(num_pill)
                            .child(
                                col().grow(1.0).min_w(0.0).child(
                                    text(sent)
                                        .font(theme.font_base())
                                        .color(theme.color_text)
                                        .wrap(),
                                ),
                            )
                    }),
            );

        elevated_card_pad(
            Card::new()
                .key("reader-article-card")
                .title(title)
                .extra(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(
                            Tag::new(format!("约 {word_count} 词"))
                                .color(TagColor::Default)
                                .build(ui),
                        )
                        .child(selection_bar),
                )
                .child(
                    col()
                        .w_full()
                        .gap(24.0)
                        .child(text_surface)
                        .child(Divider::new().build(ui))
                        .child(quick_sentences),
                ),
            32.0,
            ui,
        )
    } else {
        empty_block(ui, "请在右上角选择一篇阅读材料", None)
    };

    let subtitle = (!article_materials.is_empty())
        .then(|| format!("共 {} 篇文本材料", article_materials.len()));

    let body = col()
        .w_full()
        .gap(20.0)
        .children(import_card)
        .children(error_banner)
        .children(right_panel::render_ai_explain_card(s, ui))
        .children(
            s.lexicon
                .reader_lookup_popover
                .as_ref()
                .map(|lp| word_lookup::render_offline_lookup_card(s, ui, lp)),
        )
        .child(content);

    page(ui, None, "材料库", subtitle, extra, body)
}

pub fn split_sentences(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for ch in raw.chars() {
        if ch == '\n' || ch == '\r' {
            if !buf.ends_with(' ') && !buf.is_empty() {
                buf.push(' ');
            }
            continue;
        }
        buf.push(ch);
        if matches!(ch, '.' | '!' | '?') {
            let s = buf.trim();
            if s.len() >= 3 {
                out.push(s.to_owned());
            }
            buf.clear();
        }
    }
    let tail = buf.trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

pub fn extract_enclosing_sentence(raw: &str, selected: &str) -> String {
    let needle = selected.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return String::new();
    }
    split_sentences(raw)
        .into_iter()
        .find(|s| s.to_ascii_lowercase().contains(&needle))
        .unwrap_or_else(|| selected.trim().to_owned())
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
