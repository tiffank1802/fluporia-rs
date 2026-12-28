//! Browser bindings for fluprodia (pure WASM, no Pyodide).
//!
//! The thermodynamic data itself is *not* computed in the browser:
//! Python fluprodia/CoolProp is used offline to export a diagram JSON
//! (`FluidPropertyDiagram.to_json()`), and this crate loads that JSON
//! into a [`PrecomputedBackend`](fluprodia_core::precomputed::PrecomputedBackend),
//! projects/clips it with the exact core logic, and draws it —
//! either as an SVG string ([`fluprodia_plotters::render_svg`]) or
//! directly onto an HTML `<canvas>` via `plotters-canvas`
//! ([`fluprodia_plotters::render_to_canvas`]).
//!
//! # JavaScript/TypeScript usage
//!
//! ```js
//! import init, { FluprodiaDiagram } from "./pkg/fluprodia_wasm.js";
//!
//! await init();
//! const res = await fetch("r290_isolines.json");
//! const diagram = new FluprodiaDiagram(await res.text());
//!
//! diagram.drawToCanvas("chart", {
//!   diagram_type: "logph",          // Ts | hs | logph | Th | plogv
//!   x_min: 0, x_max: 800,           // display units (kJ/kg here)
//!   y_min: 0.1, y_max: 100,         // bar
//!   title: "R290 log(p)-h",
//!   theme: "dark",                 // "dark" (default) | "light"
//!   grid: false,                   // default false
//! });
//! ```
//!
//! Multi-word methods/functions carry explicit
//! `#[wasm_bindgen(js_name = camelCase)]` attributes so the JS names
//! below do not depend on wasm-bindgen's default name conversion
//! (which keeps the Rust `snake_case` names in the generated `.d.ts`).
//!
//! See `examples/web/index.html` in the repository root for a complete
//! page and `crates/fluprodia-wasm/README.md` for build instructions
//! (`wasm-pack build --target web`).

use std::collections::BTreeMap;

use fluprodia_core::backend::compute_limits;
use fluprodia_core::diagram::AxisLimits;
use fluprodia_core::isoline::{calc_isolines, isolines_to_si};
use fluprodia_core::json_io::diagram_data_to_json;
use fluprodia_core::model::{DiagramData, FullState};
use fluprodia_core::precomputed::PrecomputedBackend;
use fluprodia_core::property::{DiagramType, IsolineKind, Property};
use serde::Deserialize;
use wasm_bindgen::prelude::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Install readable panic messages in the browser console (wasm32 only).
#[wasm_bindgen(start)]
pub fn start() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();
}

fn err_string(message: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&message.to_string())
}

// ---------------------------------------------------------------------
// JS-facing option structs (plain serde, also used by native tests)
// ---------------------------------------------------------------------

/// One cycle point as given from JavaScript: SI values, any subset
/// (missing properties become NaN, except `q` which defaults to the
/// CoolProp single-phase sentinel -1).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct JsState {
    /// Pressure (Pa).
    pub p: Option<f64>,
    /// Temperature (K).
    #[serde(alias = "T")]
    pub temperature: Option<f64>,
    /// Specific enthalpy (J/kg).
    pub h: Option<f64>,
    /// Specific entropy (J/kgK).
    pub s: Option<f64>,
    /// Specific volume (m^3/kg).
    #[serde(alias = "v", alias = "volume")]
    pub vol: Option<f64>,
    /// Vapour mass fraction (-).
    #[serde(alias = "Q", alias = "quality")]
    pub q: Option<f64>,
    /// Optional point label (defaults to the 1-based number).
    pub label: Option<String>,
}

impl JsState {
    fn to_full_state(&self) -> FullState {
        FullState {
            p: self.p.unwrap_or(f64::NAN),
            temperature: self.temperature.unwrap_or(f64::NAN),
            h: self.h.unwrap_or(f64::NAN),
            s: self.s.unwrap_or(f64::NAN),
            vol: self.vol.unwrap_or(f64::NAN),
            q: self.q.unwrap_or(-1.0),
        }
    }
}

/// Cycle overlay as given from JavaScript.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct JsCycle {
    /// Points in cycle order (SI).
    pub points: Vec<JsState>,
    /// Close the polygon (last -> first). Default true.
    pub closed: Option<bool>,
    /// Segment/point colour (CSS/hex). Default `#d62728`.
    pub color: Option<String>,
}

impl JsCycle {
    fn to_overlay(&self) -> fluprodia_plotters::CycleOverlay {
        let mut overlay = fluprodia_plotters::CycleOverlay::from_states(
            self.points.iter().map(JsState::to_full_state).collect(),
        );
        overlay.closed = self.closed.unwrap_or(true);
        if let Some(color) = &self.color {
            overlay = overlay.with_color(color.clone());
        }
        overlay
    }
}

/// Render options as given from JavaScript. Every field is optional;
/// snake_case and camelCase spellings are both accepted.
///
/// Defaults (tuned to the R290 `logph` example): diagram `logph`,
/// x 0..800, y 0.1..100, 960x600, labels and saturation shown,
/// LaTeX units off.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct JsRenderOptions {
    /// Diagram type: `Ts`, `hs`, `logph`, `Th` or `plogv`.
    #[serde(alias = "diagramType")]
    pub diagram_type: Option<String>,
    /// Minimum x (display units).
    #[serde(alias = "xMin")]
    pub x_min: Option<f64>,
    /// Maximum x (display units).
    #[serde(alias = "xMax")]
    pub x_max: Option<f64>,
    /// Minimum y (display units).
    #[serde(alias = "yMin")]
    pub y_min: Option<f64>,
    /// Maximum y (display units).
    #[serde(alias = "yMax")]
    pub y_max: Option<f64>,
    /// Image width in pixels (SVG only; canvas uses the element size).
    pub width: Option<u32>,
    /// Image height in pixels (SVG only; canvas uses the element size).
    pub height: Option<u32>,
    /// Optional chart title.
    pub title: Option<String>,
    /// Draw isoline labels. Default true.
    #[serde(alias = "showLabels")]
    pub show_labels: Option<bool>,
    /// Draw the saturation dome. Default true.
    #[serde(alias = "showSaturation")]
    pub show_saturation: Option<bool>,
    /// LaTeX-style fraction unit strings. Default false (plotters
    /// renders them literally; see fluprodia-plotters docs).
    #[serde(alias = "latexUnits")]
    pub latex_units: Option<bool>,
    /// Optional thermodynamic cycle overlay (SI points).
    pub cycle: Option<JsCycle>,
    /// Colour theme: `"dark"` (default, black reference style) or
    /// `"light"` (white background).
    pub theme: Option<String>,
    /// Draw grid lines. Default false.
    pub grid: Option<bool>,
}

impl JsRenderOptions {
    /// Convert to core/plotters render options.
    pub fn to_render_options(
        &self,
    ) -> std::result::Result<fluprodia_plotters::RenderOptions, String> {
        let name = self.diagram_type.as_deref().unwrap_or("logph");
        let diagram_type = DiagramType::from_name(name).map_err(|e| e.to_string())?;
        let limits = AxisLimits {
            x_min: self.x_min.unwrap_or(0.0),
            x_max: self.x_max.unwrap_or(800.0),
            y_min: self.y_min.unwrap_or(0.1),
            y_max: self.y_max.unwrap_or(100.0),
        };
        let mut opts = fluprodia_plotters::RenderOptions::new(diagram_type, limits)
            .with_size(self.width.unwrap_or(960), self.height.unwrap_or(600));
        if let Some(title) = &self.title {
            opts = opts.with_title(title.clone());
        }
        if let Some(v) = self.show_labels {
            opts.show_labels = v;
        }
        if let Some(v) = self.show_saturation {
            opts.show_saturation = v;
        }
        if let Some(v) = self.latex_units {
            opts.latex_units = v;
        }
        if let Some(cycle) = &self.cycle {
            opts = opts.with_cycle(cycle.to_overlay());
        }
        if let Some(theme) = &self.theme {
            opts.theme = fluprodia_plotters::Theme::from_name(theme)?;
        }
        if let Some(v) = self.grid {
            opts.grid = v;
        }
        Ok(opts)
    }

    /// Parse from a JSON value (shared by the JS entry points and the
    /// native unit tests). `null` means "all defaults".
    pub fn from_json_value(value: serde_json::Value) -> Result<Self, String> {
        if value.is_null() {
            return Ok(JsRenderOptions::default());
        }
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    fn from_js_value(value: JsValue) -> Result<Self, JsValue> {
        if value.is_undefined() || value.is_null() {
            return Ok(JsRenderOptions::default());
        }
        serde_wasm_bindgen::from_value(value).map_err(err_string)
    }
}

// ---------------------------------------------------------------------
// Diagram handle
// ---------------------------------------------------------------------

/// A diagram dataset loaded from Python fluprodia JSON.
///
/// Holds the [`PrecomputedBackend`] the JSON was loaded into plus the
/// current [`DiagramData`] (initially the backend's stored data;
/// replaced by [`FluprodiaDiagram::calcIsolines`] when called).
#[wasm_bindgen]
pub struct FluprodiaDiagram {
    backend: PrecomputedBackend,
    data: DiagramData,
}

impl FluprodiaDiagram {
    /// Pure-Rust constructor shared by the JS bindings and tests.
    fn from_json_pure(json: &str) -> std::result::Result<Self, String> {
        let backend = PrecomputedBackend::from_json_str(json).map_err(|e| e.to_string())?;
        let data = backend.diagram_data();
        Ok(FluprodiaDiagram { backend, data })
    }

    /// `(kind key) -> number of curves` for the current data.
    fn isoline_counts_pure(&self) -> BTreeMap<String, usize> {
        self.data
            .isolines
            .iter()
            .map(|(k, set)| (k.key().to_owned(), set.curves.len()))
            .collect()
    }

    /// Recalculate isolines from a display-unit spec, replacing the
    /// current data. `spec` maps property keys (`p`, `vol`, `T`, `h`,
    /// `s`, `Q` or long names) to values in the *current display
    /// units*.
    ///
    /// `None` restores the isolines exactly as stored in the JSON
    /// (i.e. the values Python calculated before exporting — for a
    /// default Python export these *are* the Python defaults).
    /// Recomputing the generic defaults here is not possible: a
    /// precomputed backend cannot evaluate arbitrary single-phase
    /// pairs, so only values present in the JSON (reproduced exactly)
    /// plus `Q`-pair updates via the saturation table are supported.
    fn calc_isolines_pure(
        &mut self,
        spec_display: Option<BTreeMap<String, Vec<f64>>>,
    ) -> std::result::Result<(), String> {
        let Some(map) = spec_display else {
            self.data = self.backend.diagram_data();
            return Ok(());
        };
        let limits = compute_limits(&self.backend).map_err(|e| e.to_string())?;
        let spec_si = {
            let mut pairs: Vec<(IsolineKind, Vec<f64>)> = Vec::new();
            for (key, values) in map {
                let property = Property::from_any_key(&key)
                    .ok_or_else(|| format!("unknown isoline property '{key}'"))?;
                pairs.push((IsolineKind::from_property(property), values));
            }
            isolines_to_si(&pairs, &self.data.units)
        };
        let data = calc_isolines(&self.backend, &limits, &spec_si, &self.data.units)
            .map_err(|e| e.to_string())?;
        self.data = data;
        Ok(())
    }

    fn render_svg_pure(&self, opts: &JsRenderOptions) -> std::result::Result<String, String> {
        let render_opts = opts.to_render_options()?;
        fluprodia_plotters::render_svg(&self.data, &render_opts).map_err(|e| e.to_string())
    }

    /// Visible traces as JSON (kind, style, clipped x/y in display
    /// units) — the same data the renderers draw.
    fn traces_pure(
        &self,
        opts: &JsRenderOptions,
    ) -> std::result::Result<serde_json::Value, String> {
        let render_opts = opts.to_render_options()?;
        let traces = fluprodia_core::diagram::build_traces(
            &self.data,
            render_opts.diagram_type,
            &render_opts.limits,
            &render_opts.overrides,
        );
        let json_traces: Vec<serde_json::Value> = traces
            .iter()
            .map(|t| {
                serde_json::json!({
                    "kind": t.kind.key(),
                    "value": t.isoval_display,
                    "style": {
                        "linestyle": t.style.linestyle,
                        "color": t.style.color,
                        "linewidth": t.style.linewidth,
                    },
                    "x": t.x,
                    "y": t.y,
                })
            })
            .collect();
        Ok(serde_json::Value::Array(json_traces))
    }
}

#[wasm_bindgen]
impl FluprodiaDiagram {
    /// Load a diagram from Python fluprodia JSON (the `to_json()`
    /// export format, including legacy v3 and this repository's
    /// fixture extensions).
    #[wasm_bindgen(constructor)]
    pub fn new(json: &str) -> std::result::Result<FluprodiaDiagram, JsValue> {
        Self::from_json_pure(json).map_err(err_string)
    }

    /// Fluid name as stored in the JSON META (e.g. `"R290"`).
    pub fn fluid(&self) -> String {
        self.data.fluid.clone()
    }

    /// Backend name as stored in the JSON META (e.g. `"HEOS"`).
    #[wasm_bindgen(js_name = backendName)]
    pub fn backend_name(&self) -> String {
        self.data.backend.clone()
    }

    /// Active display units as a plain object
    /// (`{p: "bar", T: "°C", …}`).
    pub fn units(&self) -> std::result::Result<JsValue, JsValue> {
        serde_wasm_bindgen::to_value(&self.data.units.to_map()).map_err(err_string)
    }

    /// Change display units from a plain object
    /// (`{p: "bar", T: "°C"}`); unknown keys are skipped (Python
    /// behaviour). Returns the skipped keys.
    #[wasm_bindgen(js_name = setUnits)]
    pub fn set_units(&mut self, units: JsValue) -> std::result::Result<Vec<String>, JsValue> {
        let map: BTreeMap<String, String> =
            serde_wasm_bindgen::from_value(units).map_err(err_string)?;
        // Apply on a clone first: a bad unit must not half-mutate state.
        let mut new_units = self.data.units.clone();
        let skipped = new_units.apply_map(map).map_err(err_string)?;
        self.data.units = new_units;
        Ok(skipped)
    }

    /// Number of isoline curves per kind, as a plain object.
    #[wasm_bindgen(js_name = isolineCounts)]
    pub fn isoline_counts(&self) -> std::result::Result<JsValue, JsValue> {
        serde_wasm_bindgen::to_value(&self.isoline_counts_pure()).map_err(err_string)
    }

    /// Restore the data exactly as loaded from JSON (undoes
    /// `calcIsolines` / `setUnits` effects on the stored curves).
    pub fn reset(&mut self) {
        self.data = self.backend.diagram_data();
    }

    /// Serialise the current data back to Python-compatible JSON.
    #[wasm_bindgen(js_name = toJson)]
    pub fn to_json(&self) -> String {
        diagram_data_to_json(&self.data)
    }

    /// Recalculate isolines from a display-unit spec object
    /// (`{p: [...], T: [...], Q: [...]}`), replacing the current data.
    /// Passing `null`/`undefined` restores the isolines exactly as
    /// stored in the JSON.
    #[wasm_bindgen(js_name = calcIsolines)]
    pub fn calc_isolines(&mut self, spec: JsValue) -> std::result::Result<(), JsValue> {
        let spec_map: Option<BTreeMap<String, Vec<f64>>> = if spec.is_undefined() || spec.is_null()
        {
            None
        } else {
            Some(serde_wasm_bindgen::from_value(spec).map_err(err_string)?)
        };
        self.calc_isolines_pure(spec_map).map_err(err_string)
    }

    /// Render the diagram to an SVG string.
    #[wasm_bindgen(js_name = renderSvg)]
    pub fn render_svg(&self, options: JsValue) -> std::result::Result<String, JsValue> {
        let opts = JsRenderOptions::from_js_value(options)?;
        self.render_svg_pure(&opts).map_err(err_string)
    }

    /// Visible traces (kind/style/clipped x/y) as plain JS data.
    pub fn traces(&self, options: JsValue) -> std::result::Result<JsValue, JsValue> {
        let opts = JsRenderOptions::from_js_value(options)?;
        let value = self.traces_pure(&opts).map_err(err_string)?;
        serde_wasm_bindgen::to_value(&value).map_err(err_string)
    }

    /// Draw the diagram directly onto an HTML canvas element by id
    /// (wasm32 only). The canvas element's `width`/`height`
    /// attributes define the output size.
    #[wasm_bindgen(js_name = drawToCanvas)]
    pub fn draw_to_canvas(
        &self,
        canvas_id: &str,
        options: JsValue,
    ) -> std::result::Result<(), JsValue> {
        let opts = JsRenderOptions::from_js_value(options)?;
        let render_opts = opts.to_render_options().map_err(err_string)?;
        #[cfg(target_arch = "wasm32")]
        {
            fluprodia_plotters::render_to_canvas(canvas_id, &self.data, &render_opts)
                .map_err(err_string)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (canvas_id, render_opts);
            Err(err_string("canvas rendering requires a wasm32 target"))
        }
    }
}

// ---------------------------------------------------------------------
// Free functions
// ---------------------------------------------------------------------

/// Crate version.
#[wasm_bindgen]
pub fn version() -> String {
    VERSION.to_owned()
}

/// Supported diagram type names (`Ts`, `hs`, `logph`, `Th`, `plogv`).
#[wasm_bindgen(js_name = supportedDiagramTypes)]
pub fn supported_diagram_types() -> Vec<String> {
    DiagramType::ALL
        .iter()
        .map(|d| d.name().to_owned())
        .collect()
}

/// One-shot helper: load diagram JSON and draw it to a canvas.
#[wasm_bindgen(js_name = drawJsonToCanvas)]
pub fn draw_json_to_canvas(
    canvas_id: &str,
    json: &str,
    options: JsValue,
) -> std::result::Result<(), JsValue> {
    let diagram = FluprodiaDiagram::from_json_pure(json).map_err(err_string)?;
    diagram.draw_to_canvas(canvas_id, options)
}

/// One-shot helper: load diagram JSON and render it to an SVG string.
#[wasm_bindgen(js_name = diagramJsonToSvg)]
pub fn diagram_json_to_svg(json: &str, options: JsValue) -> std::result::Result<String, JsValue> {
    let diagram = FluprodiaDiagram::from_json_pure(json).map_err(err_string)?;
    diagram.render_svg(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    const R290: &str = include_str!("../../../fixtures/r290_isolines.json");

    fn logph_options() -> JsRenderOptions {
        JsRenderOptions::from_json_value(serde_json::json!({
            "diagram_type": "logph",
            "x_min": 0.0, "x_max": 800.0,
            "y_min": 0.1, "y_max": 100.0,
            "title": "R290 log(p)-h",
        }))
        .unwrap()
    }

    #[test]
    fn options_defaults_and_camel_case() {
        let opts = JsRenderOptions::from_json_value(serde_json::Value::Null).unwrap();
        let ro = opts.to_render_options().unwrap();
        assert_eq!(ro.diagram_type, DiagramType::LogPh);
        assert_eq!((ro.width, ro.height), (960, 600));
        assert!(ro.show_labels && ro.show_saturation && !ro.latex_units);
        assert_eq!(ro.theme, fluprodia_plotters::Theme::Dark);
        assert!(!ro.grid);

        let opts = JsRenderOptions::from_json_value(serde_json::json!({
            "diagramType": "Ts", "xMax": 5.0, "showLabels": false,
            "theme": "light", "grid": true,
            "cycle": {"points": [{"p": 1.0e5, "T": 300.0, "h": 4.0e5}], "closed": false},
        }))
        .unwrap();
        let ro = opts.to_render_options().unwrap();
        assert_eq!(ro.diagram_type, DiagramType::Ts);
        assert_eq!(ro.limits.x_max, 5.0);
        assert!(!ro.show_labels);
        assert_eq!(ro.theme, fluprodia_plotters::Theme::Light);
        assert!(ro.grid);
        let cycle = ro.cycle.expect("cycle converted");
        assert!(!cycle.closed);
        assert_eq!(cycle.points[0].state.temperature, 300.0);
        assert_eq!(cycle.points[0].state.q, -1.0);
    }

    #[test]
    fn unknown_diagram_type_is_an_error() {
        let opts =
            JsRenderOptions::from_json_value(serde_json::json!({"diagram_type": "nope"})).unwrap();
        assert!(opts.to_render_options().is_err());
    }

    #[test]
    fn loads_fixture_and_renders_svg() {
        let diagram = FluprodiaDiagram::from_json_pure(R290).unwrap();
        assert_eq!(diagram.fluid(), "R290");
        assert_eq!(diagram.backend_name(), "HEOS");
        let counts = diagram.isoline_counts_pure();
        // The fixture stores a reduced custom spec (see
        // scripts/generate_fixtures.py), not the Python defaults.
        assert_eq!(counts["p"], 5);
        assert_eq!(counts["vol"], 5);
        assert_eq!(counts["T"], 7);
        assert_eq!(counts["Q"], 11);

        let svg = diagram.render_svg_pure(&logph_options()).unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("p in bar"), "y axis label missing");
        assert!(svg.contains("h in kJ/kg"), "x axis label missing");

        let traces = diagram.traces_pure(&logph_options()).unwrap();
        let arr = traces.as_array().expect("traces array");
        assert!(!arr.is_empty());
        assert!(arr[0].get("kind").is_some());
    }

    #[test]
    fn set_units_pure_path_and_invalid_unit() {
        let mut diagram = FluprodiaDiagram::from_json_pure(R290).unwrap();
        // Fixture units are already bar/°C; switch pressure to MPa.
        let mut units = diagram.data.units.clone();
        units
            .apply_map([("p", "MPa"), ("unknown_key", "x")])
            .unwrap();
        diagram.data.units = units;
        assert_eq!(diagram.data.units.unit(Property::Pressure), "MPa");
        let mut bad = diagram.data.units.clone();
        assert!(bad.apply_map([("p", "K")]).is_err());
        assert_eq!(bad.unit(Property::Pressure), "MPa");
    }

    #[test]
    fn calc_isolines_with_display_spec() {
        let mut diagram = FluprodiaDiagram::from_json_pure(R290).unwrap();
        // Quality in display units ("-"): exact precomputed curves.
        let mut spec: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        spec.insert("Q".to_owned(), vec![0.0, 0.5, 1.0]);
        diagram.calc_isolines_pure(Some(spec)).unwrap();
        let set = diagram.data.set(IsolineKind::Quality).expect("Q set");
        assert_eq!(set.curves.len(), 3);
        assert_eq!(set.curves[1].value_si, 0.5);
    }

    #[test]
    fn calc_isolines_none_restores_stored_data() {
        let mut diagram = FluprodiaDiagram::from_json_pure(R290).unwrap();
        // Mutate via a Q-only recalculation, then restore stored data.
        let mut spec: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        spec.insert("Q".to_owned(), vec![0.0, 1.0]);
        diagram.calc_isolines_pure(Some(spec)).unwrap();
        assert_eq!(diagram.isoline_counts_pure()["Q"], 2);
        diagram.calc_isolines_pure(None).unwrap();
        let counts = diagram.isoline_counts_pure();
        assert_eq!(counts["p"], 5);
        assert_eq!(counts["vol"], 5);
        assert_eq!(counts["T"], 7);
        assert_eq!(counts["h"], 4);
        assert_eq!(counts["s"], 5);
        assert_eq!(counts["Q"], 11);
    }
}
