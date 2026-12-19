use crate::model::{LensIsland, LensMaterial, LensUIStyle, OrbitGeometry, Rgba, SurfaceReadings};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
};

fn skia_color(c: Rgba) -> Color {
    Color::from_rgba(c.r as f32, c.g as f32, c.b as f32, c.a as f32).unwrap_or(Color::TRANSPARENT)
}

fn rgba_to_premul_bgra(pixmap: &Pixmap) -> Vec<u8> {
    let mut out = pixmap.data().to_vec();
    for px in out.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // tiny-skia is premultiplied RGBA -> Win32 UpdateLayeredWindow expects premultiplied BGRA
    }
    out
}

/// Renders the anti-aliased transparent 56x56 floating ball bitmap (premultiplied BGRA).
pub fn render_ball_bgra(readings: &SurfaceReadings, style: LensUIStyle, dark: bool) -> Vec<u8> {
    let Some(mut pixmap) = Pixmap::new(56, 56) else {
        return vec![0; 56 * 56 * 4];
    };
    let material = style.ball();
    let surface = material.surface_rgba(dark, false);
    let ink = material.ink_rgba(dark);
    let accent = material.accent_rgba();

    // Base filled circle
    let mut pb = PathBuilder::new();
    pb.push_circle(28.0, 28.0, 27.0);
    if let Some(circle) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(skia_color(surface));
        paint.anti_alias = true;
        pixmap.fill_path(
            &circle,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );

        if matches!(material, LensMaterial::Glass | LensMaterial::Ink) {
            let mut rim_paint = Paint::default();
            rim_paint.set_color(skia_color(if material == LensMaterial::Glass {
                Rgba::hex(0xFFFFFF, 0.85)
            } else {
                ink
            }));
            rim_paint.anti_alias = true;
            let stroke = Stroke {
                width: 0.8,
                ..Stroke::default()
            };
            pixmap.stroke_path(&circle, &rim_paint, &stroke, Transform::identity(), None);
        }
    }

    // Track ring
    let mut track_pb = PathBuilder::new();
    track_pb.push_circle(28.0, 28.0, 23.0);
    if let Some(track) = track_pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(skia_color(ink.with_alpha(0.14)));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 2.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(&track, &paint, &stroke, Transform::identity(), None);
    }

    // Progress arc
    if let Some(p) = readings.percent.filter(|v| v.is_finite() && *v > 0.0) {
        let sweep = (p.clamp(0.0, 100.0) * 3.6).to_radians();
        let steps = ((sweep * 20.0).ceil() as usize).clamp(4, 96);
        let mut arc_pb = PathBuilder::new();
        for i in 0..=steps {
            let a = -std::f64::consts::FRAC_PI_2 + sweep * (i as f64 / steps as f64);
            let x = (28.0 + 23.0 * a.cos()) as f32;
            let y = (28.0 + 23.0 * a.sin()) as f32;
            if i == 0 {
                arc_pb.move_to(x, y);
            } else {
                arc_pb.line_to(x, y);
            }
        }
        if let Some(arc) = arc_pb.finish() {
            let ring_color = if p >= 90.0 {
                Rgba::hex(0xFF3B30, 1.0)
            } else if p >= 70.0 {
                Rgba::hex(0xFF9500, 1.0)
            } else {
                accent
            };
            let mut paint = Paint::default();
            paint.set_color(skia_color(ring_color));
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 2.2,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&arc, &paint, &stroke, Transform::identity(), None);
        }
    }

    rgba_to_premul_bgra(&pixmap)
}

/// Renders the anti-aliased transparent 256x256 radial 7-island orbit (premultiplied BGRA).
pub fn render_orbit_bgra(selected: Option<LensIsland>, style: LensUIStyle, dark: bool) -> Vec<u8> {
    let dim = OrbitGeometry::DIAMETER as u32;
    let Some(mut pixmap) = Pixmap::new(dim, dim) else {
        return vec![0; (dim * dim * 4) as usize];
    };
    let material = style.island();
    let ink = material.ink_rgba(dark);
    let accent = material.accent_rgba();
    let cx = OrbitGeometry::CENTER.x;
    let cy = OrbitGeometry::CENTER.y;

    for island in LensIsland::ALL {
        let active = selected == Some(island);
        let fill = material.surface_rgba(dark, active);
        let stroke_c = if active {
            accent
        } else {
            ink.with_alpha(if material == LensMaterial::Native {
                0.09
            } else {
                0.2
            })
        };

        let gap = if material == LensMaterial::Porcelain {
            5.0
        } else {
            2.5
        };
        // Convert mathematical CCW angles (where +y is up) to top-down screen y-coords
        let start = (island.start_deg() - gap).to_radians();
        let end = (island.start_deg() - island.span_deg() + gap).to_radians();
        let steps = 24usize;
        let mut pb = PathBuilder::new();
        for i in 0..=steps {
            let a = start + (end - start) * (i as f64 / steps as f64);
            let x = (cx + OrbitGeometry::OUTER_RADIUS * a.cos()) as f32;
            let y = (cy - OrbitGeometry::OUTER_RADIUS * a.sin()) as f32;
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        for i in (0..=steps).rev() {
            let a = start + (end - start) * (i as f64 / steps as f64);
            let x = (cx + OrbitGeometry::INNER_RADIUS * a.cos()) as f32;
            let y = (cy - OrbitGeometry::INNER_RADIUS * a.sin()) as f32;
            pb.line_to(x, y);
        }
        pb.close();

        if let Some(sector) = pb.finish() {
            let mut fp = Paint::default();
            fp.set_color(skia_color(fill));
            fp.anti_alias = true;
            pixmap.fill_path(&sector, &fp, FillRule::Winding, Transform::identity(), None);

            let mut sp = Paint::default();
            sp.set_color(skia_color(stroke_c));
            sp.anti_alias = true;
            let stroke = Stroke {
                width: if active { 1.2 } else { 0.8 },
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&sector, &sp, &stroke, Transform::identity(), None);
        }
    }

    rgba_to_premul_bgra(&pixmap)
}
