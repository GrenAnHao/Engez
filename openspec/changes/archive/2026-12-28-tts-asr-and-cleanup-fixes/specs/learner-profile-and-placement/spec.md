# Spec Delta

## ADDED Requirements

### Requirement: Per-engine TTS voice and model preferences
The learner profile SHALL persist the local system voice identifier, the online TTS voice identifier (default `alloy`), and the online TTS model identifier (default `tts-1`) as separate fields across restarts and JSON backup export/import. Profile JSON deserialization MUST accept legacy backups that contain only `tts_voice` by mapping it to the local system voice and applying default online voice/model values.

#### Scenario: Online voice and model persist independently across restart
- **WHEN** a learner sets online voice `nova` and online model `tts-1-hd`, saves preferences, and restarts or reloads the profile from SQLite
- **THEN** the reloaded profile retains online voice `nova`, online model `tts-1-hd`, and its previously chosen local system voice independently

#### Scenario: Legacy profile JSON with tts_voice imports cleanly
- **WHEN** importing a profile JSON object from schema v2–v4 that contains `"tts_voice": "Microsoft David Desktop"` and no online voice/model fields
- **THEN** deserialization succeeds with `local_tts_voice = "Microsoft David Desktop"`, `openai_tts_voice = "alloy"`, `openai_tts_model = "tts-1"`, and does not error on `alias` or missing-field handling
