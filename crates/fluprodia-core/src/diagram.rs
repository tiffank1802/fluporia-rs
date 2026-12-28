//! Projection of stored isoline data onto a diagram type:
//! clipping to the visible window (`_iter_isoline_traces` in Python)
//! and isoline label placement (`_draw_isoline_label`).

use std::collections::BTreeMap;

use crate::error::Result;
use crate::model::{DiagramData, FullState, StateCurve};
use crate::property::{AxisScale, DiagramType, IsolineKind, LineStyle, Property};
use crate::ranges::round8;

/// Axis limits in *display* units (the values Python passes as
/// `x_min/x_max/y_min/y_max` to `draw_isolines`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisLimits {
    /// Minimum x value.
    pub x_min: f64,
    /// Maximum x value.
    pub x_max: f64,
    /// Minimum y value.
    pub y_min: f64,
    /// Maximum y value.
    pub y_max: f64,
}

/// Per-call overrides for one isoline kind (Python `isoline_data` argument
/// of `draw_isolines`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraceOverride {
    /// Only plot these values (in display units).
    pub values: Option<Vec<f64>>,
    /// Style fields to override.
    pub style: Option<PartialStyle>,
    /// Label position fraction along each curve.
    pub label_position: Option<f64>,
    /// Label only every n-th line (default 1).
    pub label_every_nth: Option<usize>,
    /// Number of labels per line (default 1).
    pub labels_per_line: Option<usize>,
}

/// Partial style override (Python style dict keys).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartialStyle {
    /// Override `linestyle`.
    pub linestyle: Option<String>,
    /// Override `color`.
    pub color: Option<String>,
    /// Override `linewidth`.
    pub linewidth: Option<f64>,
}

impl PartialStyle {
    /// Apply to a base style.
    pub fn apply(&self, base: &LineStyle) -> LineStyle {
        LineStyle {
            linestyle: self
                .linestyle
                .clone()
                .unwrap_or_else(|| base.linestyle.clone()),
            color: self.color.clone().unwrap_or_else(|| base.color.clone()),
            linewidth: self.linewidth.unwrap_or(base.linewidth),
        }
    }
}

/// One visible trace: clipped x/y data (display units) plus style and
/// labelling metadata. Produced by [`build_traces`]; consumed by renderers.
#[derive(Debug, Clone, PartialEq)]
pub struct PlottedTrace {
    /// Isoline kind this trace belongs to.
    pub kind: IsolineKind,
    /// Position within this kind's plotted values (0-based) — used for
    /// `label_every_nth`.
    pub trace_index: usize,
    /// Clipped x coordinates (display units).
    pub x: Vec<f64>,
    /// Clipped y coordinates (display units).
    pub y: Vec<f64>,
    /// Merged line style.
    pub style: LineStyle,
    /// Isoline value in display units (rounded to 8 decimals, as Python).
    pub isoval_display: f64,
    /// Label position fraction along the trace.
    pub label_position: f64,
    /// Labels per line.
    pub labels_per_line: usize,
    /// Label every n-th line.
    pub label_every_nth: usize,
}

/// numpy `np.insert` with an array of positions, simulated on a Vec:
/// values are inserted before the given indices of the *original*
/// array (positions ascending).
fn np_insert_many(arr: &[usize], positions: &[usize], values: &[usize]) -> Vec<usize> {
    let mut out = arr.to_vec();
    for (offset, (pos, value)) in positions.iter().zip(values.iter()).enumerate() {
        let insert_at = (*pos + offset).min(out.len());
        out.insert(insert_at, *value);
    }
    out
}

/// Port of Python `_iter_isoline_traces`: for every isoline kind except
/// the diagram's x/y properties, clip each curve to the axis limits and
/// extend the index set across gaps / window edges so lines visually
/// cross the border.
pub fn build_traces(
    data: &DiagramData,
    diagram_type: DiagramType,
    limits: &AxisLimits,
    overrides: &BTreeMap<IsolineKind, TraceOverride>,
) -> Vec<PlottedTrace> {
    let x_property = diagram_type.x_property();
    let y_property = diagram_type.y_property();
    let mut traces = Vec::new();

    for property in Property::ALL {
        if property == x_property || property == y_property {
            continue;
        }
        let kind = IsolineKind::from_property(property);
        let Some(set) = data.isolines.get(&kind) else {
            continue;
        };

        // Resolve overrides without mutating stored state (Python).
        let mut style = set.style.clone();
        let mut label_position = set.label_position;
        let mut label_every_nth = 1usize;
        let mut labels_per_line = 1usize;
        if let Some(ov) = overrides.get(&kind) {
            if let Some(ps) = &ov.style {
                style = ps.apply(&style);
            }
            if let Some(lp) = ov.label_position {
                label_position = lp;
            }
            if let Some(n) = ov.label_every_nth {
                label_every_nth = n.max(1);
            }
            if let Some(n) = ov.labels_per_line {
                labels_per_line = n.max(1);
            }
        }

        // Keys to plot, in stored order.
        let keys: Vec<usize> = if let Some(ov) = overrides.get(&kind) {
            if let Some(values) = &ov.values {
                let si_values: Vec<f64> = values
                    .iter()
                    .map(|v| round8(data.units.to_si(*v, property)))
                    .collect();
                set.curves
                    .iter()
                    .filter(|c| si_values.iter().any(|v| round8(c.value_si) == *v))
                    .map(|c| c.index)
                    .collect()
            } else {
                set.curves.iter().map(|c| c.index).collect()
            }
        } else {
            set.curves.iter().map(|c| c.index).collect()
        };

        for (trace_index, key) in keys.iter().enumerate() {
            let Some(curve) = set.curves.iter().find(|c| c.index == *key) else {
                continue;
            };
            let x_all = data
                .units
                .from_si_slice(curve.data.get(x_property), x_property);
            let y_all = data
                .units
                .from_si_slice(curve.data.get(y_property), y_property);

            let mut indices: Vec<usize> = (0..x_all.len())
                .filter(|&i| {
                    (limits.x_min..=limits.x_max).contains(&x_all[i])
                        && (limits.y_min..=limits.y_max).contains(&y_all[i])
                })
                .collect();
            if indices.is_empty() {
                continue;
            }

            // Gap handling (Python, verbatim):
            //   gap = where(diff(indices) > 1)
            //   indices = insert(indices, gap+1, indices[gap]+1)
            //   indices = insert(indices, gap+2, indices[gap+2]-1)
            let gaps: Vec<usize> = indices
                .windows(2)
                .enumerate()
                .filter(|(_, w)| w[1] > w[0] + 1)
                .map(|(i, _)| i)
                .collect();
            if !gaps.is_empty() {
                let positions: Vec<usize> = gaps.iter().map(|g| g + 1).collect();
                let values: Vec<usize> = gaps.iter().map(|g| indices[*g] + 1).collect();
                indices = np_insert_many(&indices, &positions, &values);

                let positions2: Vec<usize> = gaps.iter().map(|g| g + 2).collect();
                let values2: Vec<usize> = gaps
                    .iter()
                    .map(|g| {
                        let pos = g + 2;
                        if pos < indices.len() {
                            indices[pos].saturating_sub(1)
                        } else {
                            0
                        }
                    })
                    .collect();
                indices = np_insert_many(&indices, &positions2, &values2);
            }
            if indices.first().copied().unwrap_or(0) != 0 {
                let first = indices[0] - 1;
                indices.insert(0, first);
            }
            if let Some(last) = indices.last().copied() {
                if last < x_all.len().saturating_sub(1) {
                    indices.push(last + 1);
                }
            }

            let x: Vec<f64> = indices.iter().map(|&i| x_all[i]).collect();
            let y: Vec<f64> = indices.iter().map(|&i| y_all[i]).collect();
            let isoval_display = round8(data.units.from_si(curve.value_si, property));

            traces.push(PlottedTrace {
                kind,
                trace_index,
                x,
                y,
                style: style.clone(),
                isoval_display,
                label_position,
                label_every_nth,
                labels_per_line,
            });
        }
    }
    traces
}

/// Python `_beautiful_unit_string`: turn `a/b` into a LaTeX fraction.
pub fn beautiful_unit_string(unit: &str) -> String {
    if let Some((num, den)) = unit.split_once('/') {
        // Python splits on every '/' and uses parts [0] and [1].
        let den_first = den.split('/').next().unwrap_or(den);
        format!("$\\frac{{\\text{{{num}}}}}{{\\text{{{den_first}}}}}$")
    } else {
        unit.to_owned()
    }
}

/// Format a finite f64 the way Python's `str()`/`repr()` would for the
/// magnitudes occurring on isoline labels (shortest round-trip decimal,
/// trailing `.0` for integral values, `e±XX` exponent notation outside
/// `[1e-4, 1e16)`). Used for label text parity.
pub fn python_float_str(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    let abs = value.abs();
    // (NaN/inf/zero returned above, so `abs` is finite here.)
    if !(1e-4..1e16).contains(&abs) {
        // Rust {:e} gives e.g. "1.5e-5" / "1e16"; Python: "1.5e-05" / "1e+16".
        let s = format!("{value:e}");
        if let Some((mantissa, exp)) = s.split_once('e') {
            let exp_val: i32 = exp.parse().unwrap_or(0);
            let sign = if exp_val < 0 { "-" } else { "+" };
            return format!("{mantissa}e{sign}{:02}", exp_val.abs());
        }
        return s;
    }
    let s = format!("{value}");
    if s.contains('.') || s.contains('e') {
        s
    } else {
        format!("{s}.0")
    }
}

/// One isoline label placement (data coordinates + rotation).
#[derive(Debug, Clone, PartialEq)]
pub struct LabelPlacement {
    /// Label text (`"<value> <unit>"`).
    pub text: String,
    /// X coordinate (display units).
    pub x: f64,
    /// Y coordinate (display units).
    pub y: f64,
    /// Rotation angle in degrees (Python `alpha`).
    pub angle_deg: f64,
}

/// Port of the placement half of Python `_draw_isoline_label`:
/// given a trace and the plot pixel size, compute where labels go and
/// at which angle between the neighbouring points.
///
/// `width_px`/`height_px` are the *axes* size in pixels (Python uses
/// figure size times axes fraction). Returns one placement per label
/// (`labels_per_line` positions at 0.05…0.95, or a single label at
/// `label_position`).
#[allow(clippy::too_many_arguments)]
pub fn label_placements(
    trace: &PlottedTrace,
    diagram_type: DiagramType,
    limits: &AxisLimits,
    width_px: f64,
    height_px: f64,
    unit: &str,
    latex_units: bool,
) -> Vec<LabelPlacement> {
    if trace.trace_index % trace.label_every_nth.max(1) != 0 {
        return Vec::new();
    }
    let x = &trace.x;
    let y = &trace.y;
    if x.len() < 2 {
        return Vec::new();
    }
    let positions: Vec<f64> = if trace.labels_per_line > 1 {
        crate::ranges::linspace(0.05, 0.95, trace.labels_per_line, true)
            .into_iter()
            .map(|f| f * x.len() as f64)
            .collect()
    } else {
        vec![trace.label_position * x.len() as f64]
    };

    let unit_str = if latex_units {
        beautiful_unit_string(unit)
    } else {
        unit.to_owned()
    };
    let text = format!("{} {}", python_float_str(trace.isoval_display), unit_str);

    let mut out = Vec::new();
    for lp in positions {
        let mut idx = lp as i64; // Python int() truncates toward zero.
                                 // Python condition (with its idx==len(x) hole guarded):
        if idx == 0 || idx >= x.len() as i64 {
            continue;
        }
        let idxu = idx as usize;
        let out_of_bounds = |i: usize| {
            x[i] > limits.x_max || x[i] < limits.x_min || y[i] > limits.y_max || y[i] < limits.y_min
        };
        if out_of_bounds(idxu) || out_of_bounds(idxu - 1) {
            continue;
        }
        idx -= 1;
        let i = idx as usize;
        // Python x[idx-1] with idx==0 wraps to the last element.
        let prev = if i == 0 { x.len() - 1 } else { i - 1 };
        let dx = x[i] - x[prev];
        let dy = y[i] - y[prev];
        let alpha = if dx == 0.0 {
            if y[i] > y[prev] {
                90.0
            } else {
                -90.0
            }
        } else if dy == 0.0 {
            0.0
        } else {
            let x_scaled = match diagram_type.x_scale() {
                AxisScale::Log => {
                    (x[i].ln() - x[prev].ln())
                        * (width_px / (limits.x_max.ln() - limits.x_min.ln()))
                }
                AxisScale::Linear => dx * (width_px / (limits.x_max - limits.x_min)),
            };
            let y_scaled = match diagram_type.y_scale() {
                AxisScale::Log => {
                    (y[i].ln() - y[prev].ln())
                        * (height_px / (limits.y_max.ln() - limits.y_min.ln()))
                }
                AxisScale::Linear => dy * (height_px / (limits.y_max - limits.y_min)),
            };
            (y_scaled / x_scaled).atan() / (2.0 * std::f64::consts::PI) * 360.0
        };
        out.push(LabelPlacement {
            text: text.clone(),
            x: x[i],
            y: y[i],
            angle_deg: alpha,
        });
    }
    out
}

/// Extract the saturation dome from calculated `Q=0`/`Q=1` isolines,
/// if both are present (Python has no separate dome object; these two
/// curves *are* the dome branches).
pub fn saturation_from_quality_isolines(
    data: &DiagramData,
) -> Option<crate::saturation::SaturationCurve> {
    let set = data.isolines.get(&IsolineKind::Quality)?;
    let liquid = set
        .curves
        .iter()
        .find(|c| (c.value_si - 0.0).abs() < 1e-9)?;
    let vapor = set
        .curves
        .iter()
        .find(|c| (c.value_si - 1.0).abs() < 1e-9)?;
    if liquid.data.is_empty() || vapor.data.is_empty() {
        return None;
    }
    let last = liquid.data.len() - 1;
    let critical = FullState {
        p: liquid.data.p[last],
        temperature: liquid.data.temperature[last],
        h: f64::NAN,
        s: f64::NAN,
        vol: liquid.data.vol[last],
        q: f64::NAN,
    };
    let _ = StateCurve::default();
    Some(crate::saturation::SaturationCurve {
        liquid: liquid.data.clone(),
        vapor: vapor.data.clone(),
        critical,
    })
}

/// Convenience: build traces with no overrides (the common case).
pub fn traces(
    data: &DiagramData,
    diagram_type: DiagramType,
    limits: &AxisLimits,
) -> Result<Vec<PlottedTrace>> {
    Ok(build_traces(data, diagram_type, limits, &BTreeMap::new()))
}
