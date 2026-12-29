use std::borrow::Cow;
use std::sync::Arc;

use antd_rune::prelude::*;
use english_audio::{AudioAnalysis, PitchPoint};
use english_core::{IntonationDirection, IntonationGuide};
use rune::{El, LineCap, Path, Shape, canvas_with};

/// Upper bound on pitch contour points retained for canvas drawing per curve.
pub const CANVAS_PITCH_POINT_BUDGET: usize = 1_024;

/// Decimates raw `PitchPoint` frames into `(time_ratio, semitone_rel)` tuples capped at
/// `max_points`, preserving unvoiced breaks when fewer than half of a bucket's frames are voiced.
pub fn decimate_pitch_for_plot(
    points: &[PitchPoint],
    max_points: usize,
) -> Vec<(f32, Option<f32>)> {
    if points.is_empty() {
        return Vec::new();
    }
    if max_points == 0 || points.len() <= max_points {
        return points
            .iter()
            .map(|p| (p.time_ratio, p.semitone_rel))
            .collect();
    }
    let n = points.len();
    let mut out = Vec::with_capacity(max_points);
    for b in 0..max_points {
        let start = (b * n) / max_points;
        let end = (((b + 1) * n) / max_points).max(start + 1).min(n);
        let slice = &points[start..end];
        let mut voiced = 0usize;
        let mut ratio_sum = 0.0f32;
        let mut st_sum = 0.0f32;
        for pt in slice {
            if let Some(st) = pt.semitone_rel
                && st.is_finite()
            {
                voiced += 1;
                ratio_sum += pt.time_ratio;
                st_sum += st;
            }
        }
        if voiced > 0 && voiced * 2 >= slice.len() {
            let denom = voiced as f32;
            out.push((ratio_sum / denom, Some(st_sum / denom)));
        } else {
            out.push((slice[slice.len() / 2].time_ratio, None));
        }
    }
    out
}

fn decimate_plot_tuples(
    points: &[(f32, Option<f32>)],
    max_points: usize,
) -> Cow<'_, [(f32, Option<f32>)]> {
    if max_points == 0 || points.len() <= max_points {
        return Cow::Borrowed(points);
    }
    let n = points.len();
    let mut out = Vec::with_capacity(max_points);
    for b in 0..max_points {
        let start = (b * n) / max_points;
        let end = (((b + 1) * n) / max_points).max(start + 1).min(n);
        let slice = &points[start..end];
        let mut voiced = 0usize;
        let mut ratio_sum = 0.0f32;
        let mut st_sum = 0.0f32;
        for &(ratio, st_opt) in slice {
            if let Some(st) = st_opt
                && st.is_finite()
            {
                voiced += 1;
                ratio_sum += ratio;
                st_sum += st;
            }
        }
        if voiced > 0 && voiced * 2 >= slice.len() {
            let denom = voiced as f32;
            out.push((ratio_sum / denom, Some(st_sum / denom)));
        } else {
            out.push((slice[slice.len() / 2].0, None));
        }
    }
    Cow::Owned(out)
}

/// Theme-aware dual-track waveform envelope canvas (`reference` upper, `learner` lower).
pub fn dual_waveform_canvas(
    ref_analysis: Option<&AudioAnalysis>,
    user_analysis: Option<&AudioAnalysis>,
    ui: &UiCtx,
) -> El {
    let ref_bins: Arc<[f32]> = ref_analysis
        .map(|a| Arc::from(a.waveform_bins.as_slice()))
        .unwrap_or_else(|| Arc::from([]));
    let user_bins: Arc<[f32]> = user_analysis
        .map(|a| Arc::from(a.waveform_bins.as_slice()))
        .unwrap_or_else(|| Arc::from([]));
    dual_waveform_canvas_shared(ref_bins, user_bins, ui)
}

/// Zero-copy `Arc`-backed variant of [`dual_waveform_canvas`] used by live views to avoid
/// per-frame `Vec` cloning during 50 ms playback/recording redraws.
pub fn dual_waveform_canvas_shared(ref_bins: Arc<[f32]>, user_bins: Arc<[f32]>, ui: &UiCtx) -> El {
    let theme = ui.theme();

    let bg = theme.color_bg_layout;
    let border = theme.color_border_secondary;
    let mid_col = theme.color_border;
    let ref_col = theme.info.base.alpha(0.75);
    let user_col = theme.primary.base.alpha(0.85);
    let placeholder_col = theme.color_text_quaternary.alpha(0.35);

    canvas_with(move |size, _scale| {
        let w = size[0].max(1.0);
        let h = size[1].max(1.0);
        let pad_x = 12.0_f32.min(w * 0.05);
        let usable_w = (w - pad_x * 2.0).max(1.0);
        let mid_y = h * 0.5;
        let max_bar = (h * 0.42).max(2.0);

        let mut s = Shape::new()
            .rounded_rect([0.0, 0.0, w, h], 8.0, bg)
            .stroke_with(
                vec![
                    [0.5, 8.0],
                    [0.5, h - 8.0],
                    [8.0, h - 0.5],
                    [w - 8.0, h - 0.5],
                    [w - 0.5, h - 8.0],
                    [w - 0.5, 8.0],
                    [w - 8.0, 0.5],
                    [8.0, 0.5],
                ],
                true,
                1.0,
                LineCap::Round,
                border,
            )
            .stroke_with(
                vec![[pad_x, mid_y], [w - pad_x, mid_y]],
                false,
                1.0,
                LineCap::Round,
                mid_col,
            );

        // Upper track: reference waveform.
        if ref_bins.is_empty() {
            for i in 0..48 {
                let x = pad_x + (i as f32 + 0.5) * (usable_w / 48.0);
                s = s.rounded_rect([x - 1.0, mid_y - 4.0, 2.0, 3.0], 1.0, placeholder_col);
            }
        } else {
            let step = usable_w / ref_bins.len() as f32;
            let bar_w = (step * 0.62).max(1.5);
            for (i, &amp) in ref_bins.iter().enumerate() {
                let a = if amp.is_finite() {
                    amp.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_h = (a * max_bar).max(2.0);
                let x = pad_x + (i as f32 + 0.5) * step - bar_w * 0.5;
                s = s.rounded_rect([x, mid_y - bar_h - 1.0, bar_w, bar_h], bar_w * 0.4, ref_col);
            }
        }

        // Lower track: learner waveform.
        if user_bins.is_empty() {
            for i in 0..48 {
                let x = pad_x + (i as f32 + 0.5) * (usable_w / 48.0);
                s = s.rounded_rect([x - 1.0, mid_y + 2.0, 2.0, 3.0], 1.0, placeholder_col);
            }
        } else {
            let step = usable_w / user_bins.len() as f32;
            let bar_w = (step * 0.62).max(1.5);
            for (i, &amp) in user_bins.iter().enumerate() {
                let a = if amp.is_finite() {
                    amp.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_h = (a * max_bar).max(2.0);
                let x = pad_x + (i as f32 + 0.5) * step - bar_w * 0.5;
                s = s.rounded_rect([x, mid_y + 1.0, bar_w, bar_h], bar_w * 0.4, user_col);
            }
        }

        s
    })
    .w_full()
    .h(104.0)
}

/// Theme-aware semitone-normalized YIN pitch contour canvas (`-8 st .. +8 st`).
/// Overlays the decoded reference pitch curve when available, or offline CMUdict
/// word-stress bars + trailing rising/falling intonation guide when using local TTS.
pub fn pitch_contour_canvas(
    ref_analysis: Option<&AudioAnalysis>,
    user_analysis: Option<&AudioAnalysis>,
    guide: Option<&IntonationGuide>,
    ui: &UiCtx,
) -> El {
    let ref_pts: Arc<[(f32, Option<f32>)]> = ref_analysis
        .map(|a| {
            Arc::from(decimate_pitch_for_plot(
                &a.pitch_contour,
                CANVAS_PITCH_POINT_BUDGET,
            ))
        })
        .unwrap_or_else(|| Arc::from([]));
    let user_pts: Arc<[(f32, Option<f32>)]> = user_analysis
        .map(|a| {
            Arc::from(decimate_pitch_for_plot(
                &a.pitch_contour,
                CANVAS_PITCH_POINT_BUDGET,
            ))
        })
        .unwrap_or_else(|| Arc::from([]));
    pitch_contour_canvas_shared(ref_pts, user_pts, guide, ui)
}

/// Zero-copy `Arc`-backed variant of [`pitch_contour_canvas`] that shares pre-decimated plot
/// tuples across UI rebuilds and further adapts drawn vertex density to the canvas pixel width.
pub fn pitch_contour_canvas_shared(
    ref_pts: Arc<[(f32, Option<f32>)]>,
    user_pts: Arc<[(f32, Option<f32>)]>,
    guide: Option<&IntonationGuide>,
    ui: &UiCtx,
) -> El {
    let theme = ui.theme();
    let guide_cloned = guide.cloned();

    let bg = theme.color_bg_layout;
    let border = theme.color_border_secondary;
    let grid = theme.color_border_secondary;
    let mid_line = theme.color_text_quaternary;
    let ref_col = theme.info.base;
    let user_col = theme.primary.base;
    let guide_strong = theme.warning.base.alpha(0.32);
    let guide_mid = theme.info.base.alpha(0.18);
    let guide_arrow = theme.warning.base.alpha(0.85);

    canvas_with(move |size, _scale| {
        let w = size[0].max(1.0);
        let h = size[1].max(1.0);
        let pad_x = 16.0_f32.min(w * 0.05);
        let pad_y = 14.0_f32;
        let plot_w = (w - pad_x * 2.0).max(1.0);
        let plot_h = (h - pad_y * 2.0).max(1.0);

        let st_to_y = |st: f32| -> f32 {
            let clamped = if st.is_finite() {
                st.clamp(-8.0, 8.0)
            } else {
                0.0
            };
            let norm = (clamped + 8.0) / 16.0;
            pad_y + (1.0 - norm) * plot_h
        };
        let ratio_to_x = |r: f32| -> f32 {
            let rr = if r.is_finite() {
                r.clamp(0.0, 1.0)
            } else {
                0.0
            };
            pad_x + rr * plot_w
        };

        let mut s = Shape::new()
            .rounded_rect([0.0, 0.0, w, h], 8.0, bg)
            .stroke_with(
                vec![
                    [0.5, 8.0],
                    [0.5, h - 8.0],
                    [8.0, h - 0.5],
                    [w - 8.0, h - 0.5],
                    [w - 0.5, h - 8.0],
                    [w - 0.5, 8.0],
                    [w - 8.0, 0.5],
                    [8.0, 0.5],
                ],
                true,
                1.0,
                LineCap::Round,
                border,
            );

        // Horizontal semitone grid lines (-4, 0, +4 st).
        for st in [-4.0f32, 0.0, 4.0] {
            let y = st_to_y(st);
            let col = if st == 0.0 { mid_line } else { grid };
            let lw = if st == 0.0 { 1.2 } else { 0.8 };
            s = s.stroke_with(
                vec![[pad_x, y], [w - pad_x, y]],
                false,
                lw,
                LineCap::Round,
                col,
            );
        }

        // Offline CMUdict stress & intonation guide when no reference audio file exists.
        if ref_pts.is_empty()
            && let Some(ref g) = guide_cloned
            && !g.words.is_empty()
        {
            let count = g.words.len() as f32;
            let slot_w = plot_w / count;
            for (i, wd) in g.words.iter().enumerate() {
                if wd.max_stress == 0 && !wd.is_content_word {
                    continue;
                }
                let bh = match wd.max_stress {
                    1 => plot_h * 0.44,
                    2 => plot_h * 0.28,
                    _ => plot_h * 0.16,
                };
                let bx = pad_x + i as f32 * slot_w + slot_w * 0.14;
                let bw = (slot_w * 0.72).max(4.0);
                let by = pad_y + plot_h - bh;
                let fill = if wd.max_stress == 1 {
                    guide_strong
                } else {
                    guide_mid
                };
                s = s.rounded_rect([bx, by, bw, bh], 4.0, fill);
            }

            // Trailing sentence intonation guide curve on the last 26% of plot width.
            let x0 = pad_x + plot_w * 0.74;
            let x1 = pad_x + plot_w * 0.96;
            let (y0, y1, arrow_dy) = match g.trailing_direction {
                IntonationDirection::Rising => (st_to_y(-0.5), st_to_y(4.5), 7.0),
                IntonationDirection::Falling => (st_to_y(2.0), st_to_y(-4.0), -7.0),
            };
            let curve = Path::new()
                .move_to([x0, y0])
                .quad_to([(x0 + x1) * 0.5, (y0 + y1) * 0.5 - 4.0], [x1, y1]);
            s = s.stroke_path(&curve, 2.2, LineCap::Round, guide_arrow);
            s = s.stroke_with(
                vec![[x1 - 7.0, y1 + arrow_dy], [x1, y1], [x1 - 8.0, y1 - 1.0]],
                false,
                2.0,
                LineCap::Round,
                guide_arrow,
            );
        }

        // Helper drawing continuous voiced segments and breaking cleanly on unvoiced gaps.
        let draw_contour = |mut shape: Shape,
                            pts: &[(f32, Option<f32>)],
                            color,
                            lw: f32|
         -> Shape {
            let mut seg: Vec<[f32; 2]> = Vec::new();
            for &(ratio, st_opt) in pts {
                if let Some(st) = st_opt
                    && st.is_finite()
                {
                    seg.push([ratio_to_x(ratio), st_to_y(st)]);
                } else if seg.len() >= 2 {
                    shape = shape.stroke_with(
                        std::mem::take(&mut seg),
                        false,
                        lw,
                        LineCap::Round,
                        color,
                    );
                } else {
                    if let Some(&single) = seg.first() {
                        let r = lw * 0.9;
                        shape = shape.rounded_rect(
                            [single[0] - r, single[1] - r, r * 2.0, r * 2.0],
                            r,
                            color,
                        );
                    }
                    seg.clear();
                }
            }
            if seg.len() >= 2 {
                shape = shape.stroke_with(seg, false, lw, LineCap::Round, color);
            } else if let Some(&single) = seg.first() {
                let r = lw * 0.9;
                shape =
                    shape.rounded_rect([single[0] - r, single[1] - r, r * 2.0, r * 2.0], r, color);
            }
            shape
        };

        let px_budget = ((plot_w * 1.5).round() as usize).clamp(64, CANVAS_PITCH_POINT_BUDGET);
        if !ref_pts.is_empty() {
            let ref_draw = decimate_plot_tuples(&ref_pts, px_budget);
            s = draw_contour(s, ref_draw.as_ref(), ref_col, 2.4);
        }
        if !user_pts.is_empty() {
            let user_draw = decimate_plot_tuples(&user_pts, px_budget);
            s = draw_contour(s, user_draw.as_ref(), user_col, 2.8);
        }

        s
    })
    .w_full()
    .h(156.0)
}
