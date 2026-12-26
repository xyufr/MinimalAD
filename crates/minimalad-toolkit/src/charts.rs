//! Line charts, rings and bars.

use minimalad_renderer::{Color, Point, Rect, TextStyle, pt, rect};

use crate::ui::{Id, Ui};
use crate::widgets::{SMALL, TITLE};

/// One line. A value that is not a number leaves a gap: nothing was measured there.
#[derive(Clone, Copy, Debug)]
pub struct Series<'a> {
    pub name: &'a str,
    pub color: Color,
    /// Oldest first.
    pub values: &'a [f32],
}

pub struct ChartOptions<'a> {
    /// Top of the scale. `None` follows the largest value.
    pub max: Option<f32>,
    /// Number of samples the full width stands for. The newest is at the right edge.
    pub capacity: usize,
    pub fill: bool,
    /// Lines and labels of the scale.
    pub scale: bool,
    pub format: &'a dyn Fn(f32) -> String,
    /// Label for a sample, given how many samples ago it was. Shown under the mouse.
    pub time: Option<&'a dyn Fn(usize) -> String>,
}

impl Default for ChartOptions<'_> {
    fn default() -> Self {
        Self { max: Some(100.0), capacity: 60, fill: true, scale: false, format: &|v| format!("{v:.0} %"), time: None }
    }
}

/// The next larger of 1, 2, 5 times a power of ten.
pub fn nice_maximum(value: f32) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        return 1.0;
    }
    let power = 10f32.powf(value.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * power).find(|m| *m >= value * 0.9999).unwrap_or(10.0 * power)
}

/// At most `most` points: of each group the smallest and the largest stay, so that peaks survive.
fn thin(values: &[f32], most: usize) -> Vec<(usize, f32)> {
    if values.len() <= most {
        return values.iter().copied().enumerate().collect();
    }
    let group = values.len().div_ceil(most / 2);
    let mut out = Vec::with_capacity(most + 2);
    for (index, chunk) in values.chunks(group).enumerate() {
        let start = index * group;
        if chunk.iter().any(|v| !v.is_finite()) {
            out.extend(chunk.iter().enumerate().map(|(i, v)| (start + i, *v)));
            continue;
        }
        let low = (0..chunk.len()).min_by(|a, b| chunk[*a].total_cmp(&chunk[*b])).unwrap_or(0);
        let high = (0..chunk.len()).max_by(|a, b| chunk[*a].total_cmp(&chunk[*b])).unwrap_or(0);
        out.push((start + low.min(high), chunk[low.min(high)]));
        if low != high {
            out.push((start + low.max(high), chunk[low.max(high)]));
        }
    }
    out
}

impl Ui<'_> {
    pub fn line_chart(&mut self, area: Rect, series: &[Series<'_>], options: &ChartOptions<'_>) {
        let c = self.colors;
        let largest = series.iter().flat_map(|s| s.values).copied().filter(|v| v.is_finite()).fold(0.0, f32::max);
        let max = options.max.unwrap_or_else(|| nice_maximum(largest)).max(f32::MIN_POSITIVE);
        let mut plot = area;
        if options.scale {
            let labels = [max, max / 2.0, 0.0].map(|v| (options.format)(v));
            let style = TextStyle::size(11.0).end();
            let w = labels.iter().map(|l| self.measure(l, &style, 0.0).w).fold(0.0, f32::max);
            let left = plot.cut_left(w + 8.0);
            plot = rect(plot.x, plot.y + 7.0, plot.w, plot.h - 14.0);
            for (i, label) in labels.iter().enumerate() {
                let y = plot.y + plot.h * i as f32 / 2.0;
                self.scene.text(rect(left.x, y - 8.0, w, 16.0), label.as_str(), style, c.text_muted);
                self.separator(rect(plot.x, y, plot.w, 1.0));
            }
        }
        let step = plot.w / (options.capacity.max(2) - 1) as f32;
        // One point per device pixel is the most that can be seen.
        let most = ((plot.w * self.scale) as usize).max(16);
        self.scene.push_clip(plot.outset(1.5), 0.0);
        for s in series {
            let first = s.values.len().saturating_sub(options.capacity);
            let values = &s.values[first..];
            let x0 = plot.right() - step * values.len().saturating_sub(1) as f32;
            let mut run: Vec<Point> = Vec::new();
            let area = options.fill.then(|| (plot.bottom(), s.color.fade(0.16)));
            for (index, value) in thin(values, most).into_iter().chain([(0, f32::NAN)]) {
                if value.is_finite() {
                    let y = plot.bottom() - plot.h * (value / max).clamp(0.0, 1.0);
                    run.push(pt(x0 + step * index as f32, y));
                } else if run.len() == 1 {
                    self.scene.ellipse(rect(run[0].x - 1.0, run[0].y - 1.0, 2.0, 2.0), s.color, None);
                    run.clear();
                } else if !run.is_empty() {
                    let smooth = run.len() < 200;
                    self.scene.curve(std::mem::take(&mut run).into(), smooth, 1.8, s.color, area);
                }
            }
        }
        self.scene.pop_clip();
        if let Some(time) = options.time
            && let Some(mouse) = self.track_mouse(plot)
        {
            let ago = ((plot.right() - mouse.x) / step).round().max(0.0) as usize;
            self.chart_readout(plot, series, ago, plot.right() - ago as f32 * step, max, options, &time(ago));
        }
    }

    fn chart_readout(
        &mut self,
        plot: Rect,
        series: &[Series<'_>],
        ago: usize,
        x: f32,
        max: f32,
        options: &ChartOptions<'_>,
        time: &str,
    ) {
        let c = self.colors;
        let at = |s: &Series<'_>| s.values.len().checked_sub(ago + 1).map(|i| s.values[i]).filter(|v| v.is_finite());
        let lines: Vec<(Color, String, f32)> = series
            .iter()
            .filter_map(|s| at(s).map(|v| (s.color, format!("{}  {}", s.name, (options.format)(v)), v)))
            .collect();
        if lines.is_empty() {
            return;
        }
        self.scene.line(pt(x, plot.y), pt(x, plot.bottom()), 1.0, c.text_muted.fade(0.6));
        for (color, _, value) in &lines {
            let y = plot.bottom() - plot.h * (value / max).clamp(0.0, 1.0);
            self.scene.ellipse(rect(x - 3.5, y - 3.5, 7.0, 7.0), *color, Some((1.5, c.card)));
        }
        let text = lines.iter().map(|l| self.measure(&l.1, &SMALL, 0.0).w + 14.0);
        let w = text.fold(self.measure(time, &SMALL, 0.0).w, f32::max) + 20.0;
        let h = 18.0 * (lines.len() + 1) as f32 + 10.0;
        let left = if x + 12.0 + w > self.size.w - 4.0 { x - 12.0 - w } else { x + 12.0 };
        let box_ = rect(left, (plot.y + 2.0).min(self.size.h - h - 4.0), w, h).snapped(self.scale);
        self.scene.rounded(box_, 6.0, c.popup, Some((1.0, c.popup_border)));
        let mut inside = box_.inset_xy(10.0, 5.0);
        let head = inside.cut_top(18.0);
        self.scene.text(head, time, SMALL, c.text_muted);
        for (color, text, _) in lines {
            let mut line = inside.cut_top(18.0);
            let dot = line.cut_left(14.0);
            self.scene.ellipse(rect(dot.x, dot.y + 5.0, 8.0, 8.0), color, None);
            self.scene.text(line, text, SMALL, c.text);
        }
    }

    /// A ring that fills clockwise, with a value in its middle. `None` shows an empty ring.
    pub fn ring(&mut self, id: impl Into<Id>, area: Rect, share: Option<f32>, width: f32, color: Color, text: &str) {
        let size = area.w.min(area.h);
        let radius = (size - width) / 2.0;
        let center = area.center();
        let track = self.colors.track;
        self.scene.arc(center, radius, 0.0, 1.0, width, track);
        let share = self.animate(id, share.unwrap_or(0.0).clamp(0.0, 1.0), 200);
        if share > 0.002 {
            self.scene.arc(center, radius, 0.0, share, width, color);
        }
        if !text.is_empty() {
            let style = TextStyle { size: (size * 0.22).clamp(11.0, 26.0), ..TITLE }.center();
            let color = self.colors.text;
            self.label(area.centered(size - width * 2.0, style.size * 1.6), text, style, color);
        }
    }

    /// Dots with the names of the lines. Returns the height.
    pub fn legend(&mut self, area: Rect, series: &[(&str, Color)]) -> f32 {
        let mut flow = crate::ui::Flow::new(area, 14.0);
        let color = self.colors.text_secondary;
        for (name, dot) in series {
            let mut place = flow.place(self.measure(name, &SMALL, 0.0).w + 15.0, 18.0);
            let mark = place.cut_left(13.0);
            self.scene.ellipse(rect(mark.x, mark.y + 5.0, 8.0, 8.0), *dot, None);
            place.w += 2.0;
            self.label(place, *name, SMALL, color);
        }
        flow.height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_end_on_round_numbers() {
        assert_eq!(nice_maximum(0.0), 1.0);
        assert_eq!(nice_maximum(3.0), 5.0);
        assert_eq!(nice_maximum(100.0), 100.0);
        assert_eq!(nice_maximum(101.0), 200.0);
    }

    #[test]
    fn thinning_keeps_peaks_and_gaps() {
        let mut values = vec![1.0; 1000];
        values[333] = 90.0;
        values[700] = f32::NAN;
        let thinned = thin(&values, 100);
        assert!(thinned.len() < 160);
        assert!(thinned.contains(&(333, 90.0)));
        assert!(thinned.iter().any(|(i, v)| *i == 700 && v.is_nan()));
        assert!(thinned.is_sorted_by_key(|(i, _)| *i));
    }
}
