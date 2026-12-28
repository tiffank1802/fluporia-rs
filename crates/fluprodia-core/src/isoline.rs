//! Isoline calculation — a port of `FluidPropertyDiagram.calc_isolines`
//! and friends (`_isobaric`, `_isochoric`, `_isothermal`, `_isoquality`,
//! `_isenthalpic`, `_isentropic`, `_single_isoline`,
//! `_setup_isoline_defaults`, `set_isolines_subcritical`,
//! `calc_individual_isoline`).
//!
//! Iterator sequences (geomspaces/linspaces, segment counts, the
//! `0.999`/`1.001` saturation offsets, the Hampel post-filter of the
//! isochoric lines, …) are reproduced exactly; see the Python source
//! for the originals. Backend flash failures become NaN points, again
//! exactly as in Python.

use std::collections::BTreeMap;

use crate::backend::{FluidLimits, FluidPropertyBackend, PhaseSpec};
use crate::error::{FluidError, Result};
use crate::model::{FullState, IsolineCurve, StateCurve};
use crate::property::{IsolineKind, Property};
use crate::ranges;
use crate::ranges::round8;
use crate::saturation::{
    saturation_pressure_at_density_q, saturation_pressure_at_temperature,
    saturation_temperature_at_pressure,
};
use crate::units::UnitSystem;

/// Default isoline values per kind (Python `_setup_isoline_defaults`),
/// in SI units, rounded to 8 decimals (numpy `.round(8)`).
pub fn default_isolines(limits: &FluidLimits) -> Result<BTreeMap<IsolineKind, Vec<f64>>> {
    let mut out: BTreeMap<IsolineKind, Vec<f64>> = BTreeMap::new();

    let quality: Vec<f64> = ranges::linspace(0.0, 1.0, 11, true)
        .into_iter()
        .map(round8)
        .collect();
    out.insert(IsolineKind::Quality, quality);

    // Python: step = round(int(T_max - T_min) / 15, -1);  int() truncates.
    let t_step = ranges::round_half_even(((limits.t_max - limits.t_min) as i64) as f64 / 15.0, -1);
    if t_step == 0.0 {
        return Err(FluidError::InvalidRange(
            "temperature default isoline step computed to zero".to_owned(),
        ));
    }
    let mut temp_values = vec![limits.t_min];
    let mut descending = ranges::arange(limits.t_max, limits.t_min, -t_step);
    descending.reverse();
    temp_values.extend(descending);
    out.insert(
        IsolineKind::Temperature,
        temp_values.into_iter().map(round8).collect(),
    );

    let s_step = ranges::round_half_even(((limits.s_max - limits.s_min) as i64) as f64 / 15.0, -1);
    if s_step == 0.0 {
        return Err(FluidError::InvalidRange(
            "entropy default isoline step computed to zero".to_owned(),
        ));
    }
    out.insert(
        IsolineKind::Entropy,
        ranges::arange(limits.s_min, limits.s_max, s_step)
            .into_iter()
            .map(round8)
            .collect(),
    );

    let h_step = ranges::round_half_even(((limits.h_max - limits.h_min) as i64) as f64 / 15.0, -1);
    if h_step == 0.0 {
        return Err(FluidError::InvalidRange(
            "enthalpy default isoline step computed to zero".to_owned(),
        ));
    }
    // Python quirk: enthalpy defaults start at 0, not at h_min.
    out.insert(
        IsolineKind::Enthalpy,
        ranges::arange(0.0, limits.h_max, h_step)
            .into_iter()
            .map(round8)
            .collect(),
    );

    out.insert(
        IsolineKind::Pressure,
        ranges::isolines_log(limits.p_min + 1e-2, limits.p_max)
            .into_iter()
            .map(round8)
            .collect(),
    );
    out.insert(
        IsolineKind::Volume,
        ranges::isolines_log(limits.v_min, limits.v_max)
            .into_iter()
            .map(round8)
            .collect(),
    );
    Ok(out)
}

/// Convert display-unit isoline values to SI and round to 8 decimals
/// (Python `set_isolines`: `convert_to_SI(...).round(8)`).
pub fn isolines_to_si(
    spec: &[(IsolineKind, Vec<f64>)],
    units: &UnitSystem,
) -> BTreeMap<IsolineKind, Vec<f64>> {
    let mut out = BTreeMap::new();
    for (kind, values) in spec {
        let si = units.to_si_slice(values, kind.property());
        out.insert(*kind, si.into_iter().map(round8).collect());
    }
    out
}

/// Value(s) of the constant property along an isoline.
#[derive(Debug, Clone)]
pub enum IsolineValue {
    /// One constant value for the whole curve.
    Scalar(f64),
    /// One value per point (used by `calc_individual_isoline`).
    Vector(Vec<f64>),
}

/// Port of Python `_single_isoline`.
///
/// `iterators` are `(property, values)` segments evaluated in order.
/// For each point the pair `(isoline_property, isoline_value)` x
/// `(iterator_property, iterator_value)` is flashed; failures leave
/// NaN in all non-iterator/non-isoline arrays (Python behaviour).
pub fn single_isoline<B: FluidPropertyBackend>(
    backend: &B,
    iterators: &[(Property, Vec<f64>)],
    isoline_property: Property,
    isoline_value: &IsolineValue,
) -> Result<StateCurve> {
    let total: usize = iterators.iter().map(|(_, v)| v.len()).sum();
    let isoline_vec: Vec<f64> = match isoline_value {
        IsolineValue::Scalar(v) => vec![*v; total],
        IsolineValue::Vector(values) => {
            if values.len() != total {
                return Err(FluidError::InvalidData(format!(
                    "isoline value vector length {} does not match iterator length {}",
                    values.len(),
                    total
                )));
            }
            values.clone()
        }
    };

    let mut curve = StateCurve {
        p: vec![f64::NAN; total],
        temperature: vec![f64::NAN; total],
        h: vec![f64::NAN; total],
        s: vec![f64::NAN; total],
        vol: vec![f64::NAN; total],
        q: vec![f64::NAN; total],
    };
    *curve.get_mut(isoline_property) = isoline_vec.clone();

    let mut offset = 0usize;
    for (iterator_property, iterator_values) in iterators {
        if *iterator_property == isoline_property {
            return Err(FluidError::InvalidData(
                "iterator property must differ from isoline property".to_owned(),
            ));
        }
        // Iterator array: segments concatenated (Python `+=` on lists).
        {
            let arr = curve.get_mut(*iterator_property);
            for (j, v) in iterator_values.iter().enumerate() {
                arr[offset + j] = *v;
            }
        }
        let phase =
            if *iterator_property == Property::Quality || isoline_property == Property::Quality {
                PhaseSpec::TwoPhase
            } else {
                PhaseSpec::Unspecified
            };
        for (j, iter_value) in iterator_values.iter().enumerate() {
            let idx = offset + j;
            let iso_value = isoline_vec[idx];
            if let Ok(state) = backend.update_pair(
                (isoline_property, iso_value),
                (*iterator_property, *iter_value),
                phase,
            ) {
                for prop in Property::ALL {
                    if prop != isoline_property && prop != *iterator_property {
                        curve.get_mut(prop)[idx] = state.get(prop);
                    }
                }
            }
            // On failure all result properties stay NaN (Python).
        }
        offset += iterator_values.len();
    }
    Ok(curve)
}

fn curve_for<B: FluidPropertyBackend>(
    backend: &B,
    index: usize,
    kind: IsolineKind,
    value: f64,
    data: StateCurve,
) -> IsolineCurve {
    let _ = backend;
    IsolineCurve {
        index,
        kind,
        value_si: value,
        data,
    }
}

/// `_isobaric` for one pressure value.
fn isobaric_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    p: f64,
) -> Result<IsolineCurve> {
    let mut iterators = vec![
        (
            Property::SpecificVolume,
            ranges::geomspace(limits.v_min, limits.v_intermediate, 100, false),
        ),
        (
            Property::SpecificVolume,
            ranges::geomspace(limits.v_intermediate, limits.v_max, 100, true),
        ),
    ];
    if p <= limits.p_crit {
        if let Ok(t_sat) = saturation_temperature_at_pressure(backend, p) {
            iterators = vec![
                (
                    Property::Temperature,
                    ranges::geomspace(limits.t_min, t_sat * 0.999, 120, true),
                ),
                (Property::Quality, ranges::linspace(0.0, 1.0, 11, true)),
                (
                    Property::Temperature,
                    ranges::geomspace(t_sat * 1.001, limits.t_max, 69, true),
                ),
            ];
        }
    }
    let data = single_isoline(
        backend,
        &iterators,
        Property::Pressure,
        &IsolineValue::Scalar(p),
    )?;
    Ok(curve_for(backend, index, IsolineKind::Pressure, p, data))
}

/// `_isochoric` for one specific-volume value (with the Hampel
/// post-filter of the Python implementation).
fn isochoric_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    v: f64,
) -> Result<IsolineCurve> {
    let mut iterators = vec![(
        Property::Pressure,
        concat(
            &ranges::geomspace(limits.p_min, limits.p_crit * 0.8, 100, false),
            &ranges::geomspace(limits.p_crit * 0.8, limits.p_max, 100, true),
        ),
    )];
    let q_for_sat = if v > limits.v_crit { 1.0 } else { 0.0 };
    if let Ok(p_sat) = saturation_pressure_at_density_q(backend, 1.0 / v, q_for_sat) {
        iterators = vec![(
            Property::Pressure,
            concat(
                &ranges::geomspace(limits.p_min, p_sat, 100, false),
                &ranges::geomspace(p_sat, limits.p_max, 100, true),
            ),
        )];
    }

    let mut datapoints = single_isoline(
        backend,
        &iterators,
        Property::SpecificVolume,
        &IsolineValue::Scalar(v),
    )?;

    // --- Python post-processing -------------------------------------
    // mask_nan = isnan(T); drop those rows in every array.
    {
        let keep: Vec<bool> = datapoints.temperature.iter().map(|t| !t.is_nan()).collect();
        datapoints.retain(&keep);
    }
    // mask = T < 2*T_crit; ydata = T[mask]
    let mut remove = vec![false; datapoints.len()];
    let ydata: Vec<f64> = datapoints
        .temperature
        .iter()
        .filter(|t| **t < limits.t_crit * 2.0)
        .cloned()
        .collect();
    if ydata.len() > 2 {
        let (_, outlier_mask) = ranges::hampel_filter(&ydata, 15, 1.5);
        let remove_outliers: Vec<bool> = ydata.iter().map(|t| *t < limits.t_crit).collect();
        // mask[mask] = outlier_mask & remove_outliers_mask
        let mut k = 0usize;
        for (idx, t) in datapoints.temperature.iter().enumerate() {
            if *t < limits.t_crit * 2.0 {
                remove[idx] = outlier_mask[k] && remove_outliers[k];
                k += 1;
            }
        }
        let any = remove.iter().any(|r| *r);
        if any {
            let keep: Vec<bool> = remove.iter().map(|r| !*r).collect();
            datapoints.retain(&keep);
        } else {
            // No Hampel removals: drop points with decreasing temperature.
            let mut dec: Vec<bool> = datapoints
                .temperature
                .windows(2)
                .map(|w| w[1] - w[0] < 0.0)
                .collect();
            if !datapoints.temperature.is_empty() {
                dec.insert(0, false);
            }
            if !dec.is_empty() {
                let keep: Vec<bool> = dec.iter().map(|r| !*r).collect();
                datapoints.retain(&keep);
            }
        }
    }
    Ok(curve_for(
        backend,
        index,
        IsolineKind::Volume,
        v,
        datapoints,
    ))
}

/// `_isoquality` for one quality value.
fn isoquality_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    q: f64,
) -> Result<IsolineCurve> {
    let iterators = if limits.p_min < limits.p_crit {
        vec![(
            Property::Temperature,
            concat(
                &ranges::linspace(limits.t_min, limits.t_crit * 0.97, 40, false),
                &ranges::linspace(limits.t_crit * 0.97, limits.t_crit, 40, true),
            ),
        )]
    } else {
        Vec::new()
    };
    let data = single_isoline(
        backend,
        &iterators,
        Property::Quality,
        &IsolineValue::Scalar(q),
    )?;
    Ok(curve_for(backend, index, IsolineKind::Quality, q, data))
}

/// `_isenthalpic` for one enthalpy value.
fn isenthalpic_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    h: f64,
) -> Result<IsolineCurve> {
    let iterators = vec![
        (
            Property::SpecificVolume,
            ranges::geomspace(limits.v_min, limits.v_intermediate, 100, false),
        ),
        (
            Property::SpecificVolume,
            ranges::geomspace(limits.v_intermediate, limits.v_max, 100, true),
        ),
    ];
    let data = single_isoline(
        backend,
        &iterators,
        Property::Enthalpy,
        &IsolineValue::Scalar(h),
    )?;
    Ok(curve_for(backend, index, IsolineKind::Enthalpy, h, data))
}

/// `_isothermal` for one temperature value.
fn isothermal_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    t: f64,
) -> Result<IsolineCurve> {
    let mut iterators = vec![(
        Property::Pressure,
        ranges::geomspace(limits.p_min, limits.p_max, 200, true),
    )];

    if t <= limits.t_crit && t >= limits.t_trip {
        let p_sat = saturation_pressure_at_temperature(backend, t)?;
        if limits.p_min < p_sat * 0.999 {
            iterators = vec![
                (
                    Property::Pressure,
                    ranges::geomspace(limits.p_min, p_sat * 0.999, 100, true),
                ),
                (Property::Quality, ranges::linspace(1.0, 0.0, 31, true)),
                (
                    Property::Pressure,
                    ranges::geomspace(p_sat * 1.001, limits.p_max, 69, true),
                ),
            ];
        } else if limits.p_min < p_sat * 1.01 {
            iterators = vec![
                (Property::Quality, ranges::linspace(1.0, 0.0, 31, true)),
                (
                    Property::Pressure,
                    ranges::geomspace(p_sat * 1.001, limits.p_max, 169, true),
                ),
            ];
        }
    } else if t <= limits.t_crit * 1.2 && t >= limits.t_trip {
        let s_start = backend
            .update_pair(
                (Property::Pressure, limits.p_crit * 0.7),
                (Property::Temperature, t),
                PhaseSpec::Unspecified,
            )?
            .s;
        let s_end = backend
            .update_pair(
                (Property::Pressure, limits.p_crit * 1.2),
                (Property::Temperature, t),
                PhaseSpec::Unspecified,
            )?
            .s;
        iterators = vec![
            (
                Property::Pressure,
                ranges::geomspace(limits.p_min, limits.p_crit * 0.7, 80, false),
            ),
            (
                Property::Entropy,
                ranges::linspace(s_start, s_end, 40, false),
            ),
            (
                Property::Pressure,
                ranges::geomspace(limits.p_crit * 1.2, limits.p_max, 80, true),
            ),
        ];
    }

    let data = single_isoline(
        backend,
        &iterators,
        Property::Temperature,
        &IsolineValue::Scalar(t),
    )?;
    Ok(curve_for(backend, index, IsolineKind::Temperature, t, data))
}

/// `_isentropic` for one entropy value.
fn isentropic_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    index: usize,
    s: f64,
) -> Result<IsolineCurve> {
    let iterators = vec![(
        Property::Pressure,
        concat(
            &ranges::geomspace(limits.p_min, limits.p_crit * 0.8, 100, false),
            &ranges::geomspace(limits.p_crit * 0.8, limits.p_max, 100, true),
        ),
    )];
    let data = single_isoline(
        backend,
        &iterators,
        Property::Entropy,
        &IsolineValue::Scalar(s),
    )?;
    Ok(curve_for(backend, index, IsolineKind::Entropy, s, data))
}

fn concat(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out
}

/// Calculate all isolines (Python `calc_isolines`, in its order:
/// isobaric, isochoric, isoquality, isenthalpic, isothermal,
/// isentropic) and assemble a [`crate::model::DiagramData`].
///
/// If the backend carries precomputed data for a value, it is used
/// verbatim (exact Python parity) instead of the iterator machinery.
pub fn calc_isolines<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    spec: &BTreeMap<IsolineKind, Vec<f64>>,
    units: &UnitSystem,
) -> Result<crate::model::DiagramData> {
    use crate::model::{DiagramData, IsolineSet};

    let mut data = DiagramData::new(backend.fluid(), backend.backend_name());
    data.units = units.clone();

    // Python calc_isolines order — preserved for stateful backends.
    let order = [
        IsolineKind::Pressure,
        IsolineKind::Volume,
        IsolineKind::Quality,
        IsolineKind::Enthalpy,
        IsolineKind::Temperature,
        IsolineKind::Entropy,
    ];
    for kind in order {
        let Some(values) = spec.get(&kind) else {
            continue;
        };
        let mut set = IsolineSet::new(kind);
        for (index, &value) in values.iter().enumerate() {
            let curve = if let Some(pre) = backend.precomputed_isoline(kind, value) {
                IsolineCurve {
                    index,
                    kind,
                    value_si: value,
                    data: pre,
                }
            } else {
                match kind {
                    IsolineKind::Pressure => isobaric_curve(backend, limits, index, value)?,
                    IsolineKind::Volume => isochoric_curve(backend, limits, index, value)?,
                    IsolineKind::Quality => isoquality_curve(backend, limits, index, value)?,
                    IsolineKind::Enthalpy => isenthalpic_curve(backend, limits, index, value)?,
                    IsolineKind::Temperature => isothermal_curve(backend, limits, index, value)?,
                    IsolineKind::Entropy => isentropic_curve(backend, limits, index, value)?,
                }
            };
            set.curves.push(curve);
        }
        data.isolines.insert(kind, set);
    }

    // Saturation dome: prefer the Q=0/Q=1 curves just calculated
    // (exact Python data), fall back to the backend saturation API.
    data.saturation = crate::diagram::saturation_from_quality_isolines(&data)
        .or_else(|| crate::saturation::saturation_curve(backend, limits, 25).ok());
    Ok(data)
}

/// Port of `set_isolines_subcritical(T_min, T_max)`.
///
/// Temperatures are given in the *display* unit of the unit system
/// (Python converts the critical temperature for the comparison too).
/// Returns the new isoline specification (SI) and the mutated limits.
pub fn subcritical_isolines<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    units: &UnitSystem,
    t_min_display: f64,
    t_max_display: f64,
) -> Result<(BTreeMap<IsolineKind, Vec<f64>>, FluidLimits)> {
    let mut limits = *limits;
    let t_crit_display = units.from_si(limits.t_crit, Property::Temperature);
    if t_min_display > t_crit_display {
        return Err(FluidError::InvalidRange(format!(
            "T_min = {t_min_display} cannot be higher than critical point temperature {t_crit_display}."
        )));
    }

    let t_values_si = units.to_si_slice(
        &ranges::linear_range_default(t_min_display, t_max_display),
        Property::Temperature,
    );
    limits.t_min = t_values_si.iter().cloned().fold(f64::INFINITY, f64::min);
    limits.t_max = t_values_si
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max);

    let p_min_sat = saturation_pressure_at_temperature(backend, limits.t_min)?;
    let p_max_val = limits.p_crit * 1.1;
    let p_values = ranges::log_range_default(p_min_sat, p_max_val);
    limits.p_min = p_values.iter().cloned().fold(f64::INFINITY, f64::min);
    limits.p_max = p_values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

    limits.t_min = saturation_temperature_at_pressure(backend, limits.p_min.max(limits.p_trip))?;

    let mut t_min_dense = limits.t_min;
    if backend.has_melting_line() {
        let t_melt = backend.melting_temperature(limits.p_max)?;
        t_min_dense = t_min_dense.max(t_melt);
    }

    let state_vmin = backend.update_pair(
        (Property::Temperature, t_min_dense),
        (Property::Pressure, limits.p_max),
        PhaseSpec::Unspecified,
    )?;
    let state_vmax = backend.update_pair(
        (Property::Temperature, limits.t_max),
        (Property::Pressure, limits.p_min),
        PhaseSpec::Unspecified,
    )?;
    limits.v_min = state_vmin.vol;
    limits.v_max = state_vmax.vol;

    let s_min_pt = state_vmin.s;
    let s_max_pt = state_vmax.s;
    let h_min_pt = state_vmin.h;
    let h_max_pt = state_vmax.h;

    let mut spec: BTreeMap<IsolineKind, Vec<f64>> = BTreeMap::new();
    spec.insert(IsolineKind::Temperature, t_values_si);
    spec.insert(IsolineKind::Pressure, p_values);
    spec.insert(
        IsolineKind::Volume,
        ranges::log_range_default(limits.v_min, limits.v_max),
    );
    spec.insert(
        IsolineKind::Entropy,
        ranges::linear_range_default(s_min_pt, s_max_pt),
    );
    spec.insert(
        IsolineKind::Enthalpy,
        ranges::linear_range_default(h_min_pt, h_max_pt),
    );
    spec.insert(IsolineKind::Quality, ranges::linspace(0.0, 1.0, 11, true));
    Ok((spec, limits))
}

/// Request for one individual isoline (Python `calc_individual_isoline`).
/// All values are in *display* units of the unit system.
#[derive(Debug, Clone, Copy)]
pub struct IndividualIsolineRequest {
    /// Constant property of the line (`Q` is not allowed, as in Python).
    pub isoline_property: Property,
    /// Value of the isoline (start, in display units).
    pub isoline_value: f64,
    /// Optional end value of the isoline (defaults to `isoline_value`).
    pub isoline_value_end: Option<f64>,
    /// `(property, value)` of the starting point (display units).
    pub starting_point: (Property, f64),
    /// `(property, value)` of the ending point (display units).
    pub ending_point: (Property, f64),
}

/// Port of `calc_individual_isoline` (without the Q-crossing insertion
/// smoothing of the original for the `vol` case — see
/// `insert_q_crossings` notes). Returns a curve in *display* units,
/// like the Python dict.
pub fn calc_individual_isoline<B: FluidPropertyBackend>(
    backend: &B,
    units: &UnitSystem,
    request: &IndividualIsolineRequest,
) -> Result<StateCurve> {
    let isoline_property = request.isoline_property;
    if isoline_property == Property::Quality {
        return Err(FluidError::UnknownProperty(
            "Q isolines cannot be calculated individually (Python: 'Isoline of type Q not available.')".to_owned(),
        ));
    }
    let value_si = units.to_si(request.isoline_value, isoline_property);
    let value_end_si = units.to_si(
        request.isoline_value_end.unwrap_or(request.isoline_value),
        isoline_property,
    );
    let start_si = units.to_si(request.starting_point.1, request.starting_point.0);
    let end_si = units.to_si(request.ending_point.1, request.ending_point.0);
    let start_prop = request.starting_point.0;
    let end_prop = request.ending_point.0;

    let isoline_vector = ranges::linspace(value_si, value_end_si, 100, true);
    let iterator: (Property, Vec<f64>);
    let value_vector: Vec<f64>;

    if isoline_property == Property::SpecificVolume {
        let pressure_start = if start_prop == Property::Pressure {
            start_si
        } else {
            backend
                .update_pair(
                    (start_prop, start_si),
                    (isoline_property, value_si),
                    PhaseSpec::Unspecified,
                )?
                .p
        };
        let pressure_end = if end_prop == Property::Pressure {
            end_si
        } else {
            backend
                .update_pair(
                    (end_prop, end_si),
                    (isoline_property, value_end_si),
                    PhaseSpec::Unspecified,
                )?
                .p
        };
        iterator = (
            Property::Pressure,
            ranges::geomspace(pressure_start, pressure_end, 100, true),
        );
        value_vector = isoline_vector;
    } else if isoline_property == Property::Temperature {
        let entropy_start = if start_prop == Property::Entropy {
            start_si
        } else {
            backend
                .update_pair(
                    (start_prop, start_si),
                    (isoline_property, value_si),
                    PhaseSpec::Unspecified,
                )?
                .s
        };
        let entropy_end = if end_prop == Property::Entropy {
            end_si
        } else {
            backend
                .update_pair(
                    (end_prop, end_si),
                    (isoline_property, value_end_si),
                    PhaseSpec::Unspecified,
                )?
                .s
        };
        iterator = (
            Property::Entropy,
            ranges::linspace(entropy_start, entropy_end, 100, true),
        );
        value_vector = isoline_vector;
    } else {
        let density_start = density_at(backend, start_prop, start_si, isoline_property, value_si)?;
        let density_end = density_at(backend, end_prop, end_si, isoline_property, value_end_si)?;
        if isoline_property == Property::Pressure {
            // Python density_change construction (reversed diffs).
            let density_range = ranges::geomspace(density_start, density_end, 100, true);
            let total = density_range[0] - density_range[density_range.len() - 1];
            let mut density_change = vec![0.0; density_range.len()];
            for i in 1..density_range.len() {
                // diff reversed: diff[k] = range[k+1]-range[k];
                // reversed diffs indexed by i-1.
                density_change[i] = (density_range[density_range.len() - 1 - (i - 1)]
                    - density_range[density_range.len() - 2 - (i - 1)])
                    / total;
            }
            let mut cum = 0.0;
            value_vector = density_change
                .iter()
                .map(|d| {
                    cum += d;
                    value_si + cum * (value_si - value_end_si)
                })
                .collect();
        } else {
            value_vector = isoline_vector;
        }
        // Python recomputes the geomspace for the iterator:
        //   ("vol", 1 / geomspace(density_start, density_end, 100))
        let vol_values: Vec<f64> = ranges::geomspace(density_start, density_end, 100, true)
            .into_iter()
            .map(|d| 1.0 / d)
            .collect();
        iterator = (Property::SpecificVolume, vol_values);
    }

    let iterator_prop = iterator.0;
    let mut datapoints = single_isoline(
        backend,
        &[iterator],
        isoline_property,
        &IsolineValue::Vector(value_vector),
    )?;

    if matches!(
        isoline_property,
        Property::Temperature | Property::Pressure | Property::SpecificVolume
    ) {
        let iter_values = datapoints.get(iterator_prop);
        let mut rising = iter_values.first().copied().unwrap_or(0.0)
            < iter_values.last().copied().unwrap_or(0.0);
        if iterator_prop == Property::SpecificVolume {
            rising = !rising;
        }
        let crossings = get_q_crossings(&datapoints, isoline_property, rising);
        if !crossings.is_empty() {
            datapoints = insert_q_crossings(backend, datapoints, isoline_property, &crossings)?;
        }
    }

    // Convert SI -> display units (Python returns display-unit dict).
    let mut out = datapoints;
    for prop in Property::ALL {
        let converted = units.from_si_slice(out.get(prop), prop);
        *out.get_mut(prop) = converted;
    }
    Ok(out)
}

fn density_at<B: FluidPropertyBackend>(
    backend: &B,
    prop: Property,
    value_si: f64,
    isoline_property: Property,
    isoline_value_si: f64,
) -> Result<f64> {
    if prop == Property::SpecificVolume {
        return Ok(1.0 / value_si);
    }
    let state = backend.update_pair(
        (prop, value_si),
        (isoline_property, isoline_value_si),
        PhaseSpec::Unspecified,
    )?;
    Ok(1.0 / state.vol)
}

/// (Q threshold, property value in SI) crossings, in Python insertion
/// order (gas `Q=1` first, then liquid `Q=0`).
fn get_q_crossings(datapoints: &StateCurve, property: Property, rising: bool) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let q = &datapoints.q;
    let values = datapoints.get(property);
    let num = q.len();
    let idx_gas: Vec<usize> = (0..num)
        .filter(|&i| (1.0 - q[i]) < q[i] && q[i] > -1.0)
        .collect();
    let idx_liq: Vec<usize> = (0..num)
        .filter(|&i| (1.0 - q[i]) > q[i] && q[i] > -1.0)
        .collect();

    if idx_gas.len() > 1 {
        let (pos_idx, next_off) = if rising {
            (0usize, 1i64)
        } else {
            (idx_gas.len() - 1, -1i64)
        };
        let at = idx_gas[pos_idx];
        if at > 0 && at < num - 1 {
            let q1 = q[at];
            let q2 = q[(at as i64 + next_off) as usize];
            let v1 = values[at];
            let v2 = values[(at as i64 + next_off) as usize];
            if q2 != q1 {
                out.push((1.0, v1 + (1.0 - q1) / (q2 - q1) * (v2 - v1)));
            }
        }
    }
    if idx_liq.len() > 1 {
        let use_first = !rising || property == Property::SpecificVolume;
        let (pos_idx, next_off) = if use_first {
            (0usize, 1i64)
        } else {
            (idx_liq.len() - 1, -1i64)
        };
        let at = idx_liq[pos_idx];
        if at > 0 && at < num - 1 {
            let q1 = q[at];
            let q2 = q[(at as i64 + next_off) as usize];
            let v1 = values[at];
            let v2 = values[(at as i64 + next_off) as usize];
            if q2 != q1 {
                out.push((0.0, v1 + (0.0 - q1) / (q2 - q1) * (v2 - v1)));
            }
        }
    }
    out
}

fn insert_q_crossings<B: FluidPropertyBackend>(
    backend: &B,
    mut datapoints: StateCurve,
    property: Property,
    crossings: &[(f64, f64)],
) -> Result<StateCurve> {
    for &(q_target, value) in crossings {
        // For vol the CoolProp pair input is density; the stored curve
        // value stays specific volume (Python inserts the density into
        // the vol array here — a likely upstream bug; we insert the
        // correct vol and flag the divergence in the README).
        let (pair_value, stored_value) = if property == Property::SpecificVolume {
            (1.0 / value, value)
        } else {
            (value, value)
        };
        let state = match backend.update_pair(
            (property, pair_value),
            (Property::Quality, q_target),
            PhaseSpec::TwoPhase,
        ) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let position = if property == Property::SpecificVolume {
            // Python: arg_sorted = argsort(T); idx = searchsorted(T, T_new)
            // (searchsorted over the *unsorted* array); position = arg_sorted[idx].
            let t_new = state.temperature;
            let mut sorted_idx: Vec<usize> = (0..datapoints.len()).collect();
            sorted_idx.sort_by(|&a, &b| {
                datapoints.temperature[a]
                    .partial_cmp(&datapoints.temperature[b])
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let idx = datapoints.temperature.partition_point(|v| *v < t_new);
            if idx < sorted_idx.len() {
                sorted_idx[idx]
            } else {
                datapoints.len()
            }
        } else {
            let s_new = state.s;
            let rising = datapoints.s.first().copied().unwrap_or(0.0)
                < datapoints.s.last().copied().unwrap_or(0.0);
            if rising {
                datapoints.s.partition_point(|v| *v < s_new)
            } else {
                // searchsorted(-s, -s_new)  ==  first index with -s >= -s_new
                datapoints
                    .s
                    .iter()
                    .position(|v| *v <= s_new)
                    .unwrap_or(datapoints.len())
            }
        };

        insert_state_at(&mut datapoints, position, &state, property, stored_value);
    }
    Ok(datapoints)
}

fn insert_state_at(
    curve: &mut StateCurve,
    position: usize,
    state: &FullState,
    property: Property,
    stored_value: f64,
) {
    let pos = position.min(curve.len());
    for prop in Property::ALL {
        let v = if prop == property {
            stored_value
        } else {
            state.get(prop)
        };
        curve.get_mut(prop).insert(pos, v);
    }
}
