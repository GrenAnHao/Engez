use antd_rune::desktop::{GridColumn, GridRowClickEvent, GridRows, VirtualDataGrid};
use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::ItemKind;
use rune::{El, col, el, row};
use uuid::Uuid;

use crate::state::AppState;
use crate::views::common::{elevated_card, empty_block, item_kind_label, page, soft_shadow};
use crate::views::right_panel;

#[derive(Clone, Debug)]
struct VocabRow {
    id: String,
    kind: String,
    text: String,
    source: String,
    tags: String,
    card_count: String,
}

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let kind_value = s
        .lexicon
        .vocab_kind_filter
        .map(|k| k.as_str())
        .unwrap_or("all");

    let filters = row()
        .gap(12.0)
        .center_y()
        .child(
            Select::new(
                "vocab-kind-filter",
                vec![
                    SelectOption::new("all", "全部类型"),
                    SelectOption::new("word", "单词"),
                    SelectOption::new("sentence", "句子"),
                    SelectOption::new("listening_clip", "听力片段"),
                    SelectOption::new("speaking_prompt", "口语话题"),
                ],
            )
            .value(Some(kind_value))
            .width(160.0)
            .on_choose::<AppState>(|st, v, _| {
                st.lexicon.vocab_kind_filter = if v == "all" {
                    None
                } else {
                    v.parse::<ItemKind>().ok()
                };
            })
            .build(ui),
        )
        .child(
            Input::new("vocab-tag-filter", &s.lexicon.vocab_tag_edit)
                .prefix_icon(&icons::SEARCH)
                .placeholder("按标签筛选")
                .width(220.0)
                .on_edit(|st: &mut AppState| &mut st.lexicon.vocab_tag_edit)
                .build(ui),
        );

    let body = if s.lexicon.items.is_empty() {
        elevated_card(
            Card::new().child(empty_block(
                ui,
                "还没有收藏词句。在阅读器中选中单词或句子即可加入。",
                Some(
                    Button::new("前往材料库")
                        .key("vocab-go-materials")
                        .primary()
                        .on_press(|st: &mut AppState| {
                            st.open_practice(crate::state::PracticeTab::MyMaterials)
                        })
                        .build(ui),
                ),
            )),
            ui,
        )
    } else {
        let material_titles: std::collections::HashMap<uuid::Uuid, &str> = s
            .practice
            .materials
            .iter()
            .map(|m| (m.id, m.title.as_str()))
            .collect();
        let rows: Vec<VocabRow> = s
            .filtered_vocab_items()
            .into_iter()
            .map(|item| {
                let source = item
                    .source_material_id
                    .and_then(|mid| material_titles.get(&mid).copied())
                    .unwrap_or("-")
                    .to_owned();
                let count = s
                    .lexicon
                    .card_counts_by_item
                    .get(&item.id)
                    .copied()
                    .unwrap_or(0);
                VocabRow {
                    id: item.id.to_string(),
                    kind: item_kind_label(item.kind).to_owned(),
                    text: item.text.clone(),
                    source,
                    tags: item.tags.as_deref().unwrap_or("-").to_owned(),
                    card_count: count.to_string(),
                }
            })
            .collect();

        let cols = vec![
            GridColumn::text("kind", "类型", |r: &VocabRow| r.kind.clone()).width(104.0),
            GridColumn::text("text", "文本", |r: &VocabRow| r.text.clone())
                .width(260.0)
                .flex(1.0)
                .show_overflow_tooltip(true),
            GridColumn::text("source", "来源", |r: &VocabRow| r.source.clone()).width(140.0),
            GridColumn::text("tags", "标签", |r: &VocabRow| r.tags.clone()).width(120.0),
            GridColumn::text("card_count", "已生成卡片", |r: &VocabRow| {
                r.card_count.clone()
            })
            .width(116.0),
        ];

        let selected_ids: Vec<String> = s
            .lexicon
            .selected_vocab_item_id
            .map(|id| vec![id.to_string()])
            .unwrap_or_default();

        let grid = VirtualDataGrid::new(
            "vocab-items-grid",
            cols,
            GridRows::from(rows),
            |r: &VocabRow| r.id.clone(),
        )
        .selection_mode(SelectionMode::Single)
        .selected_row_ids(selected_ids)
        .height(580.0)
        .on_row_click::<AppState>(|st, ev: &GridRowClickEvent, _| {
            if let Ok(id) = Uuid::parse_str(&ev.row_id) {
                st.select_vocab_item(id);
            }
        })
        .build(ui);

        soft_shadow(
            el().w_full()
                .radius(12.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .padding(12.0)
                .child(grid),
            theme,
        )
    };

    page(
        ui,
        None,
        "词句库",
        Some(format!("共 {} 条", s.lexicon.items.len())),
        Some(filters),
        col()
            .w_full()
            .gap(16.0)
            .children(right_panel::render_item_detail_card(s, ui))
            .child(body),
    )
}
