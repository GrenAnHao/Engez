use antd_rune::prelude::*;
use english_core::{LipShape, PhonemeEntry, TongueTipTarget};
use rune::{Color, El, LineCap, Path, Shape, canvas_with};

/// Logical drawing space for the sagittal vocal-tract diagram.
const VT_W: f32 = 260.0;
const VT_H: f32 = 190.0;

/// Renders a theme-aware, resolution-independent sagittal vocal-tract diagram driven by the
/// phoneme's `ArticulationProfile` (tongue body/tip position, lip shape, velum/nasal path,
/// airflow cues, diphthong glide, and vocal-cord vibration indicator).
pub fn vocal_tract_diagram(phoneme: &PhonemeEntry, compact: bool, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let (w, h) = if compact {
        (180.0, 132.0)
    } else {
        (216.0, 158.0)
    };
    let art = phoneme.articulation.clone();
    let voiced = phoneme.voiced;
    let is_diphthong = phoneme.category == english_core::PhonemeCategory::Diphthong;

    let bg = theme.color_bg_layout;
    let border = theme.color_border_secondary;
    let outline = theme.color_text_tertiary;
    let skin_soft = outline.alpha(0.14);
    let primary = theme.primary.base;
    let primary_soft = primary.alpha(0.28);
    let warn = theme.warning.base;
    let accent = if voiced { theme.error.base } else { outline };
    let teal = theme.info.base;

    canvas_with(move |size, _scale| {
        let sx = size[0] / VT_W;
        let sy = size[1] / VT_H;
        let pt = |x: f32, y: f32| -> [f32; 2] { [x * sx, y * sy] };
        let lw = |v: f32| -> f32 { (v * sx.min(sy)).max(1.0) };

        let mut s = Shape::new()
            .rounded_rect([0.0, 0.0, size[0], size[1]], lw(10.0), bg)
            .stroke_with(
                vec![
                    pt(1.0, 10.0),
                    pt(1.0, VT_H - 10.0),
                    pt(10.0, VT_H - 1.0),
                    pt(VT_W - 10.0, VT_H - 1.0),
                    pt(VT_W - 1.0, VT_H - 10.0),
                    pt(VT_W - 1.0, 10.0),
                    pt(VT_W - 10.0, 1.0),
                    pt(10.0, 1.0),
                ],
                true,
                1.0,
                LineCap::Round,
                border,
            );

        // 1. Nasal cavity backdrop (upper chamber).
        let nasal_cav = Path::new()
            .move_to(pt(76.0, 56.0))
            .cubic_to(pt(92.0, 26.0), pt(156.0, 22.0), pt(194.0, 44.0))
            .cubic_to(pt(210.0, 56.0), pt(212.0, 74.0), pt(204.0, 86.0))
            .line_to(pt(184.0, 76.0))
            .cubic_to(pt(170.0, 58.0), pt(118.0, 56.0), pt(84.0, 62.0))
            .close();
        s = s.fill_path(&nasal_cav, skin_soft);
        s = s.stroke_path(&nasal_cav, lw(1.4), LineCap::Round, outline);

        // 2. Head nose & back pharyngeal wall silhouette.
        let head_roof = Path::new()
            .move_to(pt(78.0, 32.0))
            .line_to(pt(58.0, 58.0))
            .line_to(pt(76.0, 64.0));
        s = s.stroke_path(&head_roof, lw(1.8), LineCap::Round, outline);

        let pharynx = Path::new().move_to(pt(212.0, 74.0)).cubic_to(
            pt(218.0, 108.0),
            pt(218.0, 144.0),
            pt(210.0, 178.0),
        );
        s = s.stroke_path(&pharynx, lw(2.0), LineCap::Round, outline);

        // Front throat wall.
        let throat_front = Path::new().move_to(pt(164.0, 178.0)).cubic_to(
            pt(162.0, 160.0),
            pt(154.0, 148.0),
            pt(136.0, 146.0),
        );
        s = s.stroke_path(&throat_front, lw(1.8), LineCap::Round, outline);

        // 3. Hard palate, alveolar ridge, and dynamic velum (soft palate).
        let velum_end = if art.nasal {
            pt(190.0, 90.0) // lowered: opens nasal passage
        } else {
            pt(210.0, 74.0) // raised: seals nasal passage
        };
        let palate = Path::new()
            .move_to(pt(80.0, 84.0)) // alveolar ridge front
            .cubic_to(pt(92.0, 70.0), pt(124.0, 62.0), pt(164.0, 66.0))
            .quad_to(pt(178.0, 68.0), velum_end);
        s = s.stroke_path(
            &palate,
            lw(2.4),
            LineCap::Round,
            if art.nasal { teal } else { outline },
        );

        // 4. Lips (dynamic by LipShape) + Upper & Lower teeth.
        let (lip_upper_x, lip_upper_y, lip_lower_x, lip_lower_y, jaw_drop) = match art.lip_shape {
            LipShape::Closed => (60.0, 90.0, 60.0, 93.0, 0.0),
            LipShape::Rounded => (48.0, 86.0, 48.0, 100.0, 4.0),
            LipShape::Spread => (64.0, 84.0, 64.0, 102.0, 2.0),
            LipShape::Labiodental => (60.0, 84.0, 70.0, 98.0, 2.0),
            LipShape::Neutral => (60.0, 85.0, 60.0, 104.0, 6.0),
        };
        let extra_jaw = (1.0 - art.tongue_height).clamp(0.0, 1.0) * 14.0;
        let jaw_y = 104.0 + jaw_drop * 0.5 + extra_jaw * 0.55;

        let upper_lip = Path::new()
            .move_to(pt(76.0, 64.0))
            .cubic_to(
                pt(64.0, 68.0),
                pt(lip_upper_x, 78.0),
                pt(lip_upper_x + 8.0, lip_upper_y),
            )
            .line_to(pt(76.0, 86.0));
        s = s.fill_path(&upper_lip, skin_soft);
        s = s.stroke_path(&upper_lip, lw(2.0), LineCap::Round, outline);

        let lower_lip = Path::new()
            .move_to(pt(76.0, jaw_y + 10.0))
            .cubic_to(
                pt(lip_lower_x, jaw_y + 4.0),
                pt(lip_lower_x - 2.0, lip_lower_y),
                pt(lip_lower_x + 12.0, lip_lower_y + 2.0),
            )
            .cubic_to(pt(80.0, jaw_y + 32.0), pt(106.0, 146.0), pt(136.0, 146.0));
        s = s.stroke_path(&lower_lip, lw(2.0), LineCap::Round, outline);

        // Upper & lower teeth
        s = s.rounded_rect(
            [74.0 * sx, 84.0 * sy, 7.0 * sx, 11.0 * sy],
            lw(2.0),
            Color::WHITE,
        );
        s = s.rounded_rect(
            [74.0 * sx, (jaw_y - 2.0) * sy, 7.0 * sx, 9.0 * sy],
            lw(2.0),
            Color::WHITE,
        );

        // 5. Dynamic tongue body & tongue tip.
        let body_x = 166.0 - art.tongue_front.clamp(0.0, 1.0) * 66.0;
        let body_y = 128.0 - art.tongue_height.clamp(0.0, 1.0) * 52.0;

        let (tip_x, tip_y) = match art.tongue_tip {
            TongueTipTarget::Interdental => (67.0, 95.0),
            TongueTipTarget::Alveolar => (84.0, 81.0),
            TongueTipTarget::Postalveolar => (98.0, 75.0),
            TongueTipTarget::Retroflex => (108.0, 81.0),
            TongueTipTarget::Palatal => (116.0, 72.0),
            TongueTipTarget::Velar => (154.0, 70.0),
            TongueTipTarget::Neutral => (
                86.0 + (1.0 - art.tongue_front) * 16.0,
                (jaw_y + 2.0).min(126.0),
            ),
        };

        let tongue = Path::new()
            .move_to(pt(88.0, 136.0))
            .quad_to(pt(tip_x - 4.0, tip_y + 8.0), pt(tip_x, tip_y))
            .cubic_to(
                pt((tip_x + body_x) * 0.5, tip_y.min(body_y) - 6.0),
                pt(body_x + 12.0, body_y),
                pt(184.0, 108.0),
            )
            .cubic_to(pt(194.0, 126.0), pt(186.0, 148.0), pt(164.0, 150.0))
            .cubic_to(pt(132.0, 150.0), pt(104.0, 144.0), pt(88.0, 136.0))
            .close();
        s = s.fill_path(&tongue, primary_soft);
        s = s.stroke_path(&tongue, lw(2.6), LineCap::Round, primary);

        // Articulation contact/highlight dot for consonants & retroflex vowels.
        if matches!(
            art.tongue_tip,
            TongueTipTarget::Interdental
                | TongueTipTarget::Alveolar
                | TongueTipTarget::Postalveolar
                | TongueTipTarget::Retroflex
                | TongueTipTarget::Palatal
                | TongueTipTarget::Velar
        ) {
            let dot_pt = if art.tongue_tip == TongueTipTarget::Velar {
                pt(body_x.max(150.0), body_y.min(73.0))
            } else {
                pt(tip_x, tip_y)
            };
            s = s.rounded_rect(
                [dot_pt[0] - lw(4.0), dot_pt[1] - lw(4.0), lw(8.0), lw(8.0)],
                lw(4.0),
                warn,
            );
        }

        // 6. Airflow cues (nasal dashed route vs oral airflow arrow).
        if art.nasal {
            for seg in [
                (pt(194.0, 100.0), pt(194.0, 74.0)),
                (pt(188.0, 62.0), pt(162.0, 44.0)),
                (pt(146.0, 38.0), pt(112.0, 42.0)),
                (pt(96.0, 46.0), pt(64.0, 62.0)),
            ] {
                s = s.segment(seg.0, seg.1, lw(2.2), LineCap::Round, teal);
            }
            // Nasal exit arrowhead
            s = s.segment(
                pt(56.0, 66.0),
                pt(66.0, 58.0),
                lw(2.0),
                LineCap::Round,
                teal,
            );
            s = s.segment(
                pt(56.0, 66.0),
                pt(68.0, 68.0),
                lw(2.0),
                LineCap::Round,
                teal,
            );
        } else if is_diphthong && let Some(dest) = art.glide_to {
            // Diphthong tongue glide vector inside oral cavity.
            let x0 = 96.0 + (1.0 - art.vowel_frontness.unwrap_or(0.5)) * 68.0;
            let y0 = 76.0 + art.vowel_height.unwrap_or(0.5) * 44.0;
            let x1 = 96.0 + (1.0 - dest[0]) * 68.0;
            let y1 = 76.0 + dest[1] * 44.0;
            s = s.segment(pt(x0, y0), pt(x1, y1), lw(2.2), LineCap::Round, warn);
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let ah = 7.0;
            s = s.segment(
                pt(x1, y1),
                pt(x1 - ux * ah - uy * 4.0, y1 - uy * ah + ux * 4.0),
                lw(2.0),
                LineCap::Round,
                warn,
            );
            s = s.segment(
                pt(x1, y1),
                pt(x1 - ux * ah + uy * 4.0, y1 - uy * ah - ux * 4.0),
                lw(2.0),
                LineCap::Round,
                warn,
            );
        } else {
            // Subtle oral airflow indicator out past the lips.
            let af_y = (lip_upper_y + lip_lower_y) * 0.5;
            if art.airflow.contains("fricative") || art.airflow.contains("affricate") {
                let wave = Path::new()
                    .move_to(pt(46.0, af_y))
                    .quad_to(pt(38.0, af_y - 4.0), pt(30.0, af_y))
                    .quad_to(pt(22.0, af_y + 4.0), pt(14.0, af_y));
                s = s.stroke_path(&wave, lw(2.0), LineCap::Round, warn);
            } else {
                s = s.segment(
                    pt(46.0, af_y),
                    pt(18.0, af_y),
                    lw(1.8),
                    LineCap::Round,
                    teal,
                );
                s = s.segment(
                    pt(18.0, af_y),
                    pt(25.0, af_y - 4.0),
                    lw(1.8),
                    LineCap::Round,
                    teal,
                );
                s = s.segment(
                    pt(18.0, af_y),
                    pt(25.0, af_y + 4.0),
                    lw(1.8),
                    LineCap::Round,
                    teal,
                );
            }
        }

        // 7. Larynx / vocal-cord vibration indicator at throat base.
        if voiced {
            let mut zig = Path::new().move_to(pt(170.0, 166.0));
            for i in 1..=6 {
                let px = 170.0 + i as f32 * 5.8;
                let py = if i % 2 == 0 { 166.0 } else { 158.0 };
                zig = zig.line_to(pt(px, py));
            }
            s = s.stroke_path(&zig, lw(2.2), LineCap::Round, accent);
        } else {
            for i in 0..3 {
                let x0 = 172.0 + i as f32 * 12.0;
                s = s.segment(
                    pt(x0, 163.0),
                    pt(x0 + 7.0, 163.0),
                    lw(2.0),
                    LineCap::Round,
                    outline,
                );
            }
        }

        s
    })
    .w(w)
    .h(h)
}

/// Logical dimensions for the IPA vowel trapezoid canvas.
pub const VOWEL_TRAP_W: f32 = 540.0;
pub const VOWEL_TRAP_H: f32 = 276.0;

/// Maps normalized `(frontness, height)` in `[0, 1]` to pixel coordinates inside the IPA trapezoid.
pub fn trapezoid_point(frontness: f32, height: f32, w: f32, h: f32) -> [f32; 2] {
    let pad_top = 34.0 * (h / VOWEL_TRAP_H);
    let pad_bottom = 32.0 * (h / VOWEL_TRAP_H);
    let pad_left_top = 56.0 * (w / VOWEL_TRAP_W);
    let pad_left_bot = 176.0 * (w / VOWEL_TRAP_W);
    let pad_right = 46.0 * (w / VOWEL_TRAP_W);

    let ht = height.clamp(0.0, 1.0);
    let fr = frontness.clamp(0.0, 1.0);

    let y = pad_top + ht * (h - pad_top - pad_bottom);
    let left_x = pad_left_top + ht * (pad_left_bot - pad_left_top);
    let right_x = w - pad_right;
    let x = left_x + fr * (right_x - left_x);
    [x, y]
}

/// Draws the classic IPA vowel trapezoid grid and, in diphthong mode, glide vectors connecting
/// each diphthong's start and end positions.
pub fn vowel_trapezoid_backdrop(
    diphthong_mode: bool,
    diphthongs: &[PhonemeEntry],
    selected_id: &str,
    ui: &UiCtx,
) -> El {
    let theme = ui.theme();
    let bg = theme.color_bg_layout;
    let border = theme.color_border_secondary;
    let grid = theme.color_border;
    let primary = theme.primary.base;
    let muted = primary.alpha(0.30);
    let glides: Vec<(String, [f32; 2], [f32; 2])> = if diphthong_mode {
        diphthongs
            .iter()
            .filter_map(|p| {
                let f = p.articulation.vowel_frontness?;
                let h = p.articulation.vowel_height?;
                let dest = p.articulation.glide_to?;
                Some((p.id.clone(), [f, h], dest))
            })
            .collect()
    } else {
        Vec::new()
    };
    let sel = selected_id.to_owned();

    canvas_with(move |size, _scale| {
        let w = size[0];
        let h = size[1];
        let tl = trapezoid_point(0.0, 0.0, w, h);
        let tr = trapezoid_point(1.0, 0.0, w, h);
        let bl = trapezoid_point(0.0, 1.0, w, h);
        let br = trapezoid_point(1.0, 1.0, w, h);

        let mut s = Shape::new()
            .rounded_rect([0.0, 0.0, w, h], 10.0, bg)
            .stroke_with(vec![tl, tr, br, bl], true, 1.6, LineCap::Round, grid);

        // Internal horizontal grid lines (Close-mid / Open-mid).
        for gy in [0.33_f32, 0.67_f32] {
            s = s.segment(
                trapezoid_point(0.0, gy, w, h),
                trapezoid_point(1.0, gy, w, h),
                1.0,
                LineCap::Round,
                border,
            );
        }
        // Central vertical line.
        s = s.segment(
            trapezoid_point(0.5, 0.0, w, h),
            trapezoid_point(0.5, 1.0, w, h),
            1.0,
            LineCap::Round,
            border,
        );

        // Diphthong glide arrows.
        for (id, start, dest) in &glides {
            let p0 = trapezoid_point(start[0], start[1], w, h);
            let p1 = trapezoid_point(dest[0], dest[1], w, h);
            let is_sel = id == &sel;
            let color = if is_sel { primary } else { muted };
            let width = if is_sel { 2.6 } else { 1.4 };
            s = s.segment(p0, p1, width, LineCap::Round, color);
            let dx = p1[0] - p0[0];
            let dy = p1[1] - p0[1];
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let ah = if is_sel { 8.0 } else { 5.5 };
            s = s.segment(
                p1,
                [p1[0] - ux * ah - uy * 3.5, p1[1] - uy * ah + ux * 3.5],
                width,
                LineCap::Round,
                color,
            );
            s = s.segment(
                p1,
                [p1[0] - ux * ah + uy * 3.5, p1[1] - uy * ah - ux * 3.5],
                width,
                LineCap::Round,
                color,
            );
        }

        s
    })
    .w(VOWEL_TRAP_W)
    .h(VOWEL_TRAP_H)
}
