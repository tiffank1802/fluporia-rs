//! Rendering of [`fluprodia_core::DiagramData`] with the `plotters`
//! crate: native SVG strings, and (behind the `wasm` feature on a
//! wasm32 target) HTML canvas via `plotters-canvas`.
//!
//! Parity notes versus the Python/matplotlib renderer:
//! - traces, clipping and label *positions/angles* come from
//!   `fluprodia-core` (exact ports of `_iter_isoline_traces` and
//!   `_draw_isoline_label`);
//! - plotters text rotation is limited to quarter turns
//!   (`FontTransform`), so isoline labels bypass plotters text: they
//!   are collected with their exact core tangent angle (pixel-mapped
//!   through the chart) and drawn in a dedicated pass — SVG
//!   `<text transform="rotate(...)">` injection for `render_svg`,
//!   direct `CanvasRenderingContext2d` calls for `render_to_canvas`;
//! - every isoline label gets a knockout halo in the background
//!   colour (SVG `paint-order="stroke"`, or a filled rect + text on
//!   canvas) so no curve crosses the text, mirroring matplotlib's
//!   `bbox` effect;
//! - dashed styles are realised by splitting polylines into dash
//!   sub-segments in normalised axis space (plotters has no dash API);
//! - LaTeX unit strings (`$\frac{…}{…}$`) are off by default
//!   (`latex_units = false`) because plotters renders them literally;
//!   instead units are shown with clean Unicode notation
//!   ([`pretty_unit`]: `m³/kg`, `J/(kg·K)`, …) and isoline values are
//!   rounded to ~4 significant figures ([`format_isoval`]).
//!
//! Visual theme: **dark by default** (black figure/plot background,
//! white frame/ticks/titles, no grid), matching the fluprodia
//! reference figures; [`Theme::Light`] restores the white-background
//! Python look. In the dark theme the default isoline palette is
//! remapped for contrast (solid white entropy network, light-grey
//! quality, mid-grey dashed T/p/h, dimmer dotted volume) unless a
//! per-kind style override is supplied in `RenderOptions::overrides`.

use std::collections::BTreeMap;

use fluprodia_core::diagram::{self, AxisLimits, PlottedTrace, TraceOverride};
use fluprodia_core::model::{DiagramData, FullState};
use fluprodia_core::property::{AxisScale, DiagramType, IsolineKind, Property};
use plotters::coord::ranged1d::{AsRangedCoord, ValueFormatter};
use plotters::coord::Shift;
use plotters::prelude::*;

/// Errors from rendering.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// Core data/projection error.
    #[error(transparent)]
    Core(#[from] fluprodia_core::FluidError),
    /// Plotters drawing backend error.
    #[error("drawing error: {0}")]
    Drawing(String),
    /// Canvas backend could not be created (wrong id / not wasm32).
    #[error("canvas error: {0}")]
    Canvas(String),
}

/// Result alias.
pub type Result<T> = std::result::Result<T, RenderError>;

// ---------------------------------------------------------------------
// Options & cycle overlay
// ---------------------------------------------------------------------

/// Colour theme of the rendered figure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// Black figure/plot background, white frame, ticks, titles and
    /// labels, no grid by default — the fluprodia reference look.
    #[default]
    Dark,
    /// White background, black frame/text — the Python/matplotlib
    /// look with the core default isoline styles.
    Light,
}

impl Theme {
    /// Parse `"dark"` / `"light"` (JS API spelling).
    pub fn from_name(name: &str) -> std::result::Result<Self, String> {
        match name {
            "dark" => Ok(Theme::Dark),
            "light" => Ok(Theme::Light),
            other => Err(format!(
                "unknown theme '{other}'; expected 'dark' or 'light'"
            )),
        }
    }

    /// Figure/plot background colour.
    pub fn background(self) -> RGBColor {
        match self {
            Theme::Dark => RGBColor(0, 0, 0),
            Theme::Light => RGBColor(255, 255, 255),
        }
    }

    /// Frame, tick, title and label colour.
    pub fn foreground(self) -> RGBColor {
        match self {
            Theme::Dark => RGBColor(255, 255, 255),
            Theme::Light => RGBColor(0, 0, 0),
        }
    }

    /// Background as CSS hex (label halos, SVG injection).
    pub fn background_css(self) -> &'static str {
        match self {
            Theme::Dark => "#000000",
            Theme::Light => "#FFFFFF",
        }
    }

    /// Foreground as CSS hex.
    pub fn foreground_css(self) -> &'static str {
        match self {
            Theme::Dark => "#FFFFFF",
            Theme::Light => "#000000",
        }
    }

    fn rgb_components(self) -> (u8, u8, u8) {
        let c = self.foreground();
        (c.0, c.1, c.2)
    }
}

/// Options for rendering one diagram.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    /// Diagram type to project onto.
    pub diagram_type: DiagramType,
    /// Axis limits in display units.
    pub limits: AxisLimits,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Optional chart title/caption.
    pub title: Option<String>,
    /// Draw isoline labels (Python default: yes).
    pub show_labels: bool,
    /// Draw the saturation dome when available.
    pub show_saturation: bool,
    /// Use LaTeX-style fraction unit strings in labels (default false;
    /// see crate docs).
    pub latex_units: bool,
    /// Per-kind trace overrides (values/style/labels).
    pub overrides: BTreeMap<IsolineKind, TraceOverride>,
    /// Optional thermodynamic cycle overlay.
    pub cycle: Option<CycleOverlay>,
    /// Colour theme (default [`Theme::Dark`]).
    pub theme: Theme,
    /// Draw major/minor grid lines (default false — reference style
    /// has no grid; axis ticks/labels/frame are drawn either way).
    pub grid: bool,
}

impl RenderOptions {
    /// New options with default size (960x600), labels on, saturation on.
    pub fn new(diagram_type: DiagramType, limits: AxisLimits) -> Self {
        RenderOptions {
            diagram_type,
            limits,
            width: 960,
            height: 600,
            title: None,
            show_labels: true,
            show_saturation: true,
            latex_units: false,
            overrides: BTreeMap::new(),
            cycle: None,
            theme: Theme::Dark,
            grid: false,
        }
    }

    /// Set the output size.
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.width = width.max(1);
        self.height = height.max(1);
        self
    }

    /// Set the chart title.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Attach a cycle overlay.
    pub fn with_cycle(mut self, cycle: CycleOverlay) -> Self {
        self.cycle = Some(cycle);
        self
    }

    /// Set the colour theme.
    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    /// Enable major/minor grid lines.
    pub fn with_grid(mut self, grid: bool) -> Self {
        self.grid = grid;
        self
    }
}

/// One numbered cycle point (SI state + optional label).
#[derive(Debug, Clone)]
pub struct CyclePoint {
    /// Full SI state of the point.
    pub state: FullState,
    /// Label text; `None` means the 1-based sequence number.
    pub label: Option<String>,
}

/// A thermodynamic cycle drawn over the diagram background:
/// segments between consecutive points (and, when `closed`, from the
/// last point back to the first), plus numbered point markers.
#[derive(Debug, Clone)]
pub struct CycleOverlay {
    /// Points in cycle order.
    pub points: Vec<CyclePoint>,
    /// Close the polygon (last -> first).
    pub closed: bool,
    /// Segment/point colour (CSS/hex). Default matplotlib-ish red.
    pub color: String,
}

impl CycleOverlay {
    /// Build from SI states, numbering points 1..n, closed by default.
    pub fn from_states(states: Vec<FullState>) -> Self {
        CycleOverlay {
            points: states
                .into_iter()
                .map(|state| CyclePoint { state, label: None })
                .collect(),
            closed: true,
            color: "#d62728".to_owned(),
        }
    }

    /// Set the overlay colour.
    pub fn with_color(mut self, color: impl Into<String>) -> Self {
        self.color = color.into();
        self
    }
}

// ---------------------------------------------------------------------
// Colour / style helpers
// ---------------------------------------------------------------------

/// Parse a matplotlib/CSS colour string into an RGB colour.
/// Supports `#rrggbb`, `#rgb`, common CSS names and matplotlib's
/// `tab:` palette; unknown strings fall back to `#363636`
/// (the Python default isoline colour).
pub fn parse_color(s: &str) -> RGBColor {
    let named: &[(&str, (u8, u8, u8))] = &[
        ("black", (0, 0, 0)),
        ("white", (255, 255, 255)),
        ("red", (255, 0, 0)),
        ("green", (0, 128, 0)),
        ("lime", (0, 255, 0)),
        ("blue", (0, 0, 255)),
        ("gray", (128, 128, 128)),
        ("grey", (128, 128, 128)),
        ("orange", (255, 165, 0)),
        ("cyan", (0, 255, 255)),
        ("magenta", (255, 0, 255)),
        ("yellow", (255, 255, 0)),
        ("purple", (128, 0, 128)),
        ("brown", (165, 42, 42)),
        ("pink", (255, 192, 203)),
        // matplotlib tab10
        ("tab:blue", (31, 119, 180)),
        ("tab:orange", (255, 127, 14)),
        ("tab:green", (44, 160, 44)),
        ("tab:red", (214, 39, 40)),
        ("tab:purple", (148, 103, 189)),
        ("tab:brown", (140, 86, 75)),
        ("tab:pink", (227, 119, 194)),
        ("tab:gray", (127, 127, 127)),
        ("tab:olive", (188, 189, 34)),
        ("tab:cyan", (23, 190, 207)),
    ];
    if let Some((_, (r, g, b))) = named.iter().find(|(n, _)| *n == s) {
        return RGBColor(*r, *g, *b);
    }
    let hex = s.trim_start_matches('#');
    if hex.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        ) {
            return RGBColor(r, g, b);
        }
    } else if hex.len() == 3 {
        let expanded: String = hex.chars().flat_map(|c| [c, c]).collect();
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&expanded[0..2], 16),
            u8::from_str_radix(&expanded[2..4], 16),
            u8::from_str_radix(&expanded[4..6], 16),
        ) {
            return RGBColor(r, g, b);
        }
    }
    RGBColor(0x36, 0x36, 0x36)
}

fn shape_style(color: &str, linewidth: f64) -> ShapeStyle {
    ShapeStyle {
        color: parse_color(color).into(),
        filled: false,
        stroke_width: (linewidth.max(0.1)).round().max(1.0) as u32,
    }
}

/// Dash pattern in normalised axis coordinates (dash, gap, dash, gap…).
/// `None` means solid.
fn dash_pattern(linestyle: &str) -> Option<&'static [f64]> {
    match linestyle {
        "-" | "solid" => None,
        "--" | "dashed" => Some(&[0.025, 0.018]),
        "-." | "dashdot" => Some(&[0.032, 0.012, 0.004, 0.012]),
        ":" | "dotted" => Some(&[0.004, 0.014]),
        _ => None,
    }
}

// Normalised axis transforms (linear/log), forward and inverse.
fn norm(v: f64, min: f64, max: f64, scale: AxisScale) -> Option<f64> {
    match scale {
        AxisScale::Linear => {
            if max == min {
                None
            } else {
                Some((v - min) / (max - min))
            }
        }
        AxisScale::Log => {
            if v <= 0.0 || min <= 0.0 || max <= 0.0 || max == min {
                None
            } else {
                Some((v.ln() - min.ln()) / (max.ln() - min.ln()))
            }
        }
    }
}

fn denorm(u: f64, min: f64, max: f64, scale: AxisScale) -> f64 {
    match scale {
        AxisScale::Linear => min + u * (max - min),
        AxisScale::Log => (min.ln() + u * (max.ln() - min.ln())).exp(),
    }
}

/// Split a polyline (display coords) into dash sub-polylines.
/// Solid styles return the polyline unchanged (as a single run).
/// Points whose normalised coordinates are invalid (non-positive on a
/// log axis, non-finite) break the run.
fn dash_runs(
    points: &[(f64, f64)],
    limits: &AxisLimits,
    x_scale: AxisScale,
    y_scale: AxisScale,
    pattern: Option<&[f64]>,
) -> Vec<Vec<(f64, f64)>> {
    // Normalised points (None breaks runs).
    let normed: Vec<Option<(f64, f64)>> = points
        .iter()
        .map(|&(x, y)| {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            match (
                norm(x, limits.x_min, limits.x_max, x_scale),
                norm(y, limits.y_min, limits.y_max, y_scale),
            ) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => None,
            }
        })
        .collect();

    let to_data = |(u, v): (f64, f64)| {
        (
            denorm(u, limits.x_min, limits.x_max, x_scale),
            denorm(v, limits.y_min, limits.y_max, y_scale),
        )
    };

    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let pattern: &[f64] = pattern.unwrap_or(&[]);
    let solid = pattern.is_empty();

    // Continuous runs of valid points first.
    let mut continuous: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();
    for p in &normed {
        match p {
            Some(pt) => current.push(*pt),
            None => {
                if current.len() >= 2 {
                    continuous.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
        }
    }
    if current.len() >= 2 {
        continuous.push(current);
    }

    if solid {
        return continuous
            .into_iter()
            .map(|run| run.into_iter().map(to_data).collect())
            .collect();
    }

    for run in continuous {
        let mut dash_run: Vec<(f64, f64)> = Vec::new();
        let mut pattern_idx = 0usize;
        let mut remaining = pattern[0];
        let mut drawing = true;
        for segment in run.windows(2) {
            let (a, b) = (segment[0], segment[1]);
            let seg_len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            if seg_len == 0.0 {
                continue;
            }
            let dir = ((b.0 - a.0) / seg_len, (b.1 - a.1) / seg_len);
            let mut done = 0.0f64;
            while done < seg_len {
                let step = remaining.min(seg_len - done);
                let p0 = (a.0 + dir.0 * done, a.1 + dir.1 * done);
                let p1 = (a.0 + dir.0 * (done + step), a.1 + dir.1 * (done + step));
                if drawing {
                    if dash_run.is_empty() {
                        dash_run.push(p0);
                    }
                    dash_run.push(p1);
                }
                done += step;
                remaining -= step;
                if remaining <= 1e-12 {
                    pattern_idx = (pattern_idx + 1) % pattern.len();
                    remaining = pattern[pattern_idx];
                    drawing = !drawing;
                    if !drawing && dash_run.len() >= 2 {
                        runs.push(dash_run.clone().into_iter().map(to_data).collect());
                        dash_run.clear();
                    }
                }
            }
        }
        if dash_run.len() >= 2 {
            runs.push(dash_run.into_iter().map(to_data).collect());
        }
    }
    runs
}

fn trace_points(trace: &PlottedTrace) -> Vec<(f64, f64)> {
    trace
        .x
        .iter()
        .copied()
        .zip(trace.y.iter().copied())
        .collect()
}

/// Clean Unicode rendering of a display unit string for axis and
/// isoline labels: `m^3/kg` -> `m³/kg`, `J/kgK` / `J/kg/K` /
/// `J/(kg*K)` -> `J/(kg·K)`, `cm3/kg` -> `cm³/kg`, etc. Units that
/// need no cleanup (`bar`, `kJ/kg`, `°C`, `%`, …) pass through.
pub fn pretty_unit(unit: &str) -> String {
    let s = unit.trim();
    // Entropy-like compound units: <num>/kgK, <num>/kg/K, <num>/(kg*K).
    if let Some((num, rest)) = s.split_once('/') {
        if rest == "kgK" || rest == "kg/K" || rest == "(kg*K)" || rest == "(kg·K)" {
            return format!("{num}/(kg·K)");
        }
    }
    s.replace("cm3/", "cm³/")
        .replace("m**3/", "m³/")
        .replace("m^3/", "m³/")
        .replace("m3/", "m³/")
        .replace("^3", "³")
        .replace("^2", "²")
}

/// Format an isoline value with ~4 significant figures, trimming
/// padding zeros but keeping one decimal (`606.36167302` -> `606.4`,
/// `100.0` -> `100.0`, `0.30000000004` -> `0.3`, `0.001364` stays
/// `0.001364`). Non-finite values fall back to Python-style formatting.
pub fn format_isoval(value: f64) -> String {
    if !value.is_finite() {
        return diagram::python_float_str(value);
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    let exp = value.abs().log10().floor() as i32;
    let decimals = (3 - exp).clamp(0, 15) as usize;
    let raw = format!("{value:.decimals$}");
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.contains('.') {
        trimmed.to_owned()
    } else {
        // Fraction was all zeros: keep one decimal ("100.0").
        format!("{trimmed}.0")
    }
}

/// Rewrite the leading number of a core label text (`"<value> <unit>"`)
/// with [`format_isoval`]; unparseable prefixes pass through unchanged.
fn reformat_label_text(text: &str) -> String {
    if let Some((num, rest)) = text.split_once(' ') {
        if let Ok(value) = num.parse::<f64>() {
            return format!("{} {}", format_isoval(value), rest);
        }
    }
    text.to_owned()
}

/// Effective (colour, linestyle, linewidth) for a trace under `theme`.
/// Explicit per-kind style overrides are always respected; in the
/// light theme the core (Python) defaults are used verbatim. In the
/// dark theme the palette is remapped for contrast on black: entropy
/// is the bright solid network, quality light grey solid, T/p/h
/// mid-grey dashed, volume dimmer dotted.
fn effective_trace_style(
    kind: IsolineKind,
    base: &fluprodia_core::property::LineStyle,
    theme: Theme,
    has_style_override: bool,
) -> (String, String, f64) {
    if has_style_override || theme == Theme::Light {
        return (base.color.clone(), base.linestyle.clone(), base.linewidth);
    }
    let (color, linestyle) = match kind {
        IsolineKind::Entropy => ("#FFFFFF", "-"),
        IsolineKind::Quality => ("#D8D8D8", "-"),
        IsolineKind::Pressure => ("#9A9A9A", "--"),
        IsolineKind::Temperature => ("#9A9A9A", "--"),
        IsolineKind::Enthalpy => ("#9A9A9A", "--"),
        IsolineKind::Volume => ("#767676", ":"),
    };
    (color.to_owned(), linestyle.to_owned(), base.linewidth)
}

/// Isoline label font size in pixels (SVG text and canvas pass).
const LABEL_FONT_SIZE: f64 = 13.0;

/// An isoline label collected during chart drawing, in exact pixel
/// coordinates of the output (from `ChartContext::backend_coord`),
/// with its readability-folded screen rotation in degrees.
#[derive(Debug, Clone)]
pub(crate) struct PendingLabel {
    pub kind: IsolineKind,
    pub x_px: i32,
    pub y_px: i32,
    /// Screen rotation (SVG/canvas convention: clockwise positive,
    /// y down), folded into (-90, 90] so text is never upside down.
    pub angle_deg: f64,
    pub text: String,
}

/// Fold a screen angle into (-90, 90] by adding/subtracting 180°,
/// so labels are never upside down (core angles are already tangent;
/// this only removes the 180° ambiguity of a line direction).
fn fold_angle(angle_deg: f64) -> f64 {
    if !angle_deg.is_finite() {
        return 0.0;
    }
    let mut a = angle_deg;
    while a > 90.0 {
        a -= 180.0;
    }
    while a <= -90.0 {
        a += 180.0;
    }
    a
}

/// Priority rank for collision resolution (lower = kept first):
/// the entropy network and quality lines keep their labels preferentially.
fn label_priority(kind: IsolineKind) -> u8 {
    match kind {
        IsolineKind::Entropy => 0,
        IsolineKind::Quality => 1,
        IsolineKind::Temperature => 2,
        IsolineKind::Pressure => 3,
        IsolineKind::Enthalpy => 4,
        IsolineKind::Volume => 5,
    }
}

/// Axis-aligned bounding box `(min_x, min_y, max_x, max_y)` in pixels
/// of a rotated label, using a conservative text-width estimate
/// (0.62 em per character at the label font size).
fn label_bbox(label: &PendingLabel) -> (f64, f64, f64, f64) {
    let w = label.text.chars().count() as f64 * LABEL_FONT_SIZE * 0.62;
    let h = LABEL_FONT_SIZE;
    let rad = label.angle_deg.to_radians();
    let (sin, cos) = rad.sin_cos();
    let cx = label.x_px as f64;
    let cy = label.y_px as f64;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (dx, dy) in [
        (-w / 2.0, -h / 2.0),
        (w / 2.0, -h / 2.0),
        (w / 2.0, h / 2.0),
        (-w / 2.0, h / 2.0),
    ] {
        let px = cx + dx * cos - dy * sin;
        let py = cy + dx * sin + dy * cos;
        min_x = min_x.min(px);
        max_x = max_x.max(px);
        min_y = min_y.min(py);
        max_y = max_y.max(py);
    }
    (min_x, min_y, max_x, max_y)
}

/// Drop labels that fall outside the plot area or collide with an
/// already-kept label (priority order: entropy, quality, …). This is
/// the renderer's overlap guard on top of the core placement logic.
fn filter_labels(labels: Vec<PendingLabel>, axes_rect: (f64, f64, f64, f64)) -> Vec<PendingLabel> {
    let mut sorted = labels;
    sorted.sort_by_key(|label| label_priority(label.kind));
    let mut accepted: Vec<PendingLabel> = Vec::new();
    let mut boxes: Vec<(f64, f64, f64, f64)> = Vec::new();
    for label in sorted {
        // Try the original anchor, then shifts along the curve
        // tangent (both directions) before giving up on this label.
        let text_w = label.text.chars().count() as f64 * LABEL_FONT_SIZE * 0.62;
        let rad = label.angle_deg.to_radians();
        let (sin, cos) = rad.sin_cos();
        let step = text_w / 2.0 + 6.0;
        let offsets = [0.0, step, -step, 2.0 * step, -2.0 * step];
        let mut placed: Option<PendingLabel> = None;
        for off in offsets {
            let cand = PendingLabel {
                x_px: (label.x_px as f64 + cos * off).round() as i32,
                y_px: (label.y_px as f64 + sin * off).round() as i32,
                ..label.clone()
            };
            // Anchor must stay inside the plot area (the halo may
            // legitimately paint a few pixels over the frame).
            if (cand.x_px as f64) < axes_rect.0
                || (cand.x_px as f64) > axes_rect.2
                || (cand.y_px as f64) < axes_rect.1
                || (cand.y_px as f64) > axes_rect.3
            {
                continue;
            }
            let (x0, y0, x1, y1) = label_bbox(&cand);
            let collides = boxes
                .iter()
                .any(|b| x0 < b.2 + 2.0 && x1 > b.0 - 2.0 && y0 < b.3 + 2.0 && y1 > b.1 - 2.0);
            if !collides {
                boxes.push((x0, y0, x1, y1));
                placed = Some(cand);
                break;
            }
        }
        if let Some(label) = placed {
            accepted.push(label);
        }
    }
    accepted
}

// ---------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------

fn draw_diagram_generic<DB>(
    backend: DB,
    data: &DiagramData,
    opts: &RenderOptions,
) -> Result<Vec<PendingLabel>>
where
    DB: DrawingBackend,
    DB::ErrorType: std::fmt::Debug,
{
    let root = backend.into_drawing_area();
    root.fill(&opts.theme.background())
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;

    let diagram_type = opts.diagram_type;
    match (diagram_type.x_scale(), diagram_type.y_scale()) {
        (AxisScale::Linear, AxisScale::Linear) => draw_with_ranges(
            &root,
            data,
            opts,
            opts.limits.x_min..opts.limits.x_max,
            opts.limits.y_min..opts.limits.y_max,
        ),
        (AxisScale::Linear, AxisScale::Log) => draw_with_ranges(
            &root,
            data,
            opts,
            opts.limits.x_min..opts.limits.x_max,
            (opts.limits.y_min..opts.limits.y_max).log_scale(),
        ),
        (AxisScale::Log, AxisScale::Linear) => draw_with_ranges(
            &root,
            data,
            opts,
            (opts.limits.x_min..opts.limits.x_max).log_scale(),
            opts.limits.y_min..opts.limits.y_max,
        ),
        (AxisScale::Log, AxisScale::Log) => draw_with_ranges(
            &root,
            data,
            opts,
            (opts.limits.x_min..opts.limits.x_max).log_scale(),
            (opts.limits.y_min..opts.limits.y_max).log_scale(),
        ),
    }
}

fn draw_with_ranges<DB, XR, YR>(
    root: &DrawingArea<DB, Shift>,
    data: &DiagramData,
    opts: &RenderOptions,
    x_range: XR,
    y_range: YR,
) -> Result<Vec<PendingLabel>>
where
    DB: DrawingBackend,
    DB::ErrorType: std::fmt::Debug,
    XR: AsRangedCoord<Value = f64> + Clone,
    XR::CoordDescType: ValueFormatter<f64>,
    YR: AsRangedCoord<Value = f64>,
    YR::CoordDescType: ValueFormatter<f64>,
{
    let drawing_area = root.clone();
    let mut builder = ChartBuilder::on(&drawing_area);
    if let Some(title) = &opts.title {
        let mut caption_style = TextStyle::from(("sans-serif", 20).into_font());
        caption_style.color = plotters::style::Color::to_backend_color(&opts.theme.foreground());
        builder.caption(title.as_str(), caption_style);
    }
    builder
        .margin(10)
        .x_label_area_size(40)
        .y_label_area_size(55);

    let mut chart = builder
        .build_cartesian_2d(x_range, y_range)
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
    chart
        .plotting_area()
        .fill(&opts.theme.background())
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;

    let x_property = opts.diagram_type.x_property();
    let y_property = opts.diagram_type.y_property();
    let display_unit = |property: Property| {
        if opts.latex_units {
            diagram::beautiful_unit_string(data.units.unit(property))
        } else {
            pretty_unit(data.units.unit(property))
        }
    };
    let fg = opts.theme.foreground();
    let (fr, fgc, fb) = opts.theme.rgb_components();
    let tick_style = TextStyle::from(("sans-serif", 13).into_font()).color(&fg);
    {
        let mut mesh = chart.configure_mesh();
        mesh.x_desc(format!(
            "{} in {}",
            x_property.key(),
            display_unit(x_property)
        ))
        .y_desc(format!(
            "{} in {}",
            y_property.key(),
            display_unit(y_property)
        ))
        .axis_style(ShapeStyle {
            color: fg.into(),
            filled: false,
            stroke_width: 1,
        })
        .label_style(tick_style.clone())
        .axis_desc_style(tick_style);
        if opts.grid {
            mesh.bold_line_style(ShapeStyle {
                color: RGBAColor(fr, fgc, fb, 0.35),
                filled: false,
                stroke_width: 1,
            })
            .light_line_style(ShapeStyle {
                color: RGBAColor(fr, fgc, fb, 0.15),
                filled: false,
                stroke_width: 1,
            });
        } else {
            mesh.disable_mesh();
        }
        mesh.draw()
            .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
    }
    // Full four-sided frame (plotters' mesh only draws bottom/left axes).
    chart
        .draw_series([Rectangle::new(
            [
                (opts.limits.x_min, opts.limits.y_min),
                (opts.limits.x_max, opts.limits.y_max),
            ],
            ShapeStyle {
                color: fg.into(),
                filled: false,
                stroke_width: 1,
            },
        )])
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;

    let traces = diagram::build_traces(data, opts.diagram_type, &opts.limits, &opts.overrides);
    let x_scale = opts.diagram_type.x_scale();
    let y_scale = opts.diagram_type.y_scale();

    // Saturation dome first (under the isolines' Q=0/Q=1 curves is
    // fine too, but drawing it allows a distinct thick line).
    if opts.show_saturation {
        if let Some(sat) = &data.saturation {
            let dome_style = shape_style(opts.theme.foreground_css(), 1.5);
            for branch in [&sat.liquid, &sat.vapor] {
                let points = branch_points(data, branch, x_property, y_property);
                for run in dash_runs(&points, &opts.limits, x_scale, y_scale, None) {
                    let coords = run.to_vec();
                    chart
                        .draw_series([PathElement::new(coords, dome_style)])
                        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
                }
            }
        }
    }

    // Exact pixel geometry of the axes area, via the chart's own
    // coordinate mapping. Used both for the core label angles
    // (pixel aspect ratio) and for pixel-exact label placement.
    let (ax0, ay0) = chart.backend_coord(&(opts.limits.x_min, opts.limits.y_min));
    let (ax1, ay1) = chart.backend_coord(&(opts.limits.x_max, opts.limits.y_max));
    let axes_rect = (
        ax0.min(ax1) as f64,
        ay0.min(ay1) as f64,
        ax0.max(ax1) as f64,
        ay0.max(ay1) as f64,
    );
    let area_w = (ax1 - ax0).abs().max(1) as f64;
    let area_h = (ay1 - ay0).abs().max(1) as f64;
    let mut pending_labels: Vec<PendingLabel> = Vec::new();

    for trace in &traces {
        let has_style_override = opts
            .overrides
            .get(&trace.kind)
            .is_some_and(|ov| ov.style.is_some());
        let (eff_color, eff_linestyle, eff_linewidth) =
            effective_trace_style(trace.kind, &trace.style, opts.theme, has_style_override);
        let style = shape_style(&eff_color, eff_linewidth);
        let pattern = dash_pattern(&eff_linestyle);
        for run in dash_runs(
            &trace_points(trace),
            &opts.limits,
            x_scale,
            y_scale,
            pattern,
        ) {
            let coords = run.to_vec();
            chart
                .draw_series([PathElement::new(coords, style)])
                .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
        }

        if opts.show_labels {
            let kind_property = trace.kind.property();
            let unit_text = if opts.latex_units {
                data.units.unit(kind_property).to_owned()
            } else {
                pretty_unit(data.units.unit(kind_property))
            };
            for label in diagram::label_placements(
                trace,
                opts.diagram_type,
                &opts.limits,
                area_w,
                area_h,
                &unit_text,
                opts.latex_units,
            ) {
                let (px, py) = chart.backend_coord(&(label.x, label.y));
                pending_labels.push(PendingLabel {
                    kind: trace.kind,
                    x_px: px,
                    y_px: py,
                    // Core angle is mathematical (CCW, y up); screen
                    // rotation is clockwise (y down): negate, fold.
                    angle_deg: fold_angle(-label.angle_deg),
                    text: reformat_label_text(&label.text),
                });
            }
        }
    }

    // Cycle overlay.
    if let Some(cycle) = &opts.cycle {
        let style = shape_style(&cycle.color, 1.5);
        let mut projected: Vec<(f64, f64)> = Vec::new();
        for point in &cycle.points {
            let x = data.units.from_si(point.state.get(x_property), x_property);
            let y = data.units.from_si(point.state.get(y_property), y_property);
            projected.push((x, y));
        }
        let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
        for pair in projected.windows(2) {
            segments.push(pair.to_vec());
        }
        if cycle.closed && projected.len() > 2 {
            segments.push(vec![*projected.last().unwrap(), projected[0]]);
        }
        for segment in &segments {
            let coords = segment.to_vec();
            chart
                .draw_series([PathElement::new(coords, style)])
                .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
        }
        for (i, point) in cycle.points.iter().enumerate() {
            let coord = projected[i];
            chart
                .draw_series([Circle::new(coord, 4, style.filled())])
                .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
            let label = point.label.clone().unwrap_or_else(|| (i + 1).to_string());
            // Offset the number by ~1.5% of each axis range (in
            // normalised terms, then denormalised).
            let (x, y) = projected[i];
            let lx = denorm(
                norm(x, opts.limits.x_min, opts.limits.x_max, x_scale).unwrap_or(0.0) + 0.015,
                opts.limits.x_min,
                opts.limits.x_max,
                x_scale,
            );
            let ly = denorm(
                norm(y, opts.limits.y_min, opts.limits.y_max, y_scale).unwrap_or(0.0) + 0.02,
                opts.limits.y_min,
                opts.limits.y_max,
                y_scale,
            );
            let text_color = parse_color(&cycle.color);
            chart
                .draw_series([Text::new(
                    label,
                    (lx, ly),
                    TextStyle::from(("sans-serif", 14).into_font()).color(&text_color),
                )])
                .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
        }
    }

    let visible_labels = filter_labels(pending_labels, axes_rect);

    root.present()
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
    Ok(visible_labels)
}

fn branch_points(
    data: &DiagramData,
    branch: &fluprodia_core::model::StateCurve,
    x_property: Property,
    y_property: Property,
) -> Vec<(f64, f64)> {
    let xs = data.units.from_si_slice(branch.get(x_property), x_property);
    let ys = data.units.from_si_slice(branch.get(y_property), y_property);
    xs.into_iter().zip(ys).collect()
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn fmt_angle(angle_deg: f64) -> String {
    let rounded = (angle_deg * 10.0).round() / 10.0;
    if rounded == rounded.trunc() {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.1}")
    }
}

/// Inject the collected isoline labels into the generated SVG as
/// free-angle `<text>` elements with a background-coloured halo
/// (`paint-order="stroke"` knockout), on top of the plotters drawing.
fn inject_svg_labels(svg: &mut String, labels: &[PendingLabel], theme: Theme) {
    if labels.is_empty() {
        return;
    }
    let fg = theme.foreground_css();
    let bg = theme.background_css();
    let mut elements = String::new();
    for label in labels {
        elements.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" transform=\"rotate({} {} {})\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"{}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"3\" paint-order=\"stroke\" stroke-linejoin=\"round\">{}</text>\n",
            label.x_px,
            label.y_px,
            fmt_angle(label.angle_deg),
            label.x_px,
            label.y_px,
            LABEL_FONT_SIZE as u32,
            fg,
            bg,
            xml_escape(&label.text),
        ));
    }
    match svg.rfind("</svg>") {
        Some(pos) => svg.insert_str(pos, &elements),
        None => svg.push_str(&elements),
    }
}

/// Render to an SVG string (native). Isoline labels are added as a
/// post-pass with exact tangent rotation and knockout halo (see
/// crate docs), which plotters' quarter-turn text cannot express.
pub fn render_svg(data: &DiagramData, opts: &RenderOptions) -> Result<String> {
    let mut output = String::new();
    let labels = {
        let backend = SVGBackend::with_string(&mut output, (opts.width, opts.height));
        draw_diagram_generic(backend, data, opts)?
    };
    inject_svg_labels(&mut output, &labels, opts.theme);
    Ok(output)
}

/// Draw collected isoline labels directly on a canvas with
/// `save/translate/rotate/fillText` and a background-coloured halo
/// rectangle behind each text (free angle, knockout effect).
#[cfg(target_arch = "wasm32")]
fn draw_labels_on_canvas(canvas_id: &str, labels: &[PendingLabel], theme: Theme) -> Result<()> {
    if labels.is_empty() {
        return Ok(());
    }
    use wasm_bindgen::JsCast;
    use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

    let canvas_err = |msg: &str| RenderError::Canvas(msg.to_owned());
    let window = web_sys::window().ok_or_else(|| canvas_err("no window"))?;
    let document = window.document().ok_or_else(|| canvas_err("no document"))?;
    let element = document
        .get_element_by_id(canvas_id)
        .ok_or_else(|| canvas_err(&format!("no canvas element with id '{canvas_id}'")))?;
    let canvas: HtmlCanvasElement = element
        .dyn_into()
        .map_err(|_| canvas_err("element is not a canvas"))?;
    let context_value = canvas
        .get_context("2d")
        .map_err(|_| canvas_err("could not create 2d context"))?
        .ok_or_else(|| canvas_err("2d context unavailable"))?;
    let ctx: CanvasRenderingContext2d = context_value
        .dyn_into()
        .map_err(|_| canvas_err("context is not a CanvasRenderingContext2d"))?;

    ctx.set_font(&format!("{}px sans-serif", LABEL_FONT_SIZE as u32));
    // Text is centred manually (see fill_text offset below) instead
    // of set_text_align/set_text_baseline, whose signatures differ
    // between web-sys versions (&str vs enum).

    let bg_value = wasm_bindgen::JsValue::from_str(theme.background_css());
    let fg_value = wasm_bindgen::JsValue::from_str(theme.foreground_css());
    let pad = 3.0;
    for label in labels {
        ctx.save();
        ctx.translate(label.x_px as f64, label.y_px as f64);
        ctx.rotate(label.angle_deg.to_radians());
        let text_width = ctx
            .measure_text(&label.text)
            .map(|metrics| metrics.width())
            .unwrap_or_else(|_| label.text.chars().count() as f64 * LABEL_FONT_SIZE * 0.62);
        ctx.set_fill_style(&bg_value);
        ctx.fill_rect(
            -text_width / 2.0 - pad,
            -LABEL_FONT_SIZE / 2.0 - pad,
            text_width + 2.0 * pad,
            LABEL_FONT_SIZE + 2.0 * pad,
        );
        ctx.set_fill_style(&fg_value);
        // Centre horizontally by measured width; vertically offset
        // by ~cap-height/2 from the alphabetic baseline.
        ctx.fill_text(&label.text, -text_width / 2.0, LABEL_FONT_SIZE * 0.35)
            .map_err(|_| canvas_err("fillText failed"))?;
        ctx.restore();
    }
    Ok(())
}

/// Render onto an HTML canvas by element id (wasm32 only, feature `wasm`).
#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub fn render_to_canvas(canvas_id: &str, data: &DiagramData, opts: &RenderOptions) -> Result<()> {
    use plotters_canvas::CanvasBackend;
    let backend = CanvasBackend::new(canvas_id)
        .ok_or_else(|| RenderError::Canvas(format!("no canvas element with id '{canvas_id}'")))?;
    let labels = draw_diagram_generic(backend, data, opts)?;
    draw_labels_on_canvas(canvas_id, &labels, opts.theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_unit_cleanup() {
        assert_eq!(pretty_unit("m^3/kg"), "m³/kg");
        assert_eq!(pretty_unit("m**3/kg"), "m³/kg");
        assert_eq!(pretty_unit("m3/kg"), "m³/kg");
        assert_eq!(pretty_unit("cm3/kg"), "cm³/kg");
        assert_eq!(pretty_unit("J/kgK"), "J/(kg·K)");
        assert_eq!(pretty_unit("kJ/kgK"), "kJ/(kg·K)");
        assert_eq!(pretty_unit("MJ/kgK"), "MJ/(kg·K)");
        assert_eq!(pretty_unit("J/kg/K"), "J/(kg·K)");
        assert_eq!(pretty_unit("J/(kg*K)"), "J/(kg·K)");
        assert_eq!(pretty_unit("bar"), "bar");
        assert_eq!(pretty_unit("kJ/kg"), "kJ/kg");
        assert_eq!(pretty_unit("°C"), "°C");
    }

    #[test]
    fn isoval_formatting_by_magnitude() {
        assert_eq!(format_isoval(606.36167302), "606.4");
        assert_eq!(format_isoval(100.0), "100.0");
        assert_eq!(format_isoval(0.3), "0.3");
        assert_eq!(format_isoval(0.001364), "0.001364");
        assert_eq!(format_isoval(-50.0), "-50.0");
        assert_eq!(format_isoval(0.0), "0.0");
        assert_eq!(format_isoval(12345.678), "12346");
        assert_eq!(format_isoval(2.5), "2.5");
        assert_eq!(format_isoval(1.0), "1.0");
        assert_eq!(format_isoval(0.01017185), "0.01017");
    }

    #[test]
    fn label_text_reformatting() {
        assert_eq!(
            reformat_label_text("606.36167302 J/(kg·K)"),
            "606.4 J/(kg·K)"
        );
        assert_eq!(reformat_label_text("100.0 bar"), "100.0 bar");
        assert_eq!(reformat_label_text("no number here"), "no number here");
    }

    #[test]
    fn angle_folding_never_upside_down() {
        assert_eq!(fold_angle(45.0), 45.0);
        assert_eq!(fold_angle(135.0), -45.0);
        assert_eq!(fold_angle(-135.0), 45.0);
        assert_eq!(fold_angle(90.0), 90.0);
        assert_eq!(fold_angle(-90.0), 90.0);
        assert_eq!(fold_angle(270.0), 90.0);
        assert_eq!(fold_angle(0.0), 0.0);
    }

    #[test]
    fn theme_name_parsing() {
        assert_eq!(Theme::from_name("dark"), Ok(Theme::Dark));
        assert_eq!(Theme::from_name("light"), Ok(Theme::Light));
        assert!(Theme::from_name("sepia").is_err());
        assert_eq!(Theme::default(), Theme::Dark);
        assert_eq!(Theme::Dark.background_css(), "#000000");
        assert_eq!(Theme::Dark.foreground_css(), "#FFFFFF");
        assert_eq!(Theme::Light.background_css(), "#FFFFFF");
    }

    #[test]
    fn dark_palette_hierarchy() {
        use fluprodia_core::property::LineStyle;
        let base = LineStyle {
            linestyle: "--".to_owned(),
            color: "#363636".to_owned(),
            linewidth: 0.5,
        };
        // Entropy: bright solid network.
        let (c, l, _) = effective_trace_style(IsolineKind::Entropy, &base, Theme::Dark, false);
        assert_eq!((c.as_str(), l.as_str()), ("#FFFFFF", "-"));
        // T/p/h: mid-grey dashed.
        for kind in [
            IsolineKind::Temperature,
            IsolineKind::Pressure,
            IsolineKind::Enthalpy,
        ] {
            let (c, l, _) = effective_trace_style(kind, &base, Theme::Dark, false);
            assert_eq!((c.as_str(), l.as_str()), ("#9A9A9A", "--"), "kind {kind:?}");
        }
        // Volume: dimmer dotted; quality: light-grey solid.
        let (c, l, _) = effective_trace_style(IsolineKind::Volume, &base, Theme::Dark, false);
        assert_eq!((c.as_str(), l.as_str()), ("#767676", ":"));
        let (c, l, _) = effective_trace_style(IsolineKind::Quality, &base, Theme::Dark, false);
        assert_eq!((c.as_str(), l.as_str()), ("#D8D8D8", "-"));
        // Explicit override wins; light theme keeps core defaults.
        let (c, l, _) = effective_trace_style(IsolineKind::Entropy, &base, Theme::Dark, true);
        assert_eq!((c.as_str(), l.as_str()), ("#363636", "--"));
        let (c, l, _) = effective_trace_style(IsolineKind::Entropy, &base, Theme::Light, false);
        assert_eq!((c.as_str(), l.as_str()), ("#363636", "--"));
    }
}
