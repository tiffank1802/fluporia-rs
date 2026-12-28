//! Parity tests against golden fixtures generated from Python
//! fluprodia 4.4 / CoolProp (see `scripts/generate_fixtures.py`).
//!
//! Tolerances are explicit (`approx_eq` below) rather than hidden in a
//! dependency: precomputed-vs-fixture comparisons are exact (same JSON
//! numbers), interpolation comparisons use relative tolerances that the
//! sampling density justifies.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fluprodia_core::backend::compute_limits;
use fluprodia_core::diagram::{self, AxisLimits};
use fluprodia_core::isoline;
use fluprodia_core::model::{DiagramData, IsolineCurve, IsolineSet, StateCurve};
use fluprodia_core::precomputed::PrecomputedBackend;
use fluprodia_core::property::{DiagramType, IsolineKind, Property};
use fluprodia_core::ranges;
use fluprodia_core::saturation::saturation_curve_at;
use fluprodia_core::units::UnitSystem;
use fluprodia_core::FluidPropertyBackend;

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read fixture {}: {e}", path.display()))
}

fn approx_eq(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    if a.is_nan() && b.is_nan() {
        return true;
    }
    (a - b).abs() <= abs + rel * a.abs().max(b.abs())
}

#[test]
fn ranges_match_python_utils() {
    let json: serde_json::Value =
        serde_json::from_str(&fixture("ranges.json")).expect("ranges fixture parses");
    let cases = json["cases"].as_object().expect("cases object");
    let get = |name: &str| -> Vec<f64> {
        cases[name]
            .as_array()
            .expect(name)
            .iter()
            .map(|v| v.as_f64().expect("number"))
            .collect()
    };
    let check = |name: &str, got: &[f64]| {
        let want = get(name);
        assert_eq!(got.len(), want.len(), "{name}: length {got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!(approx_eq(*g, *w, 1e-9, 1e-9), "{name}: {g} != {w}");
        }
    };

    check(
        "linear_including_0_8000",
        &ranges::linear_range_default(0.0, 8000.0),
    );
    check(
        "linear_including_neg50_150",
        &ranges::linear_range_default(-50.0, 150.0),
    );
    check(
        "linear_including_0_8",
        &ranges::linear_range_default(0.0, 8.0),
    );
    check(
        "linear_excluding_0_8",
        &ranges::linear_range(0.0, 8.0, false, 8),
    );
    check(
        "log_1000_4676297",
        &ranges::log_range_default(1000.0, 4676297.9),
    );
    check(
        "log_20000_4676297",
        &ranges::log_range_default(20000.0, 4676297.9),
    );
    check(
        "isolines_log_r290_p",
        &ranges::isolines_log(0.00017184840809308612 + 1e-2, 1e9),
    );
}

#[test]
fn default_isolines_match_python_r290() {
    let json: serde_json::Value =
        serde_json::from_str(&fixture("ranges.json")).expect("ranges fixture parses");
    let defaults = &json["cases"]["r290_default_isolines"];

    let backend = PrecomputedBackend::from_json_str(&fixture("r290_isolines.json")).unwrap();
    let limits = backend.stored_limits().expect("fixture stores limits");
    let got = isoline::default_isolines(&limits).unwrap();

    for kind in IsolineKind::ALL {
        let want: Vec<f64> = defaults[kind.long_name()]
            .as_array()
            .unwrap_or_else(|| panic!("defaults for {}", kind.long_name()))
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let got_values = &got[&kind];
        assert_eq!(
            got_values.len(),
            want.len(),
            "{}: count {} vs {}",
            kind.long_name(),
            got_values.len(),
            want.len()
        );
        for (g, w) in got_values.iter().zip(&want) {
            assert!(
                approx_eq(*g, *w, 1e-9, 1e-8),
                "{}: {g} != {w}",
                kind.long_name()
            );
        }
    }
}

#[test]
fn precomputed_calc_isolines_reproduce_fixture_exactly() {
    let backend = PrecomputedBackend::from_json_str(&fixture("r290_isolines.json")).unwrap();
    assert_eq!(backend.fluid(), "R290");
    // Units preserved from Python META.
    assert_eq!(backend.parsed().units.unit(Property::Temperature), "°C");
    assert_eq!(backend.parsed().units.unit(Property::Pressure), "bar");
    assert_eq!(backend.parsed().units.unit(Property::Enthalpy), "kJ/kg");

    let limits = backend.stored_limits().unwrap();
    // Limits derivation shortcut returns the stored Python values.
    let computed = compute_limits(&backend).unwrap();
    assert!(approx_eq(computed.p_crit, limits.p_crit, 1e-12, 0.0));

    // Rebuild the custom spec used by the fixture script, in SI.
    let mut spec: BTreeMap<IsolineKind, Vec<f64>> = BTreeMap::new();
    for (kind, set) in &backend.parsed().isolines {
        spec.insert(*kind, set.curves.iter().map(|c| c.value_si).collect());
    }
    let data = isoline::calc_isolines(&backend, &limits, &spec, &backend.parsed().units).unwrap();

    for (kind, want_set) in &backend.parsed().isolines {
        let got_set = data.set(*kind).expect("kind present");
        assert_eq!(got_set.curves.len(), want_set.curves.len());
        for (got, want) in got_set.curves.iter().zip(&want_set.curves) {
            assert_eq!(got.data.len(), want.data.len(), "{} len", kind.long_name());
            for prop in Property::ALL {
                for (g, w) in got.data.get(prop).iter().zip(want.data.get(prop).iter()) {
                    assert!(
                        approx_eq(*g, *w, 1e-9, 1e-9),
                        "{} {:?}: {g} != {w}",
                        kind.long_name(),
                        prop
                    );
                }
            }
        }
    }
}

#[test]
fn traces_clip_to_logph_window() {
    let backend = PrecomputedBackend::from_json_str(&fixture("r290_isolines.json")).unwrap();
    let data = backend.diagram_data();
    // README-style R290 log(p)-h window: h in kJ/kg, p in bar.
    let limits = AxisLimits {
        x_min: 0.0,
        x_max: 800.0,
        y_min: 0.1,
        y_max: 100.0,
    };
    let traces = diagram::traces(&data, DiagramType::LogPh, &limits).unwrap();
    assert!(!traces.is_empty(), "expected visible traces");
    // Pressure isolines are the diagram's y property and must be absent;
    // quality/temperature/etc. traces should be present.
    assert!(traces.iter().all(|t| t.kind != IsolineKind::Pressure));
    assert!(traces.iter().any(|t| t.kind == IsolineKind::Quality));
    for trace in &traces {
        assert_eq!(trace.x.len(), trace.y.len());
        assert!(trace.x.iter().all(|v| v.is_finite()));
        assert!(trace.y.iter().all(|v| v.is_finite()));
    }
}

#[test]
fn water_saturation_table_matches_coolprop_samples() {
    let backend = PrecomputedBackend::from_json_str(&fixture("water_saturation.json")).unwrap();
    let table = backend.saturation_table().expect("water table");
    assert_eq!(table.fluid, "water");
    assert!(table.len() >= 20);

    // At sample temperatures the interpolation must reproduce the
    // CoolProp samples exactly (they are the table nodes).
    for (i, &t) in table.temperature.iter().enumerate() {
        let s = table.state_at_temperature(t);
        assert!(
            approx_eq(s.pressure, table.pressure[i], 1e-9, 0.0),
            "p at {t}"
        );
        assert!(approx_eq(s.h_l, table.h_l[i], 1e-9, 1e-6), "h_l at {t}");
        assert!(approx_eq(s.h_v, table.h_v[i], 1e-9, 1e-6), "h_v at {t}");
        assert!(approx_eq(s.s_l, table.s_l[i], 1e-9, 1e-9), "s_l at {t}");
        assert!(approx_eq(s.v_v, table.v_v[i], 1e-9, 0.0), "v_v at {t}");
    }
    // Pressures increase strictly with temperature on the dome.
    assert!(table.pressure.windows(2).all(|w| w[1] > w[0]));
    assert!(approx_eq(table.t_crit, 647.096, 1e-6, 0.01));

    // Generic saturation curve builder through the backend agrees at
    // the same temperatures (PrecomputedBackend (T,Q) path).
    let curve = saturation_curve_at(&backend, &table.temperature[..3]).unwrap();
    for i in 0..3 {
        assert!(approx_eq(curve.liquid.p[i], table.pressure[i], 1e-9, 0.0));
        assert!(approx_eq(curve.vapor.h[i], table.h_v[i], 1e-6, 1e-3));
    }
}

#[test]
fn hampel_filter_matches_python_example() {
    // Python _hampel_filter([1,1,1,10,1,...], 3, 3) flags only index 3
    // and replaces it with the local median 1.
    let mut values = vec![1.0; 20];
    values[3] = 10.0;
    let (filtered, outliers) = ranges::hampel_filter(&values, 3, 3.0);
    assert!(filtered.iter().all(|v| *v == 1.0));
    assert_eq!(outliers.iter().filter(|b| **b).count(), 1);
    assert!(outliers[3]);
}

#[test]
fn clipping_gap_logic_matches_python_numpy() {
    // Expected index sequence computed with the exact numpy code of
    // _iter_isoline_traces ([0,1,2,3,3,4,5,5,6,7,8] with duplicates).
    let mut data = DiagramData::new("test", "HEOS");
    let curve = StateCurve {
        p: vec![0.0; 9],
        temperature: vec![5.0, 5.0, 5.0, 20.0, 5.0, 5.0, 5.0, 5.0, 5.0],
        h: vec![0.0; 9],
        s: vec![-1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 20.0, 5.0, 6.0],
        vol: vec![0.0; 9],
        q: vec![0.0; 9],
    };
    let mut set = IsolineSet::new(IsolineKind::Pressure);
    set.curves.push(IsolineCurve {
        index: 0,
        kind: IsolineKind::Pressure,
        value_si: 0.0,
        data: curve,
    });
    data.isolines.insert(IsolineKind::Pressure, set);

    let limits = AxisLimits {
        x_min: 0.0,
        x_max: 10.0,
        y_min: 0.0,
        y_max: 10.0,
    };
    let traces = diagram::traces(&data, DiagramType::Ts, &limits).unwrap();
    assert_eq!(traces.len(), 1);
    assert_eq!(
        traces[0].x,
        vec![-1.0, 0.0, 1.0, 2.0, 2.0, 3.0, 4.0, 4.0, 20.0, 5.0, 6.0]
    );
    assert_eq!(
        traces[0].y,
        vec![5.0, 5.0, 5.0, 20.0, 20.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0]
    );
}

#[test]
fn json_roundtrip_via_fluprodia_format() {
    let backend = PrecomputedBackend::from_json_str(&fixture("r290_isolines.json")).unwrap();
    let data = backend.diagram_data();
    let limits = backend.stored_limits();
    let json = fluprodia_core::json_io::diagram_data_to_json_with(
        &data,
        backend.saturation_table(),
        limits.as_ref(),
    );
    let backend2 = PrecomputedBackend::from_json_str(&json).unwrap();
    assert_eq!(backend2.fluid(), backend.fluid());
    let p1 = backend.parsed().isolines[&IsolineKind::Pressure].curves[1]
        .data
        .clone();
    let p2 = backend2.parsed().isolines[&IsolineKind::Pressure].curves[1]
        .data
        .clone();
    assert_eq!(p1, p2);
    // Units survive the round trip.
    assert_eq!(backend2.parsed().units.unit(Property::Temperature), "°C");
}

#[test]
fn legacy_v3_json_is_migrated() {
    // Minimal v3-style document (mirrors the Python test helper).
    let legacy = r#"{
      "pressure": {
        "100000.0": {"h":[1e5,2e5],"T":[300.0,400.0],"v":[0.001,0.01],"s":[100.0,200.0],"p":[1e5,1e5],"Q":[-1.0,-1.0]},
        "200000.0": {"h":[1e5,2e5],"T":[300.0,420.0],"v":[0.0008,0.008],"s":[90.0,190.0],"p":[2e5,2e5],"Q":[-1.0,-1.0]}
      },
      "volume": {}, "temperature": {}, "enthalpy": {}, "entropy": {}, "quality": {},
      "META": {"fluid":"water","units":{"p":"Pa","T":"K","s":"J/kgK","h":"J/kg","v":"m^3/kg","Q":"-"},
               "CoolProp-version":"6.4.1","fluprodia-version":"3.3"}
    }"#;
    let parsed = fluprodia_core::json_io::parse_fluprodia_json(legacy).unwrap();
    let set = &parsed.isolines[&IsolineKind::Pressure];
    assert_eq!(set.curves.len(), 2);
    assert_eq!(set.curves[0].value_si, 100000.0);
    assert_eq!(set.curves[0].data.vol, vec![0.001, 0.01]);
    assert_eq!(parsed.units.unit(Property::SpecificVolume), "m^3/kg");
}

#[test]
fn python_float_formatting() {
    use fluprodia_core::diagram::python_float_str;
    assert_eq!(python_float_str(1.0), "1.0");
    assert_eq!(python_float_str(0.0), "0.0");
    assert_eq!(python_float_str(-0.0), "-0.0");
    assert_eq!(python_float_str(100000.0), "100000.0");
    assert_eq!(python_float_str(1e16), "1e+16");
    assert_eq!(python_float_str(1.5e-5), "1.5e-05");
    assert_eq!(python_float_str(0.225), "0.225");
}

#[test]
fn unit_system_defaults_are_si() {
    let u = UnitSystem::default();
    assert_eq!(u.to_si(273.15, Property::Temperature), 273.15);
    assert_eq!(u.from_si(1e5, Property::Pressure), 1e5);
}
