use antd_rune::prelude::*;
use rune::{El, col};

use crate::state::{AppState, MyMaterialsTab, PracticeTab};
use crate::views::{
    graded_listening, graded_reader, listening, phonetics, reader, roleplay, wordbook,
};

pub fn view(s: &AppState, ui: &UiCtx, active: PracticeTab) -> El {
    let switcher = Segmented::new(
        "practice-tab-switcher",
        vec![
            SegmentedOption::new(PracticeTab::Phonetics.key(), "音标与辨音"),
            SegmentedOption::new(PracticeTab::Wordbook.key(), "背词书"),
            SegmentedOption::new(PracticeTab::GradedReader.key(), "分级精读"),
            SegmentedOption::new(PracticeTab::Listening.key(), "阶梯精听"),
            SegmentedOption::new(PracticeTab::Speaking.key(), "情景口语"),
            SegmentedOption::new(PracticeTab::MyMaterials.key(), "我的素材"),
        ],
        active.key(),
    )
    .on_change::<AppState>(|st, val, _| {
        let tab = match val {
            "phonetics" => PracticeTab::Phonetics,
            "graded_reader" => PracticeTab::GradedReader,
            "listening" => PracticeTab::Listening,
            "speaking" => PracticeTab::Speaking,
            "my_materials" => PracticeTab::MyMaterials,
            _ => PracticeTab::Wordbook,
        };
        st.open_practice(tab);
    })
    .build(ui);

    let inner = match active {
        PracticeTab::Phonetics => phonetics::view(s, ui),
        PracticeTab::Wordbook => wordbook::view(s, ui),
        PracticeTab::GradedReader => graded_reader::view(s, ui),
        PracticeTab::Listening => graded_listening::view(s, ui),
        PracticeTab::Speaking => roleplay::view(s, ui),
        PracticeTab::MyMaterials => {
            let sub_key = match s.my_materials_tab {
                MyMaterialsTab::Reader => "reader",
                MyMaterialsTab::Listening => "listening",
            };
            let sub_tabs = Tabs::new(
                "my-materials-tabs",
                sub_key,
                vec![
                    TabPane::new("reader", "自导阅读文章", reader::view(s, ui)),
                    TabPane::new("listening", "自导音频 + 字幕", listening::view(s, ui)),
                ],
            )
            .on_change(|st: &mut AppState, key, _| {
                st.my_materials_tab = if key == "listening" {
                    MyMaterialsTab::Listening
                } else {
                    MyMaterialsTab::Reader
                };
            })
            .build(ui);
            col().w_full().gap(12.0).child(sub_tabs)
        }
    };

    col()
        .w_full()
        .gap(20.0)
        .child(switcher)
        .children(s.settings.tts_state.notice.as_deref().map(|note| {
            Alert::new(note)
                .key("practice-tts-notice")
                .alert_type(AlertType::Warning)
                .show_icon(true)
                .build(ui)
        }))
        .child(inner)
}
