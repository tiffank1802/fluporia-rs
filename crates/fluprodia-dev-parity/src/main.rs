//! Native-only parity checker (`fluprodia-dev-parity`).
//!
//! Validates `fluprodia-core` against the golden fixtures in
//! `fixtures/` that were generated from Python fluprodia + CoolProp
//! (`scripts/generate_fixtures.py`). This binary is the standalone,
//! CI-friendly version of the core parity tests: it does not call
//! CoolProp itself (no native EOS in the Rust build), it checks the
//! Rust port against the Python-generated ground truth.
//!
//! Usage: `fluprodia-dev-parity [fixtures-dir]` (default `fixtures`).
//! Exit code 0 iff every check passes.

use std::collections::BTreeMap;
use std::path::Path;

use fluprodia_core::diagram::AxisLimits;
use fluprodia_core::isoline::{calc_isolines, default_isolines};
use fluprodia_core::json_io::{diagram_data_to_json, parse_fluprodia_json, sanitize_python_json};
use fluprodia_core::model::{DiagramData, StateCurve};
use fluprodia_core::precomputed::PrecomputedBackend;
use fluprodia_core::property::{DiagramType, IsolineKind, Property};
use fluprodia_core::{compute_limits, FluidPropertyBackend};

type CheckResult = Result<(), String>;

/// Strict `a > b` with NaN treated as "not greater" (saturation
/// monotonicity must fail on NaN, unlike a plain `a <= b` check).
fn gt(a: f64, b: f64) -> bool {
    a.partial_cmp(&b) == Some(std::cmp::Ordering::Greater)
}

fn floats_equal(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

fn approx_eq(a: f64, b: f64, abs_tol: f64, rel_tol: f64) -> bool {
    (a - b).abs() <= abs_tol + rel_tol * a.abs().max(b.abs())
}

fn curves_equal(a: &StateCurve, b: &StateCurve) -> bool {
    Property::ALL.iter().all(|&prop| {
        let (x, y) = (a.get(prop), b.get(prop));
        x.len() == y.len() && x.iter().zip(y.iter()).all(|(&u, &v)| floats_equal(u, v))
    })
}

/// Tolerant variant for JSON text roundtrips: decimal text via
/// serde_json may shift tiny values by ~1 ULP, which is not data loss.
fn curves_approx_equal(a: &StateCurve, b: &StateCurve) -> bool {
    Property::ALL.iter().all(|&prop| {
        let (x, y) = (a.get(prop), b.get(prop));
        x.len() == y.len()
            && x.iter()
                .zip(y.iter())
                .all(|(&u, &v)| (u.is_nan() && v.is_nan()) || approx_eq(u, v, 1e-12, 1e-12))
    })
}

fn isolines_approx_equal(a: &DiagramData, b: &DiagramData) -> bool {
    if a.isolines.len() != b.isolines.len() {
        return false;
    }
    a.isolines.iter().all(|(kind, set_a)| {
        let Some(set_b) = b.isolines.get(kind) else {
            return false;
        };
        set_a.curves.len() == set_b.curves.len()
            && set_a.curves.iter().zip(&set_b.curves).all(|(ca, cb)| {
                ca.index == cb.index
                    && approx_eq(ca.value_si, cb.value_si, 1e-9, 1e-12)
                    && curves_approx_equal(&ca.data, &cb.data)
            })
    })
}

fn isolines_equal(a: &DiagramData, b: &DiagramData) -> bool {
    if a.isolines.len() != b.isolines.len() {
        return false;
    }
    a.isolines.iter().all(|(kind, set_a)| {
        let Some(set_b) = b.isolines.get(kind) else {
            return false;
        };
        set_a.curves.len() == set_b.curves.len()
            && set_a.curves.iter().zip(&set_b.curves).all(|(ca, cb)| {
                ca.index == cb.index
                    && floats_equal(ca.value_si, cb.value_si)
                    && curves_equal(&ca.data, &cb.data)
            })
    })
}

fn read_fixture(dir: &Path, name: &str) -> Result<String, String> {
    let path = dir.join(name);
    std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn sorted_indices(obj: &serde_json::Map<String, serde_json::Value>) -> Vec<(usize, String)> {
    let mut keys: Vec<(usize, String)> = obj
        .keys()
        .filter_map(|k| k.parse::<usize>().ok().map(|i| (i, k.clone())))
        .collect();
    keys.sort();
    keys
}

// ---------------------------------------------------------------------
// Individual checks
// ---------------------------------------------------------------------

fn check_meta_and_units(raw: &serde_json::Value, backend: &PrecomputedBackend) -> CheckResult {
    let meta = raw["META"]
        .as_object()
        .ok_or("fixture has no META object")?;
    let fluid = meta["fluid"].as_str().ok_or("META.fluid missing")?;
    let name = meta["backend"].as_str().ok_or("META.backend missing")?;
    if backend.fluid() != fluid {
        return Err(format!(
            "fluid: core '{}' vs fixture '{fluid}'",
            backend.fluid()
        ));
    }
    if backend.backend_name() != name {
        return Err(format!(
            "backend: core '{}' vs fixture '{name}'",
            backend.backend_name()
        ));
    }
    let mut want_units: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in meta["units"].as_object().ok_or("META.units missing")? {
        want_units.insert(k.clone(), v.as_str().ok_or("unit not a string")?.to_owned());
    }
    let got_units = backend.diagram_data().units.to_map();
    if got_units != want_units {
        return Err(format!(
            "units: core {got_units:?} vs fixture {want_units:?}"
        ));
    }
    Ok(())
}

fn check_limits(raw: &serde_json::Value, backend: &PrecomputedBackend) -> CheckResult {
    let limits = backend
        .stored_limits()
        .ok_or("backend has no stored limits")?;
    // compute_limits must return the stored values unchanged.
    let computed = compute_limits(backend).map_err(|e| e.to_string())?;
    if computed != limits {
        return Err("compute_limits altered the stored limits".into());
    }
    let obj = raw["limits"]
        .as_object()
        .ok_or("fixture has no limits object")?;
    let fields: [(&str, f64); 16] = [
        ("p_trip", limits.p_trip),
        ("p_min", limits.p_min),
        ("p_max", limits.p_max),
        ("t_trip", limits.t_trip),
        ("t_min", limits.t_min),
        ("t_max", limits.t_max),
        ("p_crit", limits.p_crit),
        ("t_crit", limits.t_crit),
        ("v_crit", limits.v_crit),
        ("v_intermediate", limits.v_intermediate),
        ("v_min", limits.v_min),
        ("v_max", limits.v_max),
        ("s_min", limits.s_min),
        ("s_max", limits.s_max),
        ("h_min", limits.h_min),
        ("h_max", limits.h_max),
    ];
    for (key, got) in fields {
        let want = obj[key]
            .as_f64()
            .ok_or_else(|| format!("limits.{key} missing"))?;
        if got != want {
            return Err(format!("limits.{key}: core {got} vs fixture {want}"));
        }
    }
    Ok(())
}

fn check_isoline_data_exact(raw: &serde_json::Value, backend: &PrecomputedBackend) -> CheckResult {
    let data = backend.diagram_data();
    for property in Property::ALL {
        let long = property.long_name();
        let kind = IsolineKind::from_property(property);
        let entry = raw[long]
            .as_object()
            .ok_or_else(|| format!("{long} missing"))?;
        let iso = entry["isolines"]
            .as_object()
            .ok_or_else(|| format!("{long}.isolines missing"))?;
        let dat = entry["isoline_data"]
            .as_object()
            .ok_or_else(|| format!("{long}.isoline_data missing"))?;
        let set = data
            .set(kind)
            .ok_or_else(|| format!("core has no {long} set"))?;
        let keys = sorted_indices(iso);
        if set.curves.len() != keys.len() {
            return Err(format!(
                "{long}: core {} curves vs fixture {}",
                set.curves.len(),
                keys.len()
            ));
        }
        for (position, (index, key)) in keys.iter().enumerate() {
            let curve = &set.curves[position];
            if curve.index != *index {
                return Err(format!("{long} curve {position}: index mismatch"));
            }
            let want_value = iso[key].as_f64().ok_or("isoline value not numeric")?;
            if curve.value_si != want_value {
                return Err(format!(
                    "{long} idx {index}: value core {} vs fixture {want_value}",
                    curve.value_si
                ));
            }
            let dp = dat[key]
                .as_object()
                .ok_or_else(|| format!("{long} idx {index}: datapoints missing"))?;
            for prop in Property::ALL {
                let want = dp[prop.key()]
                    .as_array()
                    .ok_or_else(|| format!("{long} idx {index}: {} missing", prop.key()))?;
                let got = curve.data.get(prop);
                if got.len() != want.len() {
                    return Err(format!(
                        "{long} idx {index} {}: core len {} vs fixture {}",
                        prop.key(),
                        got.len(),
                        want.len()
                    ));
                }
                for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
                    let got_ok = match w {
                        serde_json::Value::Null => g.is_nan(),
                        serde_json::Value::Number(n) => n.as_f64().is_some_and(|wv| *g == wv),
                        _ => false,
                    };
                    if !got_ok {
                        return Err(format!(
                            "{long} idx {index} {}[{i}]: core {g} vs fixture {w}",
                            prop.key()
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn check_saturation_table(backend: &PrecomputedBackend) -> CheckResult {
    let table = backend
        .saturation_table()
        .ok_or("backend has no saturation table")?;
    let limits = backend.stored_limits().ok_or("no stored limits")?;
    let n = table.len();
    if n == 0 {
        return Err("empty saturation table".into());
    }
    for (values, name) in [
        (&table.temperature, "T"),
        (&table.pressure, "p"),
        (&table.h_l, "h_l"),
        (&table.h_v, "h_v"),
        (&table.s_l, "s_l"),
        (&table.s_v, "s_v"),
        (&table.v_l, "v_l"),
        (&table.v_v, "v_v"),
    ] {
        if values.len() != n {
            return Err(format!("saturation.{name} length {} != {n}", values.len()));
        }
    }
    for i in 1..n {
        if !gt(table.temperature[i], table.temperature[i - 1]) {
            return Err(format!("saturation T not increasing at {i}"));
        }
        if !gt(table.pressure[i], table.pressure[i - 1]) {
            return Err(format!("saturation p not increasing at {i}"));
        }
    }
    for i in 0..n {
        // Branches meet at the critical point (last sample): equality
        // there is physical, strict separation is required before it.
        let ok = if i + 1 == n {
            // Critical sample: branches meet up to float noise (~1 ULP).
            let le = |l: f64, v: f64| l <= v || approx_eq(l, v, 0.0, 1e-9);
            le(table.h_l[i], table.h_v[i])
                && le(table.s_l[i], table.s_v[i])
                && le(table.v_l[i], table.v_v[i])
        } else {
            table.h_l[i] < table.h_v[i]
                && table.s_l[i] < table.s_v[i]
                && table.v_l[i] < table.v_v[i]
        };
        if !ok {
            return Err(format!("saturation branches crossed at {i}"));
        }
    }
    if table.p_crit != limits.p_crit
        || table.t_crit != limits.t_crit
        || table.v_crit != limits.v_crit
    {
        return Err("saturation critical point disagrees with limits".into());
    }
    Ok(())
}

fn check_default_isolines_vs_ranges(
    ranges_text: &str,
    backend: &PrecomputedBackend,
) -> CheckResult {
    let limits = backend.stored_limits().ok_or("no stored limits")?;
    let got = default_isolines(&limits).map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(ranges_text).map_err(|e| e.to_string())?;
    let defaults = &json["cases"]["r290_default_isolines"];
    for kind in IsolineKind::ALL {
        let want: Vec<f64> = defaults[kind.long_name()]
            .as_array()
            .ok_or_else(|| format!("ranges fixture: no {} defaults", kind.long_name()))?
            .iter()
            .map(|v| v.as_f64().ok_or("non-numeric default"))
            .collect::<Result<_, _>>()?;
        let got_values = &got[&kind];
        if got_values.len() != want.len() {
            return Err(format!(
                "{} defaults: core {} values vs fixture {}",
                kind.long_name(),
                got_values.len(),
                want.len()
            ));
        }
        for (g, w) in got_values.iter().zip(&want) {
            if !approx_eq(*g, *w, 1e-9, 1e-8) {
                return Err(format!(
                    "{} defaults: core {g} vs fixture {w}",
                    kind.long_name()
                ));
            }
        }
    }
    Ok(())
}

fn check_calc_reproduces_stored(
    raw: &serde_json::Value,
    backend: &PrecomputedBackend,
) -> CheckResult {
    let limits = backend.stored_limits().ok_or("no stored limits")?;
    let stored_data = backend.diagram_data();
    let mut spec: BTreeMap<IsolineKind, Vec<f64>> = BTreeMap::new();
    for property in Property::ALL {
        let long = property.long_name();
        let iso = raw[long]["isolines"]
            .as_object()
            .ok_or_else(|| format!("{long}.isolines missing"))?;
        let mut values = Vec::new();
        for (_, key) in sorted_indices(iso) {
            values.push(
                iso[&key]
                    .as_f64()
                    .ok_or_else(|| format!("{long} value not numeric"))?,
            );
        }
        spec.insert(IsolineKind::from_property(property), values);
    }
    let recalculated =
        calc_isolines(backend, &limits, &spec, &stored_data.units).map_err(|e| e.to_string())?;
    if !isolines_equal(&recalculated, &stored_data) {
        return Err("calc_isolines(spec from fixture) != stored fixture data".into());
    }
    Ok(())
}

fn check_json_roundtrip(backend: &PrecomputedBackend) -> CheckResult {
    let data = backend.diagram_data();
    let exported = diagram_data_to_json(&data);
    let reloaded = PrecomputedBackend::from_json_str(&exported).map_err(|e| e.to_string())?;
    let data2 = reloaded.diagram_data();
    if data.fluid != data2.fluid || data.backend != data2.backend {
        return Err("roundtrip changed fluid/backend".into());
    }
    if data.units.to_map() != data2.units.to_map() {
        return Err("roundtrip changed units".into());
    }
    if !isolines_approx_equal(&data, &data2) {
        return Err("roundtrip isoline data differs beyond text roundtrip tolerance".into());
    }
    Ok(())
}

fn check_water_saturation(text: &str) -> CheckResult {
    let parsed = parse_fluprodia_json(text).map_err(|e| e.to_string())?;
    let table = parsed
        .saturation
        .ok_or("water fixture has no saturation table")?;
    if table.fluid != "water" {
        return Err(format!("fluid '{}' != 'water'", table.fluid));
    }
    let n = table.len();
    if n < 2 {
        return Err("saturation table too short".into());
    }
    for i in 1..n {
        if !gt(table.temperature[i], table.temperature[i - 1])
            || !gt(table.pressure[i], table.pressure[i - 1])
        {
            return Err(format!("water saturation not increasing at {i}"));
        }
    }
    for i in 0..n {
        let strictly = table.h_l[i] < table.h_v[i]
            && table.s_l[i] < table.s_v[i]
            && table.v_l[i] < table.v_v[i];
        let at_critical = i + 1 == n
            && table.h_l[i] <= table.h_v[i]
            && table.s_l[i] <= table.s_v[i]
            && table.v_l[i] <= table.v_v[i];
        if !strictly && !at_critical {
            return Err(format!("water saturation branches crossed at {i}"));
        }
    }
    if !approx_eq(table.t_trip, 273.16, 1e-6, 0.0) {
        return Err(format!("water triple T {} != 273.16", table.t_trip));
    }
    if !approx_eq(table.p_crit, 220.64e5, 0.0, 1e-4) {
        return Err(format!("water p_crit {} not ~220.64 bar", table.p_crit));
    }
    if !approx_eq(*table.temperature.last().unwrap(), table.t_crit, 1e-6, 0.0) {
        return Err("water table does not end at the critical temperature".into());
    }
    Ok(())
}

fn check_svg_smoke(backend: &PrecomputedBackend) -> CheckResult {
    let data = backend.diagram_data();
    let opts = fluprodia_plotters::RenderOptions::new(
        DiagramType::LogPh,
        AxisLimits {
            x_min: 0.0,
            x_max: 800.0,
            y_min: 0.1,
            y_max: 100.0,
        },
    )
    .with_title("R290 log(p)-h (parity smoke)");
    let svg = fluprodia_plotters::render_svg(&data, &opts).map_err(|e| e.to_string())?;
    if !svg.contains("<svg") || !svg.contains("p in bar") || !svg.contains("h in kJ/kg") {
        return Err("SVG missing root or axis labels".into());
    }
    if svg.len() < 10_000 {
        return Err(format!("SVG implausibly small ({} bytes)", svg.len()));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------

fn run(dir: &Path) -> i32 {
    println!("fluprodia-dev-parity: fixtures in {}", dir.display());

    let load = || -> Result<(String, String, String), String> {
        Ok((
            read_fixture(dir, "r290_isolines.json")?,
            read_fixture(dir, "ranges.json")?,
            read_fixture(dir, "water_saturation.json")?,
        ))
    };
    let (r290_text, ranges_text, water_text) = match load() {
        Ok(parts) => parts,
        Err(e) => {
            println!("FAIL  load fixtures: {e}");
            println!("summary: 0 passed, 1 failed");
            return 1;
        }
    };

    let backend = match PrecomputedBackend::from_json_str(&r290_text) {
        Ok(b) => b,
        Err(e) => {
            println!("FAIL  parse r290 fixture: {e}");
            println!("summary: 0 passed, 1 failed");
            return 1;
        }
    };
    let raw_r290: serde_json::Value = match serde_json::from_str(&sanitize_python_json(&r290_text))
    {
        Ok(v) => v,
        Err(e) => {
            println!("FAIL  raw-parse r290 fixture: {e}");
            println!("summary: 0 passed, 1 failed");
            return 1;
        }
    };

    let checks: Vec<(&str, CheckResult)> = vec![
        (
            "META fluid/backend/units",
            check_meta_and_units(&raw_r290, &backend),
        ),
        (
            "stored FluidLimits (exact)",
            check_limits(&raw_r290, &backend),
        ),
        (
            "isolines exact vs raw JSON (incl. NaN pattern)",
            check_isoline_data_exact(&raw_r290, &backend),
        ),
        (
            "saturation table monotone + critical",
            check_saturation_table(&backend),
        ),
        (
            "default isolines vs ranges.json",
            check_default_isolines_vs_ranges(&ranges_text, &backend),
        ),
        (
            "calc_isolines(stored spec) reproduces fixture",
            check_calc_reproduces_stored(&raw_r290, &backend),
        ),
        (
            "JSON export/import roundtrip",
            check_json_roundtrip(&backend),
        ),
        (
            "water saturation fixture",
            check_water_saturation(&water_text),
        ),
        ("SVG smoke render (logph)", check_svg_smoke(&backend)),
    ];

    let mut passed = 0usize;
    let mut failed = 0usize;
    for (name, result) in &checks {
        match result {
            Ok(()) => {
                passed += 1;
                println!("PASS  {name}");
            }
            Err(e) => {
                failed += 1;
                println!("FAIL  {name}: {e}");
            }
        }
    }
    println!("summary: {passed} passed, {failed} failed");
    if failed == 0 {
        0
    } else {
        1
    }
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("fixtures"));
    std::process::exit(run(&dir));
}
