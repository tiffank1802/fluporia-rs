//! Saturation states and the saturation dome.
//!
//! Python `fluprodia` has no explicit saturation-curve object: the dome
//! emerges from the `Q = 0` / `Q = 1` isolines (and from the two-phase
//! segments of the `p`/`T` isolines). The Rust port exposes it directly
//! because renderers (and users) conventionally draw the dome as one
//! curve. Values come from the backend — never from invented formulas:
//! either a sampled table (`SaturationTable`, from CoolProp via the
//! fixture-generation script) or pair updates at `Q = 0`/`Q = 1`.

use crate::backend::{FluidLimits, FluidPropertyBackend, PhaseSpec};
use crate::error::{FluidError, Result};
use crate::model::{FullState, StateCurve};
use crate::property::Property;
use crate::ranges::linspace;

/// One saturated state pair at a given saturation temperature.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SaturationState {
    /// Saturation temperature (K).
    pub temperature: f64,
    /// Saturation pressure (Pa).
    pub pressure: f64,
    /// Saturated liquid specific enthalpy (J/kg).
    pub h_l: f64,
    /// Saturated vapour specific enthalpy (J/kg).
    pub h_v: f64,
    /// Saturated liquid specific entropy (J/kgK).
    pub s_l: f64,
    /// Saturated vapour specific entropy (J/kgK).
    pub s_v: f64,
    /// Saturated liquid specific volume (m^3/kg).
    pub v_l: f64,
    /// Saturated vapour specific volume (m^3/kg).
    pub v_v: f64,
}

impl SaturationState {
    /// Saturated liquid state as a [`FullState`] (`Q = 0`).
    pub fn liquid(&self) -> FullState {
        FullState {
            p: self.pressure,
            temperature: self.temperature,
            h: self.h_l,
            s: self.s_l,
            vol: self.v_l,
            q: 0.0,
        }
    }

    /// Saturated vapour state as a [`FullState`] (`Q = 1`).
    pub fn vapor(&self) -> FullState {
        FullState {
            p: self.pressure,
            temperature: self.temperature,
            h: self.h_v,
            s: self.s_v,
            vol: self.v_v,
            q: 1.0,
        }
    }
}

/// A sampled saturation table (monotonic in `T`, hence in `p`).
///
/// Interpolation is linear in `T` for `h`/`s`, and linear in `log`
/// space for `p`, `v_l`, `v_v` (these vary roughly exponentially along
/// the dome, so log-interpolation is markedly more accurate between
/// samples; at sample points both are exact).
#[derive(Debug, Clone, PartialEq)]
pub struct SaturationTable {
    /// Fluid name.
    pub fluid: String,
    /// Backend name.
    pub backend: String,
    /// Critical pressure (Pa).
    pub p_crit: f64,
    /// Critical temperature (K).
    pub t_crit: f64,
    /// Critical specific volume (m^3/kg).
    pub v_crit: f64,
    /// Triple-point pressure (Pa).
    pub p_trip: f64,
    /// Triple-point temperature (K).
    pub t_trip: f64,
    /// Sample temperatures (K), ascending.
    pub temperature: Vec<f64>,
    /// Sample pressures (Pa).
    pub pressure: Vec<f64>,
    /// Saturated liquid enthalpies (J/kg).
    pub h_l: Vec<f64>,
    /// Saturated vapour enthalpies (J/kg).
    pub h_v: Vec<f64>,
    /// Saturated liquid entropies (J/kgK).
    pub s_l: Vec<f64>,
    /// Saturated vapour entropies (J/kgK).
    pub s_v: Vec<f64>,
    /// Saturated liquid volumes (m^3/kg).
    pub v_l: Vec<f64>,
    /// Saturated vapour volumes (m^3/kg).
    pub v_v: Vec<f64>,
}

fn interp(x: f64, xs: &[f64], ys: &[f64], log_y: bool) -> f64 {
    if xs.len() != ys.len() || xs.is_empty() {
        return f64::NAN;
    }
    if x <= xs[0] {
        return ys[0];
    }
    if x >= xs[xs.len() - 1] {
        return ys[ys.len() - 1];
    }
    let idx = xs.partition_point(|v| *v < x);
    let (x0, x1) = (xs[idx - 1], xs[idx]);
    let (y0, y1) = (ys[idx - 1], ys[idx]);
    let frac = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.0 };
    if log_y && y0 > 0.0 && y1 > 0.0 {
        (y0.ln() + frac * (y1.ln() - y0.ln())).exp()
    } else {
        y0 + frac * (y1 - y0)
    }
}

impl SaturationTable {
    /// Number of samples.
    pub fn len(&self) -> usize {
        self.temperature.len()
    }

    /// True if the table has no samples.
    pub fn is_empty(&self) -> bool {
        self.temperature.is_empty()
    }

    /// Interpolated saturation state at temperature `t` (K).
    /// Outside the sampled range the nearest end values are clamped
    /// for pressure/volumes via endpoint handling in `interp`, and
    /// `h`/`s` extrapolate only through the end segments — callers
    /// should stay inside `[t_trip, t_crit]`.
    pub fn state_at_temperature(&self, t: f64) -> SaturationState {
        SaturationState {
            temperature: t,
            pressure: interp(t, &self.temperature, &self.pressure, true),
            h_l: interp(t, &self.temperature, &self.h_l, false),
            h_v: interp(t, &self.temperature, &self.h_v, false),
            s_l: interp(t, &self.temperature, &self.s_l, false),
            s_v: interp(t, &self.temperature, &self.s_v, false),
            v_l: interp(t, &self.temperature, &self.v_l, true),
            v_v: interp(t, &self.temperature, &self.v_v, true),
        }
    }

    /// Saturation temperature at pressure `p` (Pa), by inverting the
    /// (monotonic) pressure samples in log space.
    pub fn temperature_at_pressure(&self, p: f64) -> f64 {
        // pressure is monotonic in temperature; interpolate T vs log(p).
        let log_p: Vec<f64> = self.pressure.iter().map(|v| v.ln()).collect();
        interp(p.ln(), &log_p, &self.temperature, false)
    }

    /// Saturation state at pressure `p` (Pa).
    pub fn state_at_pressure(&self, p: f64) -> SaturationState {
        let t = self.temperature_at_pressure(p);
        let mut state = self.state_at_temperature(t);
        state.pressure = p;
        state
    }

    /// All sampled states, in temperature order.
    pub fn states(&self) -> Vec<SaturationState> {
        self.temperature
            .iter()
            .map(|t| self.state_at_temperature(*t))
            .collect()
    }
}

/// The saturation dome as two branches meeting at the critical point.
#[derive(Debug, Clone, PartialEq)]
pub struct SaturationCurve {
    /// Saturated-liquid branch, from low `T` up to the critical point.
    pub liquid: StateCurve,
    /// Saturated-vapour branch, from the critical point back down
    /// (stored in the same ascending-`T` order as `liquid`).
    pub vapor: StateCurve,
    /// Critical point (SI state; `q` is NaN as it is not a mixture).
    pub critical: FullState,
}

impl SaturationCurve {
    /// Dome as a single polyline in ascending order:
    /// liquid branch (low→critical) followed by vapour branch reversed
    /// (critical→low). Useful for plotting closed domes.
    pub fn dome(&self) -> StateCurve {
        let mut out = self.liquid.clone();
        for i in (0..self.vapor.len()).rev() {
            out.p.push(self.vapor.p[i]);
            out.temperature.push(self.vapor.temperature[i]);
            out.h.push(self.vapor.h[i]);
            out.s.push(self.vapor.s[i]);
            out.vol.push(self.vapor.vol[i]);
            out.q.push(self.vapor.q[i]);
        }
        out
    }
}

/// Saturation state at temperature `t` from a generic backend
/// (two pair updates at `Q=0` and `Q=1`). Precomputed tables answer
/// through the same code path because `PrecomputedBackend` implements
/// the `(T, Q)` pair by interpolation.
pub fn saturation_state_at_temperature<B: FluidPropertyBackend>(
    backend: &B,
    t: f64,
) -> Result<SaturationState> {
    if let Some(table) = backend.saturation_table() {
        return Ok(table.state_at_temperature(t));
    }
    let liq = backend.update_pair(
        (Property::Temperature, t),
        (Property::Quality, 0.0),
        PhaseSpec::TwoPhase,
    )?;
    let vap = backend.update_pair(
        (Property::Temperature, t),
        (Property::Quality, 1.0),
        PhaseSpec::TwoPhase,
    )?;
    Ok(SaturationState {
        temperature: t,
        pressure: liq.p,
        h_l: liq.h,
        h_v: vap.h,
        s_l: liq.s,
        s_v: vap.s,
        v_l: liq.vol,
        v_v: vap.vol,
    })
}

/// Saturation temperature at pressure `p` from a generic backend
/// (Python: `PropsSI("T", "P", p, "Q", 0, fluid)`).
pub fn saturation_temperature_at_pressure<B: FluidPropertyBackend>(
    backend: &B,
    p: f64,
) -> Result<f64> {
    if let Some(table) = backend.saturation_table() {
        return Ok(table.temperature_at_pressure(p));
    }
    let state = backend.update_pair(
        (Property::Pressure, p),
        (Property::Quality, 0.0),
        PhaseSpec::TwoPhase,
    )?;
    Ok(state.temperature)
}

/// Saturation pressure at temperature `t` from a generic backend
/// (Python: `PropsSI("P", "T", t, "Q", 1, fluid)`).
pub fn saturation_pressure_at_temperature<B: FluidPropertyBackend>(
    backend: &B,
    t: f64,
) -> Result<f64> {
    if let Some(table) = backend.saturation_table() {
        return Ok(table.state_at_temperature(t).pressure);
    }
    let state = backend.update_pair(
        (Property::Temperature, t),
        (Property::Quality, 1.0),
        PhaseSpec::TwoPhase,
    )?;
    Ok(state.p)
}

/// Saturation pressure at `(density, Q)` — used by the isochoric
/// iterator setup (Python:
/// `PropsSI("P", "D", 1/v, "Q", 0|1, fluid)`).
pub fn saturation_pressure_at_density_q<B: FluidPropertyBackend>(
    backend: &B,
    density: f64,
    q: f64,
) -> Result<f64> {
    // Specific volume is the pair property in the Rust port (the
    // backend stores vol, not density).
    let state = backend.update_pair(
        (Property::SpecificVolume, 1.0 / density),
        (Property::Quality, q),
        PhaseSpec::TwoPhase,
    )?;
    Ok(state.p)
}

/// Build the saturation dome at the given saturation temperatures (K).
pub fn saturation_curve_at<B: FluidPropertyBackend>(
    backend: &B,
    temperatures: &[f64],
) -> Result<SaturationCurve> {
    let p_crit = backend.critical_pressure()?;
    let t_crit = backend.critical_temperature()?;
    let v_crit = 1.0 / backend.critical_density()?;
    let mut liquid = StateCurve::default();
    let mut vapor = StateCurve::default();
    for &t in temperatures {
        let state = saturation_state_at_temperature(backend, t)?;
        liquid.push_state(&state.liquid());
        vapor.push_state(&state.vapor());
    }
    Ok(SaturationCurve {
        liquid,
        vapor,
        critical: FullState {
            p: p_crit,
            temperature: t_crit,
            h: f64::NAN,
            s: f64::NAN,
            vol: v_crit,
            q: f64::NAN,
        },
    })
}

/// Build the dome with `num_points` temperatures linearly spaced
/// between the triple point (offset by `+1 K`, as in Python's
/// `_setup_isoline_defaults` probes) and the critical temperature.
/// If the backend carries a sampled table and `num_points` matches
/// the table length, the table samples are used verbatim.
pub fn saturation_curve<B: FluidPropertyBackend>(
    backend: &B,
    limits: &FluidLimits,
    num_points: usize,
) -> Result<SaturationCurve> {
    if let Some(table) = backend.saturation_table() {
        if table.len() == num_points {
            let mut liquid = StateCurve::default();
            let mut vapor = StateCurve::default();
            for state in table.states() {
                liquid.push_state(&state.liquid());
                vapor.push_state(&state.vapor());
            }
            return Ok(SaturationCurve {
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
            });
        }
    }
    let start = limits.t_trip + 1.0;
    let temps = linspace(start, limits.t_crit, num_points.max(2), true);
    saturation_curve_at(backend, &temps)
}

/// Error helper for backends without a requested trivial quantity.
pub fn missing_trivial(what: &str) -> FluidError {
    FluidError::Backend(format!("backend does not provide {what}"))
}
