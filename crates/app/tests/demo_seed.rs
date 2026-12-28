use std::path::{Path, PathBuf};

use chrono::Utc;
use english_app::paths::AppPaths;
use english_core::subtitle::parse_subtitles;
use english_core::{
    Card, CardType, Item, ItemKind, Material, MaterialSourceType, Mistake, MistakeSource, Rating,
    Review,
};
use english_storage::Storage;
use uuid::Uuid;

fn seed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("assets")
        .join("seed")
}

fn write_silent_wav(path: &Path, duration_secs: u32, sample_rate: u32) {
    let num_samples = duration_secs * sample_rate;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut buf = Vec::with_capacity((44 + data_bytes) as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    std::fs::write(path, buf).unwrap();
}

#[test]
#[ignore = "writes demo data to DEMO_DIR; invoke explicitly with --ignored"]
fn seed_demo_data() {
    let demo_dir = std::env::var_os("DEMO_DIR")
        .map(PathBuf::from)
        .expect("DEMO_DIR env var must be set");
    let paths = AppPaths::from_root(demo_dir);
    paths.ensure_dirs().unwrap();
    if paths.db_path.exists() {
        std::fs::remove_file(&paths.db_path).unwrap();
    }

    let st = Storage::open(&paths.db_path).unwrap();
    st.migrate().unwrap();

    let now_ms = Utc::now().timestamp_millis();
    let yesterday_ms = now_ms - 86_400_000;

    // 1. Sample article material
    let article_path = seed_dir().join("sample_article.txt");
    let article_text = std::fs::read_to_string(&article_path).unwrap();
    let article_id = Uuid::new_v4();
    st.insert_material(&Material {
        id: article_id,
        title: "Morning Commute Habits".to_owned(),
        source_type: MaterialSourceType::Article,
        source_uri: Some(article_path.to_string_lossy().into_owned()),
        raw_text: Some(article_text),
        audio_path: None,
        duration_ms: None,
        created_at: now_ms,
        updated_at: now_ms,
    })
    .unwrap();

    // 2. 2-minute silent WAV + SRT listening material
    let audio_path = paths.audio_dir.join("demo_commute_2min.wav");
    write_silent_wav(&audio_path, 120, 8_000);
    let srt_raw = std::fs::read_to_string(seed_dir().join("sample_listening.srt")).unwrap();
    let listening_id = Uuid::new_v4();
    let segments = parse_subtitles(listening_id, &srt_raw).unwrap();
    let duration_ms = segments.last().map(|s| s.end_ms).unwrap_or(120_000);
    st.insert_material(&Material {
        id: listening_id,
        title: "Commute Audio Practice".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: None,
        audio_path: Some(audio_path.to_string_lossy().into_owned()),
        duration_ms: Some(duration_ms),
        created_at: now_ms - 1_000,
        updated_at: now_ms - 1_000,
    })
    .unwrap();
    st.replace_segments(listening_id, &segments).unwrap();

    // 3. 3 word items + cards, 2 sentence items + cards (due now)
    let mut first_card_id = None;
    for (word, trans, note) in [
        (
            "commuter",
            "通勤者",
            "Clara takes the commuter train across the old iron bridge.",
        ),
        (
            "deliberate",
            "刻意的；审慎的",
            "Short, deliberate habits outperform sporadic bursts of effort.",
        ),
        (
            "anchors",
            "锚点；支撑",
            "Each sentence anchors a new phrase inside a real scene.",
        ),
    ] {
        let item_id = Uuid::new_v4();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: word.to_owned(),
            translation: Some(trans.to_owned()),
            note: Some(note.to_owned()),
            source_material_id: Some(article_id),
            source_segment_id: None,
            tags: Some("reader,core".to_owned()),
            created_at: now_ms,
        })
        .unwrap();
        let card_id = Uuid::new_v4();
        if first_card_id.is_none() {
            first_card_id = Some(card_id);
        }
        st.insert_card(&Card {
            id: card_id,
            item_id,
            card_type: CardType::Word,
            front: word.to_owned(),
            back: trans.to_owned(),
            due: now_ms - 5_000,
            stability: 1.2,
            difficulty: 4.5,
            reps: 1,
            lapses: 0,
            last_review: Some(yesterday_ms),
            created_at: yesterday_ms,
        })
        .unwrap();
    }

    for (sent, trans) in [
        (
            "Short, deliberate habits outperform sporadic bursts of effort.",
            "简短而刻意的习惯胜过偶尔的突击。",
        ),
        (
            "Missing an article reveals subtle gaps between recognition and recall.",
            "漏掉冠词会暴露识别与回忆之间的细微差距。",
        ),
    ] {
        let item_id = Uuid::new_v4();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Sentence,
            text: sent.to_owned(),
            translation: Some(trans.to_owned()),
            note: None,
            source_material_id: Some(article_id),
            source_segment_id: None,
            tags: Some("reader,sentence".to_owned()),
            created_at: now_ms,
        })
        .unwrap();
        st.insert_card(&Card {
            id: Uuid::new_v4(),
            item_id,
            card_type: CardType::Sentence,
            front: trans.to_owned(),
            back: sent.to_owned(),
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        })
        .unwrap();
    }

    // 4. 2 unresolved mistakes
    for (orig, corr, et) in [
        (
            "I go to office yesterday",
            "I went to the office yesterday",
            "grammar",
        ),
        (
            "make a big discuss",
            "have a long discussion",
            "collocation",
        ),
    ] {
        st.insert_mistake(&Mistake {
            id: Uuid::new_v4(),
            original: orig.to_owned(),
            corrected: corr.to_owned(),
            error_type: Some(et.to_owned()),
            source: Some(MistakeSource::Speaking),
            material_id: None,
            created_at: now_ms,
            resolved: false,
            error_tag: None,
            phoneme_pair_key: None,
            detail_json: None,
            occurrence_count: 1,
            correct_streak: 0,
            last_practiced_day: None,
            last_drill_kind: None,
            updated_at: now_ms,
        })
        .unwrap();
    }

    // 5. Reviews yesterday and today (streak = 2)
    let card_id = first_card_id.unwrap();
    st.insert_review(&Review {
        id: Uuid::new_v4(),
        card_id,
        rating: Rating::Good,
        reviewed_at: yesterday_ms,
        elapsed_ms: Some(2_000),
    })
    .unwrap();
    st.insert_review(&Review {
        id: Uuid::new_v4(),
        card_id,
        rating: Rating::Easy,
        reviewed_at: now_ms - 1_000,
        elapsed_ms: Some(1_500),
    })
    .unwrap();

    // 6. Seed speaking prompts
    let prompts_raw = std::fs::read_to_string(seed_dir().join("speaking_prompts.json")).unwrap();
    let entries: Vec<serde_json::Value> = serde_json::from_str(&prompts_raw).unwrap();
    for entry in entries {
        st.insert_item(&Item {
            id: Uuid::new_v4(),
            kind: ItemKind::SpeakingPrompt,
            text: entry["text"].as_str().unwrap().to_owned(),
            translation: entry["translation"].as_str().map(str::to_owned),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: entry["tags"].as_str().map(str::to_owned),
            created_at: now_ms,
        })
        .unwrap();
    }

    println!("Seeded demo data at {}", paths.data_dir.display());
}
