use crate::layout::Rect;
use crate::painter::Painter;
use minimalad_core::theme::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows_numerics::Vector2 as D2D_POINT_2F;

/// Crisp geometric vector icon set rendered natively via Direct2D paths (no emoji glyphs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    Shield,
    ShieldCheck,
    Overview,
    Performance,
    Antivirus,
    DiskUsage,
    Cleanup,
    Startup,
    Screenshot,
    Recording,
    Settings,
    About,
    Refresh,
    Palette,
    Globe,
    Pin,
    Close,
    Search,
    Check,
    Warning,
    Folder,
    Trash,
    Play,
    Pause,
    Stop,
}

pub fn draw_icon(p: &mut Painter<'_>, icon: IconKind, r: Rect, color: ColorRgba) {
    let s = r.w.min(r.h);
    let x = r.x + (r.w - s) * 0.5;
    let y = r.y + (r.h - s) * 0.5;
    let stroke = (s * 0.105).clamp(1.3, 2.4);

    match icon {
        IconKind::Shield | IconKind::ShieldCheck | IconKind::Antivirus => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.50, y + s * 0.08),
                    (x + s * 0.86, y + s * 0.22),
                    (x + s * 0.84, y + s * 0.54),
                    (x + s * 0.50, y + s * 0.92),
                    (x + s * 0.16, y + s * 0.54),
                    (x + s * 0.14, y + s * 0.22),
                ],
                true,
                stroke,
                color,
            );
            if matches!(icon, IconKind::ShieldCheck | IconKind::Antivirus) {
                draw_polyline(
                    p,
                    &[
                        (x + s * 0.33, y + s * 0.50),
                        (x + s * 0.46, y + s * 0.63),
                        (x + s * 0.69, y + s * 0.37),
                    ],
                    false,
                    stroke,
                    color,
                );
            }
        }
        IconKind::Overview => {
            // 2x2 fluent dashboard grid
            let g = s * 0.14;
            let cell = (s - g * 3.0) * 0.5;
            let rad = (s * 0.10).max(1.5);
            p.stroke_rounded_rect(Rect::new(x + g, y + g, cell, cell), rad, stroke, color);
            p.stroke_rounded_rect(
                Rect::new(x + g * 2.0 + cell, y + g, cell, cell),
                rad,
                stroke,
                color,
            );
            p.stroke_rounded_rect(
                Rect::new(x + g, y + g * 2.0 + cell, cell, cell),
                rad,
                stroke,
                color,
            );
            p.stroke_rounded_rect(
                Rect::new(x + g * 2.0 + cell, y + g * 2.0 + cell, cell, cell),
                rad,
                stroke,
                color,
            );
        }
        IconKind::Performance => {
            // Activity pulse waveform
            draw_polyline(
                p,
                &[
                    (x + s * 0.08, y + s * 0.56),
                    (x + s * 0.28, y + s * 0.56),
                    (x + s * 0.40, y + s * 0.20),
                    (x + s * 0.58, y + s * 0.80),
                    (x + s * 0.72, y + s * 0.44),
                    (x + s * 0.92, y + s * 0.44),
                ],
                false,
                stroke,
                color,
            );
        }
        IconKind::DiskUsage => {
            // Hard drive chassis + LED dot
            p.stroke_rounded_rect(
                Rect::new(x + s * 0.12, y + s * 0.22, s * 0.76, s * 0.56),
                s * 0.12,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.14,
                y + s * 0.56,
                x + s * 0.86,
                y + s * 0.56,
                stroke * 0.85,
                color,
            );
            p.fill_circle(x + s * 0.72, y + s * 0.67, s * 0.055, color);
        }
        IconKind::Cleanup | IconKind::Trash => {
            // Clean bin outline
            p.draw_line(
                x + s * 0.16,
                y + s * 0.26,
                x + s * 0.84,
                y + s * 0.26,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.36,
                y + s * 0.14,
                x + s * 0.64,
                y + s * 0.14,
                stroke,
                color,
            );
            draw_polyline(
                p,
                &[
                    (x + s * 0.24, y + s * 0.26),
                    (x + s * 0.30, y + s * 0.86),
                    (x + s * 0.70, y + s * 0.86),
                    (x + s * 0.76, y + s * 0.26),
                ],
                false,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.43,
                y + s * 0.40,
                x + s * 0.43,
                y + s * 0.72,
                stroke * 0.85,
                color,
            );
            p.draw_line(
                x + s * 0.57,
                y + s * 0.40,
                x + s * 0.57,
                y + s * 0.72,
                stroke * 0.85,
                color,
            );
        }
        IconKind::Startup => {
            // Power/launch ring + top vertical stem
            p.stroke_circle(x + s * 0.50, y + s * 0.55, s * 0.32, stroke, color);
            p.draw_line(
                x + s * 0.50,
                y + s * 0.12,
                x + s * 0.50,
                y + s * 0.46,
                stroke,
                color,
            );
        }
        IconKind::Screenshot => {
            // Four corner viewfinder brackets
            let c = s * 0.24;
            let m = s * 0.14;
            draw_polyline(
                p,
                &[(x + m, y + m + c), (x + m, y + m), (x + m + c, y + m)],
                false,
                stroke,
                color,
            );
            draw_polyline(
                p,
                &[
                    (x + s - m - c, y + m),
                    (x + s - m, y + m),
                    (x + s - m, y + m + c),
                ],
                false,
                stroke,
                color,
            );
            draw_polyline(
                p,
                &[
                    (x + m, y + s - m - c),
                    (x + m, y + s - m),
                    (x + m + c, y + s - m),
                ],
                false,
                stroke,
                color,
            );
            draw_polyline(
                p,
                &[
                    (x + s - m - c, y + s - m),
                    (x + s - m, y + s - m),
                    (x + s - m, y + s - m - c),
                ],
                false,
                stroke,
                color,
            );
        }
        IconKind::Recording => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.38, stroke, color);
            p.fill_circle(x + s * 0.50, y + s * 0.50, s * 0.18, color);
        }
        IconKind::Settings => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.18, stroke, color);
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.36, stroke * 0.9, color);
        }
        IconKind::About => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.38, stroke, color);
            p.fill_circle(x + s * 0.50, y + s * 0.32, s * 0.055, color);
            p.draw_line(
                x + s * 0.50,
                y + s * 0.46,
                x + s * 0.50,
                y + s * 0.70,
                stroke,
                color,
            );
        }
        IconKind::Refresh => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.32, stroke, color);
            draw_polyline(
                p,
                &[
                    (x + s * 0.68, y + s * 0.18),
                    (x + s * 0.84, y + s * 0.30),
                    (x + s * 0.68, y + s * 0.38),
                ],
                false,
                stroke,
                color,
            );
        }
        IconKind::Palette => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.36, stroke, color);
            p.fill_circle(x + s * 0.36, y + s * 0.40, s * 0.06, color);
            p.fill_circle(x + s * 0.54, y + s * 0.34, s * 0.06, color);
            p.fill_circle(x + s * 0.66, y + s * 0.48, s * 0.06, color);
        }
        IconKind::Globe => {
            p.stroke_circle(x + s * 0.50, y + s * 0.50, s * 0.36, stroke, color);
            p.draw_line(
                x + s * 0.15,
                y + s * 0.50,
                x + s * 0.85,
                y + s * 0.50,
                stroke * 0.85,
                color,
            );
            p.draw_line(
                x + s * 0.50,
                y + s * 0.15,
                x + s * 0.50,
                y + s * 0.85,
                stroke * 0.85,
                color,
            );
        }
        IconKind::Pin => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.34, y + s * 0.18),
                    (x + s * 0.66, y + s * 0.18),
                    (x + s * 0.60, y + s * 0.52),
                    (x + s * 0.74, y + s * 0.62),
                    (x + s * 0.26, y + s * 0.62),
                    (x + s * 0.40, y + s * 0.52),
                ],
                true,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.50,
                y + s * 0.62,
                x + s * 0.50,
                y + s * 0.88,
                stroke,
                color,
            );
        }
        IconKind::Close => {
            p.draw_line(
                x + s * 0.24,
                y + s * 0.24,
                x + s * 0.76,
                y + s * 0.76,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.76,
                y + s * 0.24,
                x + s * 0.24,
                y + s * 0.76,
                stroke,
                color,
            );
        }
        IconKind::Search => {
            p.stroke_circle(x + s * 0.44, y + s * 0.44, s * 0.26, stroke, color);
            p.draw_line(
                x + s * 0.63,
                y + s * 0.63,
                x + s * 0.84,
                y + s * 0.84,
                stroke,
                color,
            );
        }
        IconKind::Check => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.20, y + s * 0.52),
                    (x + s * 0.42, y + s * 0.74),
                    (x + s * 0.82, y + s * 0.28),
                ],
                false,
                stroke * 1.1,
                color,
            );
        }
        IconKind::Warning => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.50, y + s * 0.14),
                    (x + s * 0.86, y + s * 0.82),
                    (x + s * 0.14, y + s * 0.82),
                ],
                true,
                stroke,
                color,
            );
            p.draw_line(
                x + s * 0.50,
                y + s * 0.38,
                x + s * 0.50,
                y + s * 0.58,
                stroke,
                color,
            );
            p.fill_circle(x + s * 0.50, y + s * 0.70, s * 0.045, color);
        }
        IconKind::Folder => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.12, y + s * 0.24),
                    (x + s * 0.42, y + s * 0.24),
                    (x + s * 0.52, y + s * 0.34),
                    (x + s * 0.88, y + s * 0.34),
                    (x + s * 0.88, y + s * 0.80),
                    (x + s * 0.12, y + s * 0.80),
                ],
                true,
                stroke,
                color,
            );
        }
        IconKind::Play => {
            draw_polyline(
                p,
                &[
                    (x + s * 0.28, y + s * 0.20),
                    (x + s * 0.80, y + s * 0.50),
                    (x + s * 0.28, y + s * 0.80),
                ],
                true,
                stroke,
                color,
            );
        }
        IconKind::Pause => {
            p.draw_line(
                x + s * 0.36,
                y + s * 0.22,
                x + s * 0.36,
                y + s * 0.78,
                stroke * 1.4,
                color,
            );
            p.draw_line(
                x + s * 0.64,
                y + s * 0.22,
                x + s * 0.64,
                y + s * 0.78,
                stroke * 1.4,
                color,
            );
        }
        IconKind::Stop => {
            p.fill_rounded_rect(
                Rect::new(x + s * 0.24, y + s * 0.24, s * 0.52, s * 0.52),
                2.0,
                color,
            );
        }
    }
}

fn draw_polyline(
    p: &mut Painter<'_>,
    pts: &[(f32, f32)],
    closed: bool,
    stroke: f32,
    color: ColorRgba,
) {
    if pts.len() < 2 {
        return;
    }
    let Some(brush) = p.brush(color) else {
        return;
    };
    let Some(style) = p.round_stroke() else {
        return;
    };
    // SAFETY: Standard Direct2D PathGeometry construction & draw.
    unsafe {
        let Ok(geo) = p.factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };
        sink.BeginFigure(
            D2D_POINT_2F {
                X: pts[0].0,
                Y: pts[0].1,
            },
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        for &(px, py) in &pts[1..] {
            sink.AddLine(D2D_POINT_2F { X: px, Y: py });
        }
        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        if sink.Close().is_ok() {
            p.ctx.DrawGeometry(&geo, &brush, stroke, &style);
        }
    }
}
