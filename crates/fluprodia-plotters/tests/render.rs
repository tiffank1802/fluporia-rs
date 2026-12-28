//! Native SVG rendering tests against the R290 fixture.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fluprodia_core::diagram::{AxisLimits, TraceOverride};
use fluprodia_core::model::FullState;
use fluprodia_core::precomputed::PrecomputedBackend;
use fluprodia_core::property::{DiagramType, IsolineKind};
use fluprodia_plotters::{render_svg, CycleOverlay, RenderOptions};

fn r290_data() -> fluprodia_core::DiagramData {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/r290_isolines.json");
    let json = std::fs::read_to_string(&path).expect("fixture readable");
    PrecomputedBackend::from_json_str(&json)
        .expect("fixture parses")
        .diagram_data()
}

#[test]
fn renders_logph_svg_with_axis_labels() {
    let data = r290_data();
    let opts = RenderOptions::new(
        DiagramType::LogPh,
        AxisLimits {
            x_min: 0.0,
            x_max: 800.0,
            y_min: 0.1,
            y_max: 100.0,
        },
    )
    .with_title("R290 log(p)-h");
    let svg = render_svg(&data, &opts).expect("svg renders");
    assert!(svg.contains("<svg"), "missing svg root");
    assert!(svg.contains("h in kJ/kg"), "x label missing: {svg}");
    assert!(svg.contains("p in bar"), "y label missing");
    assert!(svg.contains("R290 log(p)-h"), "title missing");
    // Polylines/paths must be present and the file non-trivial.
    assert!(svg.contains("<path") || svg.contains("<polyline") || svg.contains("<line"));
    assert!(svg.len() > 10_000, "svg suspiciously small: {}", svg.len());
}

#[test]
fn renders_ts_svg() {
    let data = r290_data();
    let opts = RenderOptions::new(
        DiagramType::Ts,
        AxisLimits {
            x_min: -1.0,
            x_max: 3.0,
            y_min: -50.0,
            y_max: 100.0,
        },
    );
    let svg = render_svg(&data, &opts).expect("Ts svg renders");
    assert!(svg.contains("s in J/kgK"), "x label missing");
    assert!(svg.contains("T in °C"), "y label missing");
}

#[test]
fn cycle_overlay_is_numbered() {
    let data = r290_data();
    // Four states (SI) roughly forming a refrigeration cycle for R290.
    let states = vec![
        FullState {
            p: 1.5e5,
            temperature: 263.15,
            h: 520_000.0,
            s: 2000.0,
            vol: 0.15,
            q: 1.0,
        },
        FullState {
            p: 1.2e6,
            temperature: 320.0,
            h: 620_000.0,
            s: 2100.0,
            vol: 0.03,
            q: 1.0,
        },
        FullState {
            p: 1.2e6,
            temperature: 300.0,
            h: 400_000.0,
            s: 1400.0,
            vol: 0.006,
            q: 0.0,
        },
        FullState {
            p: 1.5e5,
            temperature: 270.0,
            h: 400_000.0,
            s: 1450.0,
            vol: 0.09,
            q: 0.2,
        },
    ];
    let opts = RenderOptions::new(
        DiagramType::LogPh,
        AxisLimits {
            x_min: 0.0,
            x_max: 800.0,
            y_min: 0.1,
            y_max: 100.0,
        },
    )
    .with_cycle(CycleOverlay::from_states(states));
    let svg = render_svg(&data, &opts).expect("cycle svg renders");
    for n in ["1", "2", "3", "4"] {
        assert!(svg.contains(&format!("\n{n}\n")), "cycle label {n} missing");
    }
}

#[test]
fn trace_override_limits_plotted_values() {
    let data = r290_data();
    let mut overrides: BTreeMap<IsolineKind, TraceOverride> = BTreeMap::new();
    overrides.insert(
        IsolineKind::Quality,
        TraceOverride {
            values: Some(vec![0.0, 1.0]),
            ..Default::default()
        },
    );
    let opts = RenderOptions {
        overrides,
        ..RenderOptions::new(
            DiagramType::LogPh,
            AxisLimits {
                x_min: 0.0,
                x_max: 800.0,
                y_min: 0.1,
                y_max: 100.0,
            },
        )
    };
    let svg = render_svg(&data, &opts).expect("override svg renders");
    assert!(svg.contains("<svg"));
}
