//! Rendering of [`fluprodia_core::DiagramData`] with the `plotters`
//! crate: native SVG strings, and (behind the `wasm` feature on a
//! wasm32 target) HTML canvas via `plotters-canvas`.
//!
//! Parity notes versus the Python/matplotlib renderer:
//! - traces, clipping and label *positions/angles* come from
//!   `fluprodia-core` (exact ports of `_iter_isoline_traces` and
//!   `_draw_isoline_label`);
//! - plotters text rotation is limited to quarter turns
//!   (`FontTransform`), so label angles are quantised to the nearest
//!   90°; the exact angle remains available from
//!   `fluprodia_core::diagram::label_placements`;
//! - label halo/background boxes (matplotlib `bbox`) are not drawn;
//! - dashed styles are realised by splitting polylines into dash
//!   sub-segments in normalised axis space (plotters has no dash API);
//! - LaTeX unit strings (`$\frac{…}{…}$`) are off by default
//!   (`latex_units = false`) because plotters renders them literally.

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

fn quantize_rotation(angle_deg: f64) -> FontTransform {
    // Core angle is matplotlib-style (counter-clockwise, y up).
    // Screen/SVG rotation is clockwise (y down): negate, then snap.
    let screen = (-angle_deg).rem_euclid(360.0);
    if (45.0..135.0).contains(&screen) {
        FontTransform::Rotate90
    } else if (135.0..225.0).contains(&screen) {
        FontTransform::Rotate180
    } else if (225.0..315.0).contains(&screen) {
        FontTransform::Rotate270
    } else {
        FontTransform::None
    }
}

// ---------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------

fn draw_diagram_generic<DB>(backend: DB, data: &DiagramData, opts: &RenderOptions) -> Result<()>
where
    DB: DrawingBackend,
    DB::ErrorType: std::fmt::Debug,
{
    let root = backend.into_drawing_area();
    root.fill(&WHITE)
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
) -> Result<()>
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
        builder.caption(title.as_str(), ("sans-serif", 20));
    }
    builder
        .margin(10)
        .x_label_area_size(40)
        .y_label_area_size(55);

    let mut chart = builder
        .build_cartesian_2d(x_range, y_range)
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;

    let x_property = opts.diagram_type.x_property();
    let y_property = opts.diagram_type.y_property();
    let x_unit_text = if opts.latex_units {
        diagram::beautiful_unit_string(data.units.unit(x_property))
    } else {
        data.units.unit(x_property).to_owned()
    };
    let y_unit_text = if opts.latex_units {
        diagram::beautiful_unit_string(data.units.unit(y_property))
    } else {
        data.units.unit(y_property).to_owned()
    };
    chart
        .configure_mesh()
        .x_desc(format!("{} in {}", x_property.key(), x_unit_text))
        .y_desc(format!("{} in {}", y_property.key(), y_unit_text))
        .draw()
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;

    let traces = diagram::build_traces(data, opts.diagram_type, &opts.limits, &opts.overrides);
    let x_scale = opts.diagram_type.x_scale();
    let y_scale = opts.diagram_type.y_scale();

    // Saturation dome first (under the isolines' Q=0/Q=1 curves is
    // fine too, but drawing it allows a distinct thick line).
    if opts.show_saturation {
        if let Some(sat) = &data.saturation {
            let dome_style = shape_style("#000000", 1.5);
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

    // Pixel size of the axes area (for label angles). Chart drawing
    // area reports its own size; fall back to the full image.
    let (root_w, root_h) = root.dim_in_pixel();
    let area_w = root_w.saturating_sub(75).max(1);
    let area_h = root_h.saturating_sub(90).max(1);

    for trace in &traces {
        let style = shape_style(&trace.style.color, trace.style.linewidth);
        let pattern = dash_pattern(&trace.style.linestyle);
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
            for label in diagram::label_placements(
                trace,
                opts.diagram_type,
                &opts.limits,
                area_w as f64,
                area_h as f64,
                data.units.unit(kind_property),
                opts.latex_units,
            ) {
                let text_style = TextStyle::from(("sans-serif", 13).into_font())
                    .color(&BLACK)
                    .transform(quantize_rotation(label.angle_deg));
                let coord = (label.x, label.y);
                chart
                    .draw_series([Text::new(label.text.clone(), coord, text_style.clone())])
                    .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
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

    root.present()
        .map_err(|e| RenderError::Drawing(format!("{e:?}")))?;
    Ok(())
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

/// Render to an SVG string (native).
pub fn render_svg(data: &DiagramData, opts: &RenderOptions) -> Result<String> {
    let mut output = String::new();
    {
        let backend = SVGBackend::with_string(&mut output, (opts.width, opts.height));
        draw_diagram_generic(backend, data, opts)?;
    }
    Ok(output)
}

/// Render onto an HTML canvas by element id (wasm32 only, feature `wasm`).
#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub fn render_to_canvas(canvas_id: &str, data: &DiagramData, opts: &RenderOptions) -> Result<()> {
    use plotters_canvas::CanvasBackend;
    let backend = CanvasBackend::new(canvas_id)
        .ok_or_else(|| RenderError::Canvas(format!("no canvas element with id '{canvas_id}'")))?;
    draw_diagram_generic(backend, data, opts)
}
