//! Native SVG rendering tests against the R290 fixture.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fluprodia_core::diagram::{AxisLimits, TraceOverride};
use fluprodia_core::model::FullState;
use fluprodia_core::precomputed::PrecomputedBackend;
use fluprodia_core::property::{DiagramType, IsolineKind};
use fluprodia_plotters::{render_svg, CycleOverlay, RenderOptions, Theme};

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
    assert!(svg.contains("s in J/(kg·K)"), "x label missing");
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

fn logph_opts() -> RenderOptions {
    RenderOptions::new(
        DiagramType::LogPh,
        AxisLimits {
            x_min: 0.0,
            x_max: 800.0,
            y_min: 0.1,
            y_max: 100.0,
        },
    )
}

#[test]
fn dark_theme_is_default_and_has_no_grid() {
    let data = r290_data();
    let opts = logph_opts();
    assert_eq!(opts.theme, Theme::Dark);
    assert!(!opts.grid);
    let svg = render_svg(&data, &opts).expect("svg renders");
    assert!(svg.contains("#000000"), "black background missing");
    assert!(svg.contains("#FFFFFF"), "white frame/labels missing");
    // No major/light grid lines: plotters writes them with an
    // opacity attribute (0.35 for our bold grid style).
    assert!(
        !svg.contains("opacity=\"0.35\""),
        "grid lines present despite grid=false"
    );
}

#[test]
fn light_theme_with_grid_restores_white_bg_and_grid() {
    let data = r290_data();
    let opts = RenderOptions {
        theme: Theme::Light,
        grid: true,
        ..logph_opts()
    };
    let svg = render_svg(&data, &opts).expect("svg renders");
    assert!(svg.contains("#FFFFFF"), "white background missing");
    assert!(
        svg.contains("opacity=\"0.35\""),
        "grid lines missing despite grid=true"
    );
}

#[test]
fn labels_use_free_angle_and_halo() {
    let data = r290_data();
    let svg = render_svg(&data, &logph_opts()).expect("svg renders");
    assert!(svg.contains("paint-order=\"stroke\""), "label halo missing");
    assert!(
        svg.contains("text-anchor=\"middle\""),
        "label anchor missing"
    );
    // At least one label must be rotated by a non-quarter-turn angle.
    let mut saw_non_quarter = false;
    for (start, _) in svg.match_indices("rotate(") {
        let rest = &svg[start + "rotate(".len()..];
        let number: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '.')
            .collect();
        if let Ok(angle) = number.parse::<f64>() {
            let quarter = (angle / 90.0).round() * 90.0;
            if (angle - quarter).abs() > 0.05 {
                saw_non_quarter = true;
                break;
            }
        }
    }
    assert!(saw_non_quarter, "no free-angle label rotation found");
    // Entropy labels (pretty unit) must survive collision filtering.
    assert!(
        svg.contains("J/(kg·K)"),
        "entropy isoline labels missing after filtering"
    );
}

#[test]
fn labels_can_be_hidden() {
    let data = r290_data();
    let opts = RenderOptions {
        show_labels: false,
        ..logph_opts()
    };
    let svg = render_svg(&data, &opts).expect("svg renders");
    assert!(
        !svg.contains("paint-order=\"stroke\""),
        "labels present despite show_labels=false"
    );
}

#[test]
fn plogv_axis_uses_pretty_volume_unit() {
    let data = r290_data();
    let opts = RenderOptions::new(
        DiagramType::PlogV,
        AxisLimits {
            x_min: 0.001,
            x_max: 10.0,
            y_min: 0.001,
            y_max: 50.0,
        },
    );
    let svg = render_svg(&data, &opts).expect("svg renders");
    assert!(svg.contains("vol in m³/kg"), "pretty volume unit missing");
    assert!(!svg.contains("m^3/kg"), "raw ASCII unit leaked into label");
}
