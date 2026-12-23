#![forbid(unsafe_code)]

pub mod error;
pub mod schema;
pub mod seeds;
pub mod v2;

use std::path::{Path, PathBuf};
use std::str::FromStr;

use english_core::{
    Card, CardType, CurriculumUnit, DialogueSession, DialogueTurn, Item, ItemKind, LearnerProfile,
    LexiconEntry, Material, MaterialSourceType, Mistake, MistakeSource, Rating, Review, Segment,
    SpeakingSession, UnitProgress, UserWordState, Wordbook,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use error::{Result, StorageError};
pub use schema::SCHEMA_VERSION;
pub use v2::{SeedReport, WordbookProgress, WordbookWord};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabaseExport {
    pub schema_version: u32,
    pub exported_at_ms: i64,
    pub materials: Vec<Material>,
    pub segments: Vec<Segment>,
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub reviews: Vec<Review>,
    pub mistakes: Vec<Mistake>,
    pub speaking_sessions: Vec<SpeakingSession>,
    #[serde(default)]
    pub learner_profile: Option<LearnerProfile>,
    #[serde(default)]
    pub lexicon_entries: Vec<LexiconEntry>,
    #[serde(default)]
    pub user_word_states: Vec<UserWordState>,
    #[serde(default)]
    pub wordbooks: Vec<Wordbook>,
    #[serde(default)]
    pub wordbook_words: Vec<WordbookWord>,
    #[serde(default)]
    pub curriculum_units: Vec<CurriculumUnit>,
    #[serde(default)]
    pub unit_progress: Vec<UnitProgress>,
    #[serde(default)]
    pub dialogue_sessions: Vec<DialogueSession>,
    #[serde(default)]
    pub dialogue_turns: Vec<DialogueTurn>,
}

/// Synchronous SQLite repository. Callers on async UI runtimes wrap calls in `spawn_blocking`.
pub struct Storage {
    conn: Connection,
    db_path: Option<PathBuf>,
    external_ecdict: Option<Connection>,
    external_ecdict_count: Option<usize>,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        Ok(Self {
            conn,
            db_path: Some(path.to_path_buf()),
            external_ecdict: None,
            external_ecdict_count: None,
        })
    }

    pub fn schema_version(&self) -> Result<u32> {
        let ver: u32 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(ver)
    }

    pub fn migrate(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let current_ver = self.schema_version()?;
        let has_v1_materials: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'materials')",
            [],
            |row| row.get(0),
        )?;

        if current_ver < SCHEMA_VERSION
            && has_v1_materials
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            let backup_path = backup_v1_path(db_path);
            if !backup_path.exists() {
                // Flush WAL checkpoint so the backup copy captures committed v1 rows.
                let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                std::fs::copy(db_path, &backup_path)?;
            }
        }

        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(schema::MIGRATION_SQL_V1)?;
        tx.execute_batch(schema::MIGRATION_SQL_V2)?;
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_material(&self, m: &Material) -> Result<()> {
        self.conn.execute(
            "INSERT INTO materials (id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                m.id.to_string(),
                m.title,
                m.source_type.as_str(),
                m.source_uri,
                m.raw_text,
                m.audio_path,
                m.duration_ms,
                m.created_at,
                m.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_material(&self, id: Uuid) -> Result<Option<Material>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
             FROM materials WHERE id = ?1",
        )?;
        stmt.query_row(params![id.to_string()], |row| Ok(map_material_raw(row)))
            .optional()?
            .map(parse_material)
            .transpose()
    }

    pub fn list_materials(&self) -> Result<Vec<Material>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
             FROM materials ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_material_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_material).collect()
    }

    pub fn delete_material(&self, id: Uuid) -> Result<()> {
        let affected = self
            .conn
            .execute("DELETE FROM materials WHERE id = ?1", params![id.to_string()])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "material",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn replace_segments(&self, material_id: Uuid, segs: &[Segment]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM segments WHERE material_id = ?1",
            params![material_id.to_string()],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO segments (id, material_id, idx, start_ms, end_ms, text, translation)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for seg in segs {
                stmt.execute(params![
                    seg.id.to_string(),
                    material_id.to_string(),
                    seg.idx,
                    seg.start_ms,
                    seg.end_ms,
                    seg.text,
                    seg.translation,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn segments_by_material(&self, id: Uuid) -> Result<Vec<Segment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, material_id, idx, start_ms, end_ms, text, translation
             FROM segments WHERE material_id = ?1 ORDER BY idx ASC",
        )?;
        let rows = stmt
            .query_map(params![id.to_string()], |row| Ok(map_segment_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_segment).collect()
    }

    pub fn insert_item(&self, item: &Item) -> Result<()> {
        self.conn.execute(
            "INSERT INTO items (id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                item.id.to_string(),
                item.kind.as_str(),
                item.text,
                item.translation,
                item.note,
                item.source_material_id.map(|u| u.to_string()),
                item.source_segment_id.map(|u| u.to_string()),
                item.tags,
                item.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn find_item_by_text(&self, kind: ItemKind, text: &str) -> Result<Option<Item>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
             FROM items WHERE kind = ?1 AND text = ?2 LIMIT 1",
        )?;
        stmt.query_row(params![kind.as_str(), text], |row| Ok(map_item_raw(row)))
            .optional()?
            .map(parse_item)
            .transpose()
    }

    pub fn list_items(&self, kind: Option<ItemKind>, tag_filter: Option<&str>) -> Result<Vec<Item>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
             FROM items
             WHERE (?1 IS NULL OR kind = ?1)
             ORDER BY created_at DESC, id ASC",
        )?;
        let kind_param = kind.map(|k| k.as_str().to_owned());
        let rows = stmt
            .query_map(params![kind_param], |row| Ok(map_item_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let items: Vec<Item> = rows
            .into_iter()
            .map(parse_item)
            .collect::<Result<Vec<_>>>()?;

        let needle = tag_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(needle) = needle {
            Ok(items
                .into_iter()
                .filter(|item| {
                    item.tags
                        .as_deref()
                        .is_some_and(|tags| tags.to_ascii_lowercase().contains(&needle))
                })
                .collect())
        } else {
            Ok(items)
        }
    }

    pub fn update_item_annotation(
        &self,
        id: Uuid,
        translation: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE items SET translation = ?1, note = ?2 WHERE id = ?3",
            params![translation, note, id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn delete_item(&self, id: Uuid) -> Result<()> {
        let affected = self
            .conn
            .execute("DELETE FROM items WHERE id = ?1", params![id.to_string()])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn insert_card(&self, card: &Card) -> Result<()> {
        self.conn.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                card.id.to_string(),
                card.item_id.to_string(),
                card.card_type.as_str(),
                card.front,
                card.back,
                card.due,
                card.stability,
                card.difficulty,
                card.reps,
                card.lapses,
                card.last_review,
                card.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn due_cards(&self, now_ms: i64, limit: usize) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE due <= ?1 ORDER BY due ASC, created_at ASC, id ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![now_ms, limit as i64], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_card).collect()
    }

    pub fn new_cards(&self, limit: usize) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE reps = 0 ORDER BY created_at ASC, id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_card).collect()
    }

    pub fn list_cards(&self) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_card).collect()
    }

    pub fn list_cards_by_item(&self, item_id: Uuid) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE item_id = ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![item_id.to_string()], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_card).collect()
    }

    pub fn count_cards_by_item(&self, item_id: Uuid) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cards WHERE item_id = ?1",
            params![item_id.to_string()],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn update_card_schedule(
        &self,
        card_id: Uuid,
        due: i64,
        stability: f64,
        difficulty: f64,
        reps: i32,
    ) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE cards SET due = ?1, stability = ?2, difficulty = ?3, reps = ?4 WHERE id = ?5",
            params![due, stability, difficulty, reps, card_id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "card",
                id: card_id.to_string(),
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_card_schedule_full(
        &self,
        card_id: Uuid,
        due: i64,
        stability: f64,
        difficulty: f64,
        reps: i32,
        lapses: i32,
        last_review: i64,
    ) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE cards
             SET due = ?1, stability = ?2, difficulty = ?3, reps = ?4, lapses = ?5, last_review = ?6
             WHERE id = ?7",
            params![
                due,
                stability,
                difficulty,
                reps,
                lapses,
                last_review,
                card_id.to_string()
            ],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "card",
                id: card_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn insert_review(&self, r: &Review) -> Result<()> {
        self.conn.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at, elapsed_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                r.id.to_string(),
                r.card_id.to_string(),
                r.rating.as_i32(),
                r.reviewed_at,
                r.elapsed_ms,
            ],
        )?;
        Ok(())
    }

    pub fn list_reviews_since(&self, since_ms: i64) -> Result<Vec<Review>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, rating, reviewed_at, elapsed_ms
             FROM reviews WHERE reviewed_at >= ?1 ORDER BY reviewed_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![since_ms], |row| Ok(map_review_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_review).collect()
    }

    pub fn list_all_reviews(&self) -> Result<Vec<Review>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, rating, reviewed_at, elapsed_ms
             FROM reviews ORDER BY reviewed_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_review_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_review).collect()
    }

    pub fn insert_mistake(&self, m: &Mistake) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mistakes (id, original, corrected, error_type, source, material_id, created_at, resolved)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                m.id.to_string(),
                m.original,
                m.corrected,
                m.error_type,
                m.source.map(|s| s.as_str().to_owned()),
                m.material_id.map(|u| u.to_string()),
                m.created_at,
                i32::from(m.resolved),
            ],
        )?;
        Ok(())
    }

    pub fn unresolved_mistakes(&self) -> Result<Vec<Mistake>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved
             FROM mistakes WHERE resolved = 0 ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_mistake_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_mistake).collect()
    }

    pub fn list_mistakes(&self) -> Result<Vec<Mistake>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved
             FROM mistakes ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_mistake_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_mistake).collect()
    }

    pub fn resolve_mistake(&self, id: Uuid) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE mistakes SET resolved = 1 WHERE id = ?1",
            params![id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "mistake",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn insert_speaking_session(&self, s: &SpeakingSession) -> Result<()> {
        self.conn.execute(
            "INSERT INTO speaking_sessions (id, item_id, audio_path, transcript, feedback_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                s.id.to_string(),
                s.item_id.to_string(),
                s.audio_path,
                s.transcript,
                s.feedback_json,
                s.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_speaking_sessions_since(&self, since_ms: i64) -> Result<Vec<SpeakingSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
             FROM speaking_sessions WHERE created_at >= ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![since_ms], |row| Ok(map_speaking_session_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_speaking_session).collect()
    }

    pub fn list_speaking_sessions(&self) -> Result<Vec<SpeakingSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
             FROM speaking_sessions ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_speaking_session_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_speaking_session).collect()
    }

    pub fn export_all(&self, exported_at_ms: i64) -> Result<DatabaseExport> {
        let tx = self.conn.unchecked_transaction()?;
        let materials = query_materials(&tx)?;
        let segments = query_all_segments(&tx)?;
        let items = query_all_items(&tx)?;
        let cards = query_all_cards(&tx)?;
        let reviews = query_all_reviews(&tx)?;
        let mistakes = query_all_mistakes(&tx)?;
        let speaking_sessions = query_all_speaking_sessions(&tx)?;
        let learner_profile = v2::query_learner_profile(&tx)?;
        let lexicon_entries = v2::query_all_lexicon_entries(&tx)?;
        let user_word_states = v2::query_all_word_states(&tx)?;
        let wordbooks = v2::query_all_wordbooks(&tx)?;
        let wordbook_words = v2::query_all_wordbook_words(&tx)?;
        let curriculum_units = v2::query_all_curriculum_units(&tx)?;
        let unit_progress = v2::query_all_unit_progress(&tx)?;
        let dialogue_sessions = v2::query_all_dialogue_sessions(&tx)?;
        let dialogue_turns = v2::query_all_dialogue_turns(&tx)?;
        tx.commit()?;

        Ok(DatabaseExport {
            schema_version: SCHEMA_VERSION,
            exported_at_ms,
            materials,
            segments,
            items,
            cards,
            reviews,
            mistakes,
            speaking_sessions,
            learner_profile,
            lexicon_entries,
            user_word_states,
            wordbooks,
            wordbook_words,
            curriculum_units,
            unit_progress,
            dialogue_sessions,
            dialogue_turns,
        })
    }

    pub fn export_all_json(&self, exported_at_ms: i64) -> Result<String> {
        let export = self.export_all(exported_at_ms)?;
        Ok(serde_json::to_string_pretty(&export)?)
    }
}

fn backup_v1_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v1.bak");
    db_path.with_file_name(name)
}

pub(crate) fn parse_uuid(column: &'static str, raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| StorageError::InvalidUuid {
        column,
        value: raw.to_owned(),
    })
}

fn parse_opt_uuid(column: &'static str, raw: Option<String>) -> Result<Option<Uuid>> {
    raw.map(|s| parse_uuid(column, &s)).transpose()
}

type MaterialRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
    i64,
);
type SegmentRaw = (String, String, i32, i64, i64, String, Option<String>);
type ItemRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);
type CardRaw = (
    String,
    String,
    String,
    String,
    String,
    i64,
    f64,
    f64,
    i32,
    i32,
    Option<i64>,
    i64,
);
type ReviewRaw = (String, String, i32, i64, Option<i64>);
type MistakeRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i32,
);
type SpeakingSessionRaw = (String, String, String, Option<String>, Option<String>, i64);

fn map_material_raw(row: &Row<'_>) -> MaterialRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or_default(),
        row.get(8).unwrap_or_default(),
    )
}

fn parse_material(r: MaterialRaw) -> Result<Material> {
    Ok(Material {
        id: parse_uuid("materials.id", &r.0)?,
        title: r.1,
        source_type: MaterialSourceType::from_str(&r.2)?,
        source_uri: r.3,
        raw_text: r.4,
        audio_path: r.5,
        duration_ms: r.6,
        created_at: r.7,
        updated_at: r.8,
    })
}

fn map_segment_raw(row: &Row<'_>) -> SegmentRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or(None),
    )
}

fn parse_segment(r: SegmentRaw) -> Result<Segment> {
    Ok(Segment {
        id: parse_uuid("segments.id", &r.0)?,
        material_id: parse_uuid("segments.material_id", &r.1)?,
        idx: r.2,
        start_ms: r.3,
        end_ms: r.4,
        text: r.5,
        translation: r.6,
    })
}

fn map_item_raw(row: &Row<'_>) -> ItemRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or(None),
        row.get(8).unwrap_or_default(),
    )
}

fn parse_item(r: ItemRaw) -> Result<Item> {
    Ok(Item {
        id: parse_uuid("items.id", &r.0)?,
        kind: ItemKind::from_str(&r.1)?,
        text: r.2,
        translation: r.3,
        note: r.4,
        source_material_id: parse_opt_uuid("items.source_material_id", r.5)?,
        source_segment_id: parse_opt_uuid("items.source_segment_id", r.6)?,
        tags: r.7,
        created_at: r.8,
    })
}

fn map_card_raw(row: &Row<'_>) -> CardRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or_default(),
        row.get(7).unwrap_or_default(),
        row.get(8).unwrap_or_default(),
        row.get(9).unwrap_or_default(),
        row.get(10).unwrap_or(None),
        row.get(11).unwrap_or_default(),
    )
}

fn parse_card(r: CardRaw) -> Result<Card> {
    Ok(Card {
        id: parse_uuid("cards.id", &r.0)?,
        item_id: parse_uuid("cards.item_id", &r.1)?,
        card_type: CardType::from_str(&r.2)?,
        front: r.3,
        back: r.4,
        due: r.5,
        stability: r.6,
        difficulty: r.7,
        reps: r.8,
        lapses: r.9,
        last_review: r.10,
        created_at: r.11,
    })
}

fn map_review_raw(row: &Row<'_>) -> ReviewRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or(None),
    )
}

fn parse_review(r: ReviewRaw) -> Result<Review> {
    Ok(Review {
        id: parse_uuid("reviews.id", &r.0)?,
        card_id: parse_uuid("reviews.card_id", &r.1)?,
        rating: Rating::try_from(r.2)?,
        reviewed_at: r.3,
        elapsed_ms: r.4,
    })
}

fn map_mistake_raw(row: &Row<'_>) -> MistakeRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or_default(),
        row.get(7).unwrap_or_default(),
    )
}

fn parse_mistake(r: MistakeRaw) -> Result<Mistake> {
    Ok(Mistake {
        id: parse_uuid("mistakes.id", &r.0)?,
        original: r.1,
        corrected: r.2,
        error_type: r.3,
        source: r.4.map(|s| MistakeSource::from_str(&s)).transpose()?,
        material_id: parse_opt_uuid("mistakes.material_id", r.5)?,
        created_at: r.6,
        resolved: r.7 != 0,
    })
}

fn map_speaking_session_raw(row: &Row<'_>) -> SpeakingSessionRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or_default(),
    )
}

fn parse_speaking_session(r: SpeakingSessionRaw) -> Result<SpeakingSession> {
    Ok(SpeakingSession {
        id: parse_uuid("speaking_sessions.id", &r.0)?,
        item_id: parse_uuid("speaking_sessions.item_id", &r.1)?,
        audio_path: r.2,
        transcript: r.3,
        feedback_json: r.4,
        created_at: r.5,
    })
}

fn query_materials(conn: &Connection) -> Result<Vec<Material>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
         FROM materials ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_material_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_material).collect()
}

fn query_all_segments(conn: &Connection) -> Result<Vec<Segment>> {
    let mut stmt = conn.prepare(
        "SELECT id, material_id, idx, start_ms, end_ms, text, translation
         FROM segments ORDER BY material_id ASC, idx ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_segment_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_segment).collect()
}

fn query_all_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
         FROM items ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_item_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_item).collect()
}

fn query_all_cards(conn: &Connection) -> Result<Vec<Card>> {
    let mut stmt = conn.prepare(
        "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
         FROM cards ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_card_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_card).collect()
}

fn query_all_reviews(conn: &Connection) -> Result<Vec<Review>> {
    let mut stmt = conn.prepare(
        "SELECT id, card_id, rating, reviewed_at, elapsed_ms
         FROM reviews ORDER BY reviewed_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_review_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_review).collect()
}

fn query_all_mistakes(conn: &Connection) -> Result<Vec<Mistake>> {
    let mut stmt = conn.prepare(
        "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved
         FROM mistakes ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_mistake_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_mistake).collect()
}

fn query_all_speaking_sessions(conn: &Connection) -> Result<Vec<SpeakingSession>> {
    let mut stmt = conn.prepare(
        "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
         FROM speaking_sessions ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_speaking_session_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_speaking_session).collect()
}
