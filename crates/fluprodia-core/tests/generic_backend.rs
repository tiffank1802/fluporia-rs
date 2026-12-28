//! Generic-machinery tests with a small analytic mock backend.
//!
//! The mock is *test equipment only* (it is not shipped as a fluid):
//! an ideal-gas single phase plus a Clausius-style saturation relation
//! and linear mixtures. It exists to exercise the ported iterator
//! machinery (`_single_isoline`, `_isothermal`, …) end-to-end and to
//! assert the invariants Python's CoolProp data satisfies (constant
//! property along each isoline, segment point counts). Real-fluid
//! parity is covered by `parity.rs` against CoolProp fixtures.

use std::collections::BTreeMap;

use fluprodia_core::backend::{compute_limits, FluidLimits, FluidPropertyBackend, PhaseSpec};
use fluprodia_core::error::{FluidError, Result};
use fluprodia_core::isoline::{
    calc_individual_isoline, calc_isolines, subcritical_isolines, IndividualIsolineRequest,
};
use fluprodia_core::model::FullState;
use fluprodia_core::property::{IsolineKind, Property};
use fluprodia_core::units::UnitSystem;

const R: f64 = 300.0;
const CP: f64 = 1200.0;
const S_CONST: f64 = -4000.0;
const P_CRIT: f64 = 5.0e6;
const T_CRIT: f64 = 600.0;
const LATENT: f64 = 2.0e6; // J/kg, mock only
const L_OVER_R: f64 = 3000.0;

fn p_sat(t: f64) -> f64 {
    P_CRIT * (-L_OVER_R * (1.0 / t - 1.0 / T_CRIT)).exp()
}
fn t_sat(p: f64) -> f64 {
    (1.0 / T_CRIT - (p.ln() - P_CRIT.ln()) / L_OVER_R).recip()
}

fn gas_state(t: f64, rho: f64) -> FullState {
    FullState {
        p: R * t * rho,
        temperature: t,
        h: CP * t,
        s: CP * t.ln() - R * rho.ln() + S_CONST,
        vol: 1.0 / rho,
        q: -1.0,
    }
}

fn mixture_state(t: f64, q: f64) -> FullState {
    let ps = p_sat(t);
    let v_l = 0.001;
    let v_v = R * t / ps;
    let h_l = 4180.0 * (t - 273.15);
    let s_l = 4180.0 * (t / 273.15).ln();
    FullState {
        p: ps,
        temperature: t,
        h: h_l + q * LATENT,
        s: s_l + q * LATENT / t,
        vol: v_l + q * (v_v - v_l),
        q,
    }
}

#[derive(Debug)]
struct MockBackend;

impl MockBackend {
    fn sat_temperature_for(&self, other: Property, value: f64, q: f64) -> Result<f64> {
        match other {
            Property::Temperature => Ok(value),
            Property::Pressure => Ok(t_sat(value)),
            Property::SpecificVolume | Property::Enthalpy | Property::Entropy => {
                let (mut lo, mut hi) = (250.0f64, T_CRIT);
                let val = |t: f64| mixture_state(t, q).get(other);
                let increasing = val(hi) >= val(lo);
                for _ in 0..100 {
                    let mid = 0.5 * (lo + hi);
                    let go_right = if increasing {
                        val(mid) < value
                    } else {
                        val(mid) > value
                    };
                    if go_right {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                Ok(0.5 * (lo + hi))
            }
            _ => Err(FluidError::Backend("mock: unsupported pair".into())),
        }
    }
}

impl FluidPropertyBackend for MockBackend {
    fn fluid(&self) -> &str {
        "MockFluid"
    }
    fn triple_pressure(&self) -> Result<f64> {
        Ok(p_sat(250.0))
    }
    fn triple_temperature(&self) -> Result<f64> {
        Ok(250.0)
    }
    fn max_pressure(&self) -> Result<f64> {
        Ok(1e8)
    }
    fn max_temperature(&self) -> Result<f64> {
        Ok(1000.0)
    }
    fn critical_pressure(&self) -> Result<f64> {
        Ok(P_CRIT)
    }
    fn critical_temperature(&self) -> Result<f64> {
        Ok(T_CRIT)
    }
    fn critical_density(&self) -> Result<f64> {
        Ok(P_CRIT / (R * T_CRIT))
    }

    fn update_pair(
        &self,
        first: (Property, f64),
        second: (Property, f64),
        _phase: PhaseSpec,
    ) -> Result<FullState> {
        let (a, b) = (first, second);
        let q_pair = if a.0 == Property::Quality {
            Some((a.1, b))
        } else if b.0 == Property::Quality {
            Some((b.1, a))
        } else {
            None
        };
        if let Some((q, (other, value))) = q_pair {
            let t = self.sat_temperature_for(other, value, q)?;
            return Ok(mixture_state(t, q));
        }
        // Single-phase algebra over (T, rho).
        let get = |p: Property| -> Option<f64> {
            if a.0 == p {
                Some(a.1)
            } else if b.0 == p {
                Some(b.1)
            } else {
                None
            }
        };
        let (t, rho): (f64, f64) = match (
            get(Property::Pressure),
            get(Property::Temperature),
            get(Property::Enthalpy),
            get(Property::Entropy),
            get(Property::SpecificVolume),
        ) {
            (Some(p), Some(t), _, _, _) => (t, p / (R * t)),
            (_, Some(t), _, _, Some(v)) => (t, 1.0 / v),
            (Some(p), _, _, _, Some(v)) => (p * v / R, 1.0 / v),
            (_, _, Some(h), _, Some(v)) => (h / CP, 1.0 / v),
            (Some(p), _, _, Some(s), _) => {
                let ln_t = (s + R * p.ln() - R * R.ln() - S_CONST) / (CP + R);
                let t = ln_t.exp();
                (t, p / (R * t))
            }
            (_, Some(t), _, Some(s), _) => {
                let rho = ((CP * t.ln() + S_CONST - s) / R).exp();
                (t, rho)
            }
            (_, _, Some(h), _, _) => {
                let t = h / CP;
                // rho from pressure if present else default vapour-ish
                let rho = get(Property::Pressure).map(|p| p / (R * t)).unwrap_or(1.0);
                (t, rho)
            }
            (_, _, _, Some(s), Some(v)) => {
                let rho = 1.0 / v;
                let t = ((s + R * rho.ln() - S_CONST) / CP).exp();
                (t, rho)
            }
            _ => return Err(FluidError::Backend("mock: unsupported pair".into())),
        };
        if t.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
            || rho.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
            || !t.is_finite()
            || !rho.is_finite()
        {
            return Err(FluidError::Backend("mock: non-physical state".into()));
        }
        Ok(gas_state(t, rho))
    }
}

fn manual_limits() -> FluidLimits {
    FluidLimits {
        p_trip: p_sat(250.0),
        p_min: 5000.0,
        p_max: 2.0e7,
        t_trip: 250.0,
        t_min: 260.0,
        t_max: 900.0,
        p_crit: P_CRIT,
        t_crit: T_CRIT,
        v_crit: R * T_CRIT / P_CRIT,
        v_intermediate: 0.05,
        v_min: 0.0009,
        v_max: 0.5,
        s_min: 0.0,
        s_max: 5000.0,
        h_min: 0.0,
        h_max: 1_000_000.0,
    }
}

#[test]
fn compute_limits_on_mock() {
    let backend = MockBackend;
    let limits = compute_limits(&backend).expect("mock limits derive");
    assert!(limits.v_intermediate > 0.0);
    assert!(limits.v_max > 0.0);
    assert_eq!(limits.t_crit, T_CRIT);
    assert!(limits.s_max > limits.s_min);
}

#[test]
fn generic_calc_isolines_invariants_and_counts() {
    let backend = MockBackend;
    let limits = manual_limits();
    let units = UnitSystem::default();
    let mut spec: BTreeMap<IsolineKind, Vec<f64>> = BTreeMap::new();
    spec.insert(IsolineKind::Pressure, vec![1.0e5]);
    spec.insert(IsolineKind::Temperature, vec![300.0]);
    spec.insert(IsolineKind::Entropy, vec![2000.0]);
    spec.insert(IsolineKind::Quality, vec![0.5]);
    spec.insert(IsolineKind::Enthalpy, vec![400_000.0]);
    spec.insert(IsolineKind::Volume, vec![0.01]);

    let data = calc_isolines(&backend, &limits, &spec, &units).unwrap();

    // Isobaric below p_crit: 120 (liquid T) + 11 (Q) + 69 (vapour T).
    let p_curve = &data.set(IsolineKind::Pressure).unwrap().curves[0].data;
    assert_eq!(p_curve.len(), 200);
    assert!(p_curve.p.iter().all(|v| (*v - 1e5).abs() < 1e-6));

    // Isothermal below T_crit (p_min < p_sat): 100 + 31 + 69.
    let t_curve = &data.set(IsolineKind::Temperature).unwrap().curves[0].data;
    assert_eq!(t_curve.len(), 200);
    assert!(t_curve
        .temperature
        .iter()
        .all(|v| (*v - 300.0).abs() < 1e-6));

    // Isentropic: 200 pressure points.
    let s_curve = &data.set(IsolineKind::Entropy).unwrap().curves[0].data;
    assert_eq!(s_curve.len(), 200);
    assert!(s_curve.s.iter().all(|v| (*v - 2000.0).abs() < 1.0));

    // Isoquality: 80 temperature points, q constant.
    let q_curve = &data.set(IsolineKind::Quality).unwrap().curves[0].data;
    assert_eq!(q_curve.len(), 80);
    assert!(q_curve.q.iter().all(|v| (*v - 0.5).abs() < 1e-12));

    // Isenthalpic: 200 volume points.
    let h_curve = &data.set(IsolineKind::Enthalpy).unwrap().curves[0].data;
    assert_eq!(h_curve.len(), 200);

    // Isochoric: post-filtered, finite T only, vol constant.
    let v_curve = &data.set(IsolineKind::Volume).expect("volume set").curves[0].data;
    assert!(!v_curve.is_empty());
    assert!(v_curve.vol.iter().all(|v| (*v - 0.01).abs() < 1e-12));
    assert!(v_curve.temperature.iter().all(|v| v.is_finite()));
}

#[test]
fn individual_isoline_temperature() {
    let backend = MockBackend;
    let units = UnitSystem::default();
    // T = 320 K between entropy endpoints (display == SI here).
    let s_at = |p: f64| {
        backend
            .update_pair(
                (Property::Pressure, p),
                (Property::Temperature, 320.0),
                PhaseSpec::Unspecified,
            )
            .unwrap()
            .s
    };
    let req = IndividualIsolineRequest {
        isoline_property: Property::Temperature,
        isoline_value: 320.0,
        isoline_value_end: None,
        starting_point: (Property::Pressure, 1.0e5),
        ending_point: (Property::Pressure, 1.0e6),
    };
    let curve = calc_individual_isoline(&backend, &units, &req).unwrap();
    assert_eq!(curve.len(), 100);
    assert!(curve.temperature.iter().all(|v| (*v - 320.0).abs() < 1e-6));
    // Entropy endpoints reproduced (within flash tolerance).
    assert!((curve.s[0] - s_at(1e5)).abs() < 5.0);
    assert!((curve.s[99] - s_at(1e6)).abs() < 5.0);
}

#[test]
fn subcritical_isolines_on_mock() {
    let backend = MockBackend;
    let limits = manual_limits();
    let units = UnitSystem::default();
    let (spec, new_limits) = subcritical_isolines(&backend, &limits, &units, 300.0, 500.0).unwrap();
    for kind in IsolineKind::ALL {
        let values = &spec[&kind];
        assert!(!values.is_empty(), "{} empty", kind.long_name());
        assert!(values.iter().all(|v| v.is_finite()));
    }
    assert_eq!(spec[&IsolineKind::Quality].len(), 11);
    assert!(new_limits.p_max > new_limits.p_min);
    assert!(new_limits.v_max > new_limits.v_min);
    assert!(new_limits.t_min >= limits.t_trip);
}
