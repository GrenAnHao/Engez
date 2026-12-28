use uuid::Uuid;

use crate::error::CoreError;
use crate::model::Segment;

/// Parses SRT or WebVTT subtitles into ordered `Segment` entries with `idx` starting at 0.
/// Does not perform automatic audio-text alignment.
pub fn parse_subtitles(material_id: Uuid, input: &str) -> Result<Vec<Segment>, CoreError> {
    let normalized = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let lines: Vec<&str> = normalized.split('\n').collect();
    let is_vtt = lines
        .iter()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.trim().starts_with("WEBVTT"));

    let mut segments = Vec::new();
    let mut i = 0usize;

    if is_vtt {
        // Skip WEBVTT header until first blank line.
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
    }

    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }

        // Skip VTT metadata blocks (NOTE, STYLE, REGION).
        if is_vtt {
            let head = lines[i].trim();
            if head.starts_with("NOTE") || head == "STYLE" || head == "REGION" {
                while i < lines.len() && !lines[i].trim().is_empty() {
                    i += 1;
                }
                continue;
            }
        }

        let block_start_line = i + 1;
        let mut time_line_idx = i;

        if !lines[time_line_idx].contains("-->") {
            // Optional cue index / identifier line before the timestamp line.
            if i + 1 < lines.len() && lines[i + 1].contains("-->") {
                time_line_idx = i + 1;
            } else {
                return Err(CoreError::SubtitleParseError {
                    line: block_start_line,
                    message: format!(
                        "expected timing line containing '-->', got '{}'",
                        lines[i].trim()
                    ),
                });
            }
        }

        let (start_ms, end_ms) =
            parse_timing_line(lines[time_line_idx], time_line_idx + 1, is_vtt)?;
        i = time_line_idx + 1;

        let mut text_lines = Vec::new();
        while i < lines.len() && !lines[i].trim().is_empty() {
            let cleaned = lines[i].trim();
            if !cleaned.is_empty() {
                text_lines.push(cleaned);
            }
            i += 1;
        }

        let text = text_lines.join(" ");
        if text.is_empty() {
            return Err(CoreError::SubtitleParseError {
                line: time_line_idx + 1,
                message: "subtitle cue has empty text".to_owned(),
            });
        }

        let idx = segments.len() as i32;
        segments.push(Segment {
            id: Uuid::new_v4(),
            material_id,
            idx,
            start_ms,
            end_ms,
            text,
            translation: None,
        });
    }

    if segments.is_empty() {
        return Err(CoreError::SubtitleParseError {
            line: 1,
            message: "no valid subtitle cues found".to_owned(),
        });
    }

    Ok(segments)
}

fn parse_timing_line(
    line: &str,
    line_no: usize,
    allow_short_vtt: bool,
) -> Result<(i64, i64), CoreError> {
    let Some((lhs, rhs)) = line.split_once("-->") else {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: "missing '-->' separator".to_owned(),
        });
    };

    let start_str = lhs.trim();
    // Strip optional VTT cue settings after the end timestamp.
    let end_str = rhs
        .split_whitespace()
        .next()
        .ok_or_else(|| CoreError::SubtitleParseError {
            line: line_no,
            message: "missing end timestamp".to_owned(),
        })?;

    let start_ms = parse_timestamp(start_str, line_no, allow_short_vtt)?;
    let end_ms = parse_timestamp(end_str, line_no, allow_short_vtt)?;
    if end_ms < start_ms {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: format!("end timestamp ({end_ms} ms) precedes start ({start_ms} ms)"),
        });
    }
    Ok((start_ms, end_ms))
}

fn parse_timestamp(raw: &str, line_no: usize, allow_short_vtt: bool) -> Result<i64, CoreError> {
    let (hms, ms_str) = if let Some(pair) = raw.split_once(',') {
        pair
    } else if let Some(pair) = raw.split_once('.') {
        pair
    } else {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: format!("invalid timestamp '{raw}': missing millisecond separator"),
        });
    };

    if ms_str.len() != 3 || !ms_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: format!("invalid milliseconds in '{raw}'"),
        });
    }
    let ms: i64 = ms_str.parse().map_err(|_| CoreError::SubtitleParseError {
        line: line_no,
        message: format!("invalid milliseconds in '{raw}'"),
    })?;

    let parts: Vec<&str> = hms.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m, s] => (
            parse_num(h, line_no, raw)?,
            parse_num(m, line_no, raw)?,
            parse_num(s, line_no, raw)?,
        ),
        [m, s] if allow_short_vtt => (0, parse_num(m, line_no, raw)?, parse_num(s, line_no, raw)?),
        _ => {
            return Err(CoreError::SubtitleParseError {
                line: line_no,
                message: format!("invalid timestamp format '{raw}'"),
            });
        }
    };

    if minutes >= 60 || seconds >= 60 {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: format!("minutes or seconds out of range in '{raw}'"),
        });
    }

    Ok(((hours * 60 + minutes) * 60 + seconds) * 1000 + ms)
}

fn parse_num(s: &str, line_no: usize, raw: &str) -> Result<i64, CoreError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CoreError::SubtitleParseError {
            line: line_no,
            message: format!("non-numeric component '{s}' in '{raw}'"),
        });
    }
    s.parse().map_err(|_| CoreError::SubtitleParseError {
        line: line_no,
        message: format!("numeric overflow in '{raw}'"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_srt_with_multiline_cues() {
        let mat_id = Uuid::new_v4();
        let srt = "\u{feff}1\r\n00:00:01,200 --> 00:00:03,450\r\nHello, world!\r\nSecond line.\r\n\r\n2\r\n00:01:02,000 --> 00:01:05,500\r\nHow are you?\r\n";
        let segs = parse_subtitles(mat_id, srt).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].idx, 0);
        assert_eq!(segs[0].start_ms, 1_200);
        assert_eq!(segs[0].end_ms, 3_450);
        assert_eq!(segs[0].text, "Hello, world! Second line.");
        assert_eq!(segs[1].idx, 1);
        assert_eq!(segs[1].start_ms, 62_000);
        assert_eq!(segs[1].end_ms, 65_500);
        assert_eq!(segs[1].text, "How are you?");
    }

    #[test]
    fn parses_valid_webvtt_with_short_timestamps_and_notes() {
        let mat_id = Uuid::new_v4();
        let vtt = "WEBVTT\n\nNOTE ignore this comment\n\n00:05.100 --> 00:08.250 align:start\nGood morning.\n\nintro\n00:01:00.000 --> 00:01:04.000\nLet's begin.\n";
        let segs = parse_subtitles(mat_id, vtt).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].start_ms, 5_100);
        assert_eq!(segs[0].end_ms, 8_250);
        assert_eq!(segs[0].text, "Good morning.");
        assert_eq!(segs[1].idx, 1);
        assert_eq!(segs[1].start_ms, 60_000);
        assert_eq!(segs[1].end_ms, 64_000);
        assert_eq!(segs[1].text, "Let's begin.");
    }

    #[test]
    fn rejects_malformed_subtitle_with_line_number() {
        let mat_id = Uuid::new_v4();
        let bad_time = "1\n00:00:05,000 --> 00:00:02,000\nBackwards.\n";
        match parse_subtitles(mat_id, bad_time).unwrap_err() {
            CoreError::SubtitleParseError { line, .. } => assert_eq!(line, 2),
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(parse_subtitles(mat_id, "just plain text").is_err());
        assert!(parse_subtitles(mat_id, "   \n  ").is_err());
    }
}
