//! `PrecomputedBackend`: a [`FluidPropertyBackend`] backed by
//! Python-generated JSON (fluprodia `to_json` exports and this repo's
//! fixtures). This is what makes the whole pipeline testable — and the
//! browser demo runnable — without any thermodynamic solver.
//!
//! Supported pair updates:
//! - any pair involving `Q` with `T`, `p`, `vol`, `h` or `s`
//!   (via the saturation table, or by interpolating the matching
//!   precomputed quality curve),
//! - everything else returns [`FluidError::Backend`]: a saturation
//!   table + isoline set does not define arbitrary single-phase states,
//!   and guessing would corrupt parity. The diagram builder never needs
//!   those pairs for values present in the precomputed set because it
//!   uses [`FluidPropertyBackend::precomputed_isoline`] directly.

use crate::backend::{FluidLimits, FluidPropertyBackend, PhaseSpec};
use crate::error::{FluidError, Result};
use crate::json_io::{parse_fluprodia_json, ParsedDiagramJson};
use crate::model::{DiagramData, FullState, StateCurve};
use crate::property::{IsolineKind, Property};
use crate::saturation::{missing_trivial, SaturationState, SaturationTable};

/// Backend serving states/curves from precomputed (Python) data.
#[derive(Debug, Clone)]
pub struct PrecomputedBackend {
    fluid: String,
    backend_name: String,
    parsed: ParsedDiagramJson,
}

impl PrecomputedBackend {
    /// Load from a fluprodia JSON string (v4, legacy v3, or a fixture
    /// with `saturation`/`limits` extension keys).
    pub fn from_json_str(json: &str) -> Result<Self> {
        let parsed = parse_fluprodia_json(json)?;
        Ok(PrecomputedBackend {
            fluid: parsed.fluid.clone(),
            backend_name: parsed.backend.clone(),
            parsed,
        })
    }

    /// Wrap an already-parsed document.
    pub fn from_parsed(parsed: ParsedDiagramJson) -> Self {
        PrecomputedBackend {
            fluid: parsed.fluid.clone(),
            backend_name: parsed.backend.clone(),
            parsed,
        }
    }

    /// The parsed document this backend was built from.
    pub fn parsed(&self) -> &ParsedDiagramJson {
        &self.parsed
    }

    /// Assemble full diagram data from the stored JSON, with the
    /// META units and styles at Python defaults. The saturation dome
    /// is taken from the table if present, else from Q=0/Q=1 curves.
    pub fn diagram_data(&self) -> DiagramData {
        let mut data = DiagramData::new(self.fluid.clone(), self.backend_name.clone());
        data.units = self.parsed.units.clone();
        data.isolines = self.parsed.isolines.clone();
        data.saturation = self
            .parsed
            .saturation
            .as_ref()
            .map(|table| {
                let mut liquid = StateCurve::default();
                let mut vapor = StateCurve::default();
                for state in table.states() {
                    liquid.push_state(&state.liquid());
                    vapor.push_state(&state.vapor());
                }
                crate::saturation::SaturationCurve {
                    liquid,
                    vapor,
                    critical: FullState {
                        p: table.p_crit,
                        temperature: table.t_crit,
                        h: f64::NAN,
                        s: f64::NAN,
                        vol: table.v_crit,
                        q: f64::NAN,
                    },
                }
            })
            .or_else(|| crate::diagram::saturation_from_quality_isolines(&data));
        data
    }

    fn trivial_from_limits_or_table(&self, which: Trivial) -> Result<f64> {
        if let Some(l) = &self.parsed.limits {
            return Ok(match which {
                Trivial::PTrip => l.p_trip,
                Trivial::TTrip => l.t_trip,
                Trivial::PMax => l.p_max,
                Trivial::TMax => l.t_max,
                Trivial::PCrit => l.p_crit,
                Trivial::TCrit => l.t_crit,
                Trivial::RhoCrit => 1.0 / l.v_crit,
            });
        }
        if let Some(t) = &self.parsed.saturation {
            return match which {
                Trivial::PTrip => Ok(t.p_trip),
                Trivial::TTrip => Ok(t.t_trip),
                Trivial::PCrit => Ok(t.p_crit),
                Trivial::TCrit => Ok(t.t_crit),
                Trivial::RhoCrit => Ok(1.0 / t.v_crit),
                Trivial::PMax | Trivial::TMax => Err(missing_trivial(
                    "p_max/t_max (not stored in the saturation table)",
                )),
            };
        }
        Err(missing_trivial(
            "trivial quantities (no limits/table stored)",
        ))
    }

    /// Interpolate the precomputed quality curve for exactly `q`
    /// at the other property value.
    fn quality_curve_state(&self, q: f64, other: Property, other_value: f64) -> Option<FullState> {
        let set = self.parsed.isolines.get(&IsolineKind::Quality)?;
        let curve = set.curves.iter().find(|c| (c.value_si - q).abs() <= 1e-9)?;
        interpolate_curve_by(&curve.data, other, other_value)
    }
}

#[derive(Debug, Clone, Copy)]
enum Trivial {
    PTrip,
    TTrip,
    PMax,
    TMax,
    PCrit,
    TCrit,
    RhoCrit,
}

/// Linear mixture of a saturation state at quality `q`.
fn mixture(sat: &SaturationState, q: f64) -> FullState {
    FullState {
        p: sat.pressure,
        temperature: sat.temperature,
        h: sat.h_l + q * (sat.h_v - sat.h_l),
        s: sat.s_l + q * (sat.s_v - sat.s_l),
        vol: sat.v_l + q * (sat.v_v - sat.v_l),
        q,
    }
}

/// Find bracketing points along `other` in the curve and linearly
/// interpolate a full state. The curve arrays are assumed locally
/// monotonic in `other` (true for the Python quality iterators, which
/// sweep temperature); the first bracketing segment wins.
fn interpolate_curve_by(curve: &StateCurve, other: Property, target: f64) -> Option<FullState> {
    let axis = curve.get(other);
    if axis.len() < 2 {
        return None;
    }
    let state_at = |i: usize| FullState {
        p: curve.p[i],
        temperature: curve.temperature[i],
        h: curve.h[i],
        s: curve.s[i],
        vol: curve.vol[i],
        q: curve.q[i],
    };
    // Exact / endpoint hits first.
    for (i, &v) in axis.iter().enumerate() {
        if v == target {
            return Some(state_at(i));
        }
    }
    for i in 0..axis.len() - 1 {
        let (a, b) = (axis[i], axis[i + 1]);
        if (a <= target && target <= b) || (b <= target && target <= a) {
            if b == a {
                return Some(state_at(i));
            }
            let frac = (target - a) / (b - a);
            let mut state = state_at(i);
            let other_state = state_at(i + 1);
            for prop in Property::ALL {
                state.set(
                    prop,
                    state.get(prop) + frac * (other_state.get(prop) - state.get(prop)),
                );
            }
            state.set(other, target);
            return Some(state);
        }
    }
    None
}

impl FluidPropertyBackend for PrecomputedBackend {
    fn fluid(&self) -> &str {
        &self.fluid
    }

    fn backend_name(&self) -> &str {
        &self.backend_name
    }

    fn triple_pressure(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::PTrip)
    }
    fn triple_temperature(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::TTrip)
    }
    fn max_pressure(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::PMax)
    }
    fn max_temperature(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::TMax)
    }
    fn critical_pressure(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::PCrit)
    }
    fn critical_temperature(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::TCrit)
    }
    fn critical_density(&self) -> Result<f64> {
        self.trivial_from_limits_or_table(Trivial::RhoCrit)
    }

    fn update_pair(
        &self,
        first: (Property, f64),
        second: (Property, f64),
        _phase: PhaseSpec,
    ) -> Result<FullState> {
        // Normalise: extract Q if present.
        let extracted: Option<(f64, (Property, f64))> = if first.0 == Property::Quality {
            Some((first.1, second))
        } else if second.0 == Property::Quality {
            Some((second.1, first))
        } else {
            None
        };
        let (q, (other_prop, other_value)) = match extracted {
            Some(pair) => pair,
            None => {
                return Err(FluidError::Backend(format!(
                "precomputed backend cannot evaluate pair ({}, {}) — no single-phase grid stored",
                first.0.key(),
                second.0.key()
            )))
            }
        };
        if !(0.0..=1.0).contains(&q) {
            return Err(FluidError::Backend(format!(
                "precomputed backend: quality {q} outside [0, 1] for a two-phase update"
            )));
        }

        // Prefer the quality curve when it exists (exact Python data);
        // fall back to the saturation table.
        if let Some(state) = self.quality_curve_state(q, other_prop, other_value) {
            return Ok(state);
        }
        let table = self.parsed.saturation.as_ref().ok_or_else(|| {
            FluidError::Backend(
                "precomputed backend has neither a matching quality curve nor a saturation table"
                    .to_owned(),
            )
        })?;

        match other_prop {
            Property::Temperature => Ok(mixture(&table.state_at_temperature(other_value), q)),
            Property::Pressure => {
                let sat = table.state_at_pressure(other_value);
                Ok(mixture(&sat, q))
            }
            Property::SpecificVolume | Property::Enthalpy | Property::Entropy => {
                // Bisection over saturation temperature: mixture values
                // of vol/h/s are monotonic in T for fixed q here.
                let value_at = |t: f64| mixture(&table.state_at_temperature(t), q).get(other_prop);
                let (mut lo, mut hi) = (table.t_trip, table.t_crit);
                let (v_lo, v_hi) = (value_at(lo), value_at(hi));
                let increasing = v_hi >= v_lo;
                for _ in 0..100 {
                    let mid = 0.5 * (lo + hi);
                    let v_mid = value_at(mid);
                    let go_right = if increasing {
                        v_mid < other_value
                    } else {
                        v_mid > other_value
                    };
                    if go_right {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                let t = 0.5 * (lo + hi);
                let mut state = mixture(&table.state_at_temperature(t), q);
                state.set(other_prop, other_value);
                Ok(state)
            }
            Property::Quality => unreachable!("Q extracted above"),
        }
    }

    fn precomputed_isoline(&self, kind: IsolineKind, value_si: f64) -> Option<StateCurve> {
        let set = self.parsed.isolines.get(&kind)?;
        let tol = 1e-9 + 1e-6 * value_si.abs();
        set.curves
            .iter()
            .find(|c| (c.value_si - value_si).abs() <= tol)
            .map(|c| c.data.clone())
    }

    fn saturation_table(&self) -> Option<&SaturationTable> {
        self.parsed.saturation.as_ref()
    }

    fn stored_limits(&self) -> Option<FluidLimits> {
        self.parsed.limits
    }
}
