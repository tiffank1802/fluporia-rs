//! JSON interchange with Python fluprodia.
//!
//! Format (v4, `FluidPropertyDiagram.to_json`):
//!
//! ```json
//! {
//!   "pressure":  {"isolines": {"0": 100000.0, …},
//!                 "isoline_data": {"0": {"p": […], "T": […], …}}},
//!   "volume":    {…}, "temperature": {…}, "enthalpy": {…},
//!   "entropy":   {…}, "quality":     {…},
//!   "META": {"fluid": "R290", "backend": "HEOS",
//!            "units": {"p": "bar", "T": "°C", …},
//!            "CoolProp-version": "…", "fluprodia-version": "4.4"}
//! }
//! ```
//!
//! All numbers are SI. Python's `json.dump` emits bare `NaN` tokens for
//! failed flash points; those are sanitised to `null` on load and
//! restored as `f64::NAN` (and written back as `null` — serde_json
//! cannot emit NaN; see README divergences).
//!
//! Legacy v3 exports (flat `{value: datapoints}` per property, `v`
//! instead of `vol`) are migrated exactly like Python
//! `_migrate_legacy_json`.
//!
//! Two optional extension keys used by this repository's fixtures are
//! also understood and ignored by Python readers: `"saturation"`
//! (sampled CoolProp table) and `"limits"` (derived `FluidLimits`).

use std::collections::BTreeMap;

use crate::backend::FluidLimits;
use crate::error::{FluidError, Result};
use crate::model::{DiagramData, IsolineCurve, IsolineSet, StateCurve};
use crate::property::{IsolineKind, Property};
use crate::saturation::SaturationTable;
use crate::units::UnitSystem;

/// Parsed diagram JSON (intermediate representation shared by
/// `PrecomputedBackend` and `DiagramData` import).
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedDiagramJson {
    /// Fluid name.
    pub fluid: String,
    /// Backend name.
    pub backend: String,
    /// Display units from META.
    pub units: UnitSystem,
    /// META entries (versions etc.), stringified.
    pub meta: BTreeMap<String, String>,
    /// Isoline sets by kind (style/labels at Python defaults; JSON does
    /// not store styles).
    pub isolines: BTreeMap<IsolineKind, IsolineSet>,
    /// Optional sampled saturation table (extension key).
    pub saturation: Option<SaturationTable>,
    /// Optional stored limits (extension key).
    pub limits: Option<FluidLimits>,
}

/// Replace Python-json `NaN`/`Infinity`/`-Infinity` tokens outside
/// strings with `null` so serde_json can parse the document.
pub fn sanitize_python_json(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            let len = utf8_len(b);
            out.push_str(&input[i..i + len]);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += len;
            continue;
        }
        if input[i..].starts_with("NaN") {
            out.push_str("null");
            i += 3;
        } else if input[i..].starts_with("-Infinity") {
            out.push_str("null");
            i += 9;
        } else if input[i..].starts_with("Infinity") {
            out.push_str("null");
            i += 8;
        } else if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
        } else {
            let len = utf8_len(b);
            out.push_str(&input[i..i + len]);
            i += len;
        }
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    }
}

fn number_array(values: &[serde_json::Value]) -> Vec<f64> {
    values
        .iter()
        .map(|v| match v {
            serde_json::Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            _ => f64::NAN, // null (sanitised NaN) or anything unexpected
        })
        .collect()
}

fn get_f64(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Result<f64> {
    obj.get(key)
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| FluidError::InvalidData(format!("missing numeric field '{key}'")))
}

fn parse_limits(value: &serde_json::Value) -> Result<Option<FluidLimits>> {
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    Ok(Some(FluidLimits {
        p_trip: get_f64(obj, "p_trip")?,
        p_min: get_f64(obj, "p_min")?,
        p_max: get_f64(obj, "p_max")?,
        t_trip: get_f64(obj, "t_trip")?,
        t_min: get_f64(obj, "t_min")?,
        t_max: get_f64(obj, "t_max")?,
        p_crit: get_f64(obj, "p_crit")?,
        t_crit: get_f64(obj, "t_crit")?,
        v_crit: get_f64(obj, "v_crit")?,
        v_intermediate: get_f64(obj, "v_intermediate")?,
        v_min: get_f64(obj, "v_min")?,
        v_max: get_f64(obj, "v_max")?,
        s_min: get_f64(obj, "s_min")?,
        s_max: get_f64(obj, "s_max")?,
        h_min: get_f64(obj, "h_min")?,
        h_max: get_f64(obj, "h_max")?,
    }))
}

fn parse_saturation(value: &serde_json::Value) -> Result<Option<SaturationTable>> {
    let Some(obj) = value.as_object() else {
        return Ok(None);
    };
    let arr = |key: &str| -> Result<Vec<f64>> {
        let v = obj
            .get(key)
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| FluidError::InvalidData(format!("saturation.{key} missing")))?;
        Ok(number_array(v))
    };
    let crit = obj.get("critical").and_then(serde_json::Value::as_object);
    let trip = obj.get("triple").and_then(serde_json::Value::as_object);
    Ok(Some(SaturationTable {
        fluid: obj
            .get("fluid")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        backend: obj
            .get("backend")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("HEOS")
            .to_owned(),
        p_crit: crit.and_then(|c| get_f64(c, "p").ok()).unwrap_or(f64::NAN),
        t_crit: crit.and_then(|c| get_f64(c, "T").ok()).unwrap_or(f64::NAN),
        v_crit: crit.and_then(|c| get_f64(c, "v").ok()).unwrap_or(f64::NAN),
        p_trip: trip.and_then(|c| get_f64(c, "p").ok()).unwrap_or(f64::NAN),
        t_trip: trip.and_then(|c| get_f64(c, "T").ok()).unwrap_or(f64::NAN),
        temperature: arr("T")?,
        pressure: arr("p")?,
        h_l: arr("h_l")?,
        h_v: arr("h_v")?,
        s_l: arr("s_l")?,
        s_v: arr("s_v")?,
        v_l: arr("v_l")?,
        v_v: arr("v_v")?,
    }))
}

/// Convert a legacy (v3 flat) top-level value into the v4 nested shape.
/// Mirrors Python `_migrate_legacy_json` for one property.
fn migrate_legacy_property(value: &serde_json::Value) -> serde_json::Value {
    let mut isolines = serde_json::Map::new();
    let mut isoline_data = serde_json::Map::new();
    if let Some(obj) = value.as_object() {
        for (i, (value_str, datapoints)) in obj.iter().enumerate() {
            isolines.insert(
                i.to_string(),
                serde_json::json!(value_str.parse::<f64>().unwrap_or(f64::NAN)),
            );
            let mut renamed = serde_json::Map::new();
            if let Some(dp) = datapoints.as_object() {
                for (k, v) in dp {
                    let key = if k == "v" { "vol" } else { k.as_str() };
                    renamed.insert(key.to_owned(), v.clone());
                }
            }
            isoline_data.insert(i.to_string(), serde_json::Value::Object(renamed));
        }
    }
    serde_json::json!({"isolines": isolines, "isoline_data": isoline_data})
}

fn is_legacy_v3(root: &serde_json::Value) -> bool {
    let version = root
        .get("META")
        .and_then(|m| m.get("fluprodia-version"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    version
        .split('.')
        .next()
        .and_then(|major| major.parse::<i64>().ok())
        == Some(3)
}

/// Parse a fluprodia Python JSON export (v4 or legacy v3), including
/// this repository's fixture extensions.
pub fn parse_fluprodia_json(input: &str) -> Result<ParsedDiagramJson> {
    let sanitized = sanitize_python_json(input);
    let mut root: serde_json::Value = serde_json::from_str(&sanitized)?;

    let legacy = is_legacy_v3(&root);
    if legacy {
        if let Some(obj) = root.as_object_mut() {
            let keys: Vec<String> = obj.keys().cloned().collect();
            for key in keys {
                if key == "META" {
                    continue;
                }
                if let Some(v) = obj.get(&key).cloned() {
                    // Only migrate values that look legacy (no nested
                    // "isolines" key).
                    let is_nested = v.get("isolines").is_some();
                    if !is_nested {
                        obj.insert(key, migrate_legacy_property(&v));
                    }
                }
            }
            // units: rename "v" -> "vol" (Python migration does this).
            if let Some(units) = obj
                .get_mut("META")
                .and_then(|m| m.get_mut("units"))
                .and_then(serde_json::Value::as_object_mut)
            {
                if let Some(v) = units.remove("v") {
                    units.entry("vol".to_owned()).or_insert(v);
                }
            }
        }
    }

    // Saturation-only files: {"saturation": {...}, "source": …}
    let saturation = match root.get("saturation") {
        Some(v) => parse_saturation(v)?,
        None => None,
    };
    let limits = match root.get("limits") {
        Some(v) => parse_limits(v)?,
        None => None,
    };

    let meta_obj = root.get("META").and_then(serde_json::Value::as_object);
    let (fluid, backend, units, meta_map) = if let Some(meta) = meta_obj {
        let fluid = meta
            .get("fluid")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let backend = meta
            .get("backend")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("HEOS")
            .to_owned();
        let mut unit_map = BTreeMap::new();
        if let Some(uobj) = meta.get("units").and_then(serde_json::Value::as_object) {
            for (k, v) in uobj {
                if let Some(s) = v.as_str() {
                    unit_map.insert(k.clone(), s.to_owned());
                }
            }
        }
        let units = UnitSystem::from_map(&unit_map)?;
        let mut meta_map = BTreeMap::new();
        for (k, v) in meta {
            let s = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                _ => v.to_string(),
            };
            meta_map.insert(k.clone(), s);
        }
        (fluid, backend, units, meta_map)
    } else if let Some(table) = &saturation {
        (
            table.fluid.clone(),
            table.backend.clone(),
            UnitSystem::default(),
            BTreeMap::new(),
        )
    } else {
        return Err(FluidError::InvalidData(
            "diagram JSON has neither META nor saturation table".to_owned(),
        ));
    };

    let mut isolines: BTreeMap<IsolineKind, IsolineSet> = BTreeMap::new();
    for property in Property::ALL {
        let long = property.long_name();
        let Some(entry) = root.get(long) else {
            continue;
        };
        let kind = IsolineKind::from_property(property);
        let mut set = IsolineSet::new(kind);

        let isolines_obj = entry.get("isolines").and_then(serde_json::Value::as_object);
        let data_obj = entry
            .get("isoline_data")
            .and_then(serde_json::Value::as_object);

        if let (Some(iso), Some(dat)) = (isolines_obj, data_obj) {
            // Preserve numeric index order (Python dict order 0..n).
            let mut keys: Vec<(usize, String)> = iso
                .keys()
                .filter_map(|k| k.parse::<usize>().ok().map(|i| (i, k.clone())))
                .collect();
            keys.sort();
            for (index, key) in keys {
                let value_si = iso[&key].as_f64().unwrap_or(f64::NAN);
                let mut arrays: BTreeMap<Property, Vec<f64>> = BTreeMap::new();
                if let Some(dp) = dat.get(&key).and_then(serde_json::Value::as_object) {
                    for (sub_key, sub_val) in dp {
                        let prop = match Property::from_key(sub_key) {
                            Ok(p) => p,
                            Err(_) => continue,
                        };
                        if let Some(arr) = sub_val.as_array() {
                            arrays.insert(prop, number_array(arr));
                        }
                    }
                }
                // Validate ragged arrays.
                let lens: Vec<usize> = arrays.values().map(Vec::len).collect();
                if let Some(first) = lens.first() {
                    if lens.iter().any(|l| l != first) {
                        return Err(FluidError::InvalidData(format!(
                            "{long} isoline {index} has ragged property arrays"
                        )));
                    }
                }
                set.curves.push(IsolineCurve {
                    index,
                    kind,
                    value_si,
                    data: StateCurve::from_arrays(arrays),
                });
            }
        }
        isolines.insert(kind, set);
    }

    Ok(ParsedDiagramJson {
        fluid,
        backend,
        units,
        meta: meta_map,
        isolines,
        saturation,
        limits,
    })
}

fn value_from_f64(v: f64) -> serde_json::Value {
    serde_json::Number::from_f64(v)
        .map(serde_json::Value::Number)
        .unwrap_or(serde_json::Value::Null) // NaN/inf -> null (see module docs)
}

/// Serialise diagram data in the Python v4 `to_json` format.
/// All six property keys are emitted (empty sets as `{}`), as Python does.
/// Optional saturation/limits extension keys are included when present
/// on `data`/`limits` arguments by callers via [`diagram_data_to_json`]
/// options—plain [`DiagramData`] round-trips through META + isolines.
pub fn diagram_data_to_json(data: &DiagramData) -> String {
    diagram_data_to_json_with(data, None, None)
}

/// Serialise with optional extension keys (saturation table / limits),
/// which our parser reads back and Python readers ignore.
pub fn diagram_data_to_json_with(
    data: &DiagramData,
    saturation: Option<&SaturationTable>,
    limits: Option<&FluidLimits>,
) -> String {
    let mut root = serde_json::Map::new();
    for property in Property::ALL {
        let kind = IsolineKind::from_property(property);
        let mut entry = serde_json::Map::new();
        let mut iso_map = serde_json::Map::new();
        let mut data_map = serde_json::Map::new();
        if let Some(set) = data.isolines.get(&kind) {
            for curve in &set.curves {
                iso_map.insert(curve.index.to_string(), value_from_f64(curve.value_si));
                let mut dp = serde_json::Map::new();
                for prop in Property::ALL {
                    let arr: Vec<serde_json::Value> = curve
                        .data
                        .get(prop)
                        .iter()
                        .map(|v| value_from_f64(*v))
                        .collect();
                    dp.insert(prop.key().to_owned(), serde_json::Value::Array(arr));
                }
                data_map.insert(curve.index.to_string(), serde_json::Value::Object(dp));
            }
        }
        entry.insert("isolines".to_owned(), serde_json::Value::Object(iso_map));
        entry.insert(
            "isoline_data".to_owned(),
            serde_json::Value::Object(data_map),
        );
        root.insert(
            property.long_name().to_owned(),
            serde_json::Value::Object(entry),
        );
    }

    let mut units_map = serde_json::Map::new();
    for (k, v) in data.units.to_map() {
        units_map.insert(k, serde_json::Value::String(v));
    }
    let mut meta = serde_json::Map::new();
    meta.insert(
        "fluid".to_owned(),
        serde_json::Value::String(data.fluid.clone()),
    );
    meta.insert(
        "backend".to_owned(),
        serde_json::Value::String(data.backend.clone()),
    );
    meta.insert("units".to_owned(), serde_json::Value::Object(units_map));
    meta.insert(
        "fluprodia-version".to_owned(),
        serde_json::Value::String("0.1.0 (fluporia-rs)".to_owned()),
    );
    root.insert("META".to_owned(), serde_json::Value::Object(meta));

    if let Some(table) = saturation {
        root.insert(
            "saturation".to_owned(),
            serde_json::json!({
                "fluid": table.fluid,
                "backend": table.backend,
                "critical": {"p": table.p_crit, "T": table.t_crit, "v": table.v_crit},
                "triple": {"p": table.p_trip, "T": table.t_trip},
                "T": table.temperature, "p": table.pressure,
                "h_l": table.h_l, "h_v": table.h_v,
                "s_l": table.s_l, "s_v": table.s_v,
                "v_l": table.v_l, "v_v": table.v_v,
            }),
        );
    }
    if let Some(l) = limits {
        root.insert(
            "limits".to_owned(),
            serde_json::json!({
                "p_trip": l.p_trip, "p_min": l.p_min, "p_max": l.p_max,
                "t_trip": l.t_trip, "t_min": l.t_min, "t_max": l.t_max,
                "p_crit": l.p_crit, "t_crit": l.t_crit, "v_crit": l.v_crit,
                "v_intermediate": l.v_intermediate, "v_min": l.v_min, "v_max": l.v_max,
                "s_min": l.s_min, "s_max": l.s_max, "h_min": l.h_min, "h_max": l.h_max,
            }),
        );
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .unwrap_or_else(|_| "{}".to_owned())
}
