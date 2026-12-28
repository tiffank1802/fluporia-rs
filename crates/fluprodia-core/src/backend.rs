//! The thermodynamic backend trait.
//!
//! Python `fluprodia` is hard-wired to CoolProp (`AbstractState`).
//! The Rust port isolates *all* thermodynamics behind
//! [`FluidPropertyBackend`] so that:
//!
//! - the core stays pure Rust / WASM-ready (no CoolProp, no PyO3, no FFI),
//! - a future pure-Rust EOS (e.g. IAPWS for water) can be dropped in
//!   behind the optional `pure-rust-backend` feature,
//! - tests run against precomputed JSON (`PrecomputedBackend`) or a
//!   small analytic mock instead of a native solver.
//!
//! A backend must be able to evaluate a *pair* of properties — that is
//! all the isoline machinery ever asks for (Python `_update_state`).

use crate::error::{FluidError, Result};
use crate::model::{FullState, StateCurve};
use crate::property::{IsolineKind, Property};
use crate::saturation::SaturationTable;

/// Phase hint for a pair update.
///
/// Python calls `state.specify_phase(...)` before each iterator segment:
/// `iphase_twophase` when the iterator property or the isoline property
/// is `Q`, otherwise the phase is unspecified (single-phase flash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseSpec {
    /// No phase restriction (Python default single-phase flash).
    Unspecified,
    /// Liquid only (used for the `v_min` probe in limits derivation).
    Liquid,
    /// Vapour only.
    Vapor,
    /// Two-phase mixture; the state is a saturated mixture, normally
    /// with `Q` given as one of the pair.
    TwoPhase,
}

/// Fluid limit quantities derived in Python `_setup_isoline_defaults`
/// (and mutated by `set_isolines_subcritical`). All SI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FluidLimits {
    /// Triple-point pressure (Pa).
    pub p_trip: f64,
    /// Minimum pressure of the isoline machinery (Pa).
    pub p_min: f64,
    /// Maximum pressure (Pa).
    pub p_max: f64,
    /// Triple-point temperature (K).
    pub t_trip: f64,
    /// Minimum temperature (K).
    pub t_min: f64,
    /// Maximum temperature (K).
    pub t_max: f64,
    /// Critical pressure (Pa).
    pub p_crit: f64,
    /// Critical temperature (K).
    pub t_crit: f64,
    /// Critical specific volume (m^3/kg).
    pub v_crit: f64,
    /// Specific volume at `PQ = ((p_crit+p_min)/2, 1)` (m^3/kg).
    /// Used as the split point of the h/vol geomspaces.
    pub v_intermediate: f64,
    /// Minimum specific volume of the machinery (m^3/kg).
    pub v_min: f64,
    /// Maximum specific volume (m^3/kg).
    pub v_max: f64,
    /// Minimum specific entropy (J/kgK).
    pub s_min: f64,
    /// Maximum specific entropy (J/kgK).
    pub s_max: f64,
    /// Minimum specific enthalpy (J/kg).
    pub h_min: f64,
    /// Maximum specific enthalpy (J/kg).
    pub h_max: f64,
}

/// Anything that can evaluate fluid states — CoolProp in Python,
/// precomputed tables or a pure-Rust EOS in Rust.
pub trait FluidPropertyBackend {
    /// Fluid name (CoolProp alias, e.g. `"R290"`, `"water"`).
    fn fluid(&self) -> &str;

    /// Backend name (`"HEOS"` by default in Python).
    fn backend_name(&self) -> &str {
        "HEOS"
    }

    /// Trivial (constant) quantities, Python
    /// `state.trivial_keyed_output(...)`. Implementations return
    /// [`FluidError::Backend`] when a quantity is unavailable.
    fn triple_pressure(&self) -> Result<f64>;
    /// Triple-point pressure (Pa).
    fn triple_temperature(&self) -> Result<f64>;
    /// Maximum pressure of the EOS model (Pa).
    fn max_pressure(&self) -> Result<f64>;
    /// Maximum temperature of the EOS model (K).
    fn max_temperature(&self) -> Result<f64>;
    /// Critical pressure (Pa).
    fn critical_pressure(&self) -> Result<f64>;
    /// Critical temperature (K).
    fn critical_temperature(&self) -> Result<f64>;
    /// Critical mass density (kg/m^3); `v_crit = 1 / rho_crit`.
    fn critical_density(&self) -> Result<f64>;

    /// Evaluate a full state from a pair of properties (SI in/out).
    ///
    /// `phase` mirrors Python `specify_phase` calls. On failure the
    /// isoline machinery records NaNs for that point (Python behaviour),
    /// so implementations should err rather than guess.
    fn update_pair(
        &self,
        first: (Property, f64),
        second: (Property, f64),
        phase: PhaseSpec,
    ) -> Result<FullState>;

    /// Whether the fluid has a melting (solid) line — Python
    /// `state.has_melting_line()`, used to clamp subcritical ranges.
    fn has_melting_line(&self) -> bool {
        false
    }

    /// Melting temperature at `pressure_pa` (K), if applicable.
    fn melting_temperature(&self, _pressure_pa: f64) -> Result<f64> {
        Err(FluidError::Backend(
            "backend does not provide a melting line".to_owned(),
        ))
    }

    /// Precomputed isoline data for `(kind, value_si)`, if this backend
    /// carries it (see `PrecomputedBackend`). The diagram builder uses
    /// this *instead of* the generic iterator machinery, which is what
    /// makes exact parity with Python-generated JSON possible.
    fn precomputed_isoline(&self, _kind: IsolineKind, _value_si: f64) -> Option<StateCurve> {
        None
    }

    /// Precomputed saturation table, if available.
    fn saturation_table(&self) -> Option<&SaturationTable> {
        None
    }

    /// Fully derived limits, if the backend stores them as Python's
    /// `_setup_isoline_defaults` computes them (precomputed JSON cannot
    /// recompute every probe state, so fixtures embed the values).
    fn stored_limits(&self) -> Option<FluidLimits> {
        None
    }
}

/// Derive [`FluidLimits`] exactly as Python `_setup_isoline_defaults`:
///
/// ```text
/// p_trip / T_trip / p_max / T_max / p_crit / T_crit / v_crit   (trivial)
/// v_intermediate = v at P=(p_crit+p_min)/2, Q=1
/// (v_max, s_max, h_max) at P=p_min, T=T_max
/// (s_min, h_min)       at Q=0,      T=T_trip+1
/// v_min                at P=p_crit (liquid, *0.999 retry), T=T_trip+1
/// ```
///
/// If the backend provides [`FluidPropertyBackend::stored_limits`],
/// those are returned directly.
pub fn compute_limits<B: FluidPropertyBackend>(backend: &B) -> Result<FluidLimits> {
    if let Some(limits) = backend.stored_limits() {
        return Ok(limits);
    }
    let p_trip = backend.triple_pressure()?;
    let p_min = p_trip;
    let p_max = backend.max_pressure()?;
    let t_trip = backend.triple_temperature()?;
    let t_min = t_trip;
    let t_max = backend.max_temperature()?;
    let p_crit = backend.critical_pressure()?;
    let t_crit = backend.critical_temperature()?;
    let rho_crit = backend.critical_density()?;
    let v_crit = 1.0 / rho_crit;

    let mid = backend.update_pair(
        (Property::Pressure, (p_crit + p_min) / 2.0),
        (Property::Quality, 1.0),
        PhaseSpec::TwoPhase,
    )?;
    let v_intermediate = mid.vol;

    let hot = backend.update_pair(
        (Property::Pressure, p_min),
        (Property::Temperature, t_max),
        PhaseSpec::Unspecified,
    )?;
    let v_max = hot.vol;
    let s_max = hot.s;
    let h_max = hot.h;

    let cold = backend.update_pair(
        (Property::Quality, 0.0),
        (Property::Temperature, t_min + 1.0),
        PhaseSpec::TwoPhase,
    )?;
    let s_min = cold.s;
    let h_min = cold.h;

    // Liquid-phase probe with the Python *0.999 retry loop. Python loops
    // forever if the state never converges; we cap the iterations and
    // report a backend error instead (documented divergence).
    let mut p = p_crit;
    let mut v_min = None;
    for _ in 0..100_000 {
        match backend.update_pair(
            (Property::Pressure, p),
            (Property::Temperature, t_min + 1.0),
            PhaseSpec::Liquid,
        ) {
            Ok(state) => {
                v_min = Some(state.vol);
                break;
            }
            Err(_) => p *= 0.999,
        }
    }
    let v_min = v_min.ok_or_else(|| {
        FluidError::Backend(
            "liquid PT probe for v_min did not converge after 100000 retries".to_owned(),
        )
    })?;

    Ok(FluidLimits {
        p_trip,
        p_min,
        p_max,
        t_trip,
        t_min,
        t_max,
        p_crit,
        t_crit,
        v_crit,
        v_intermediate,
        v_min,
        v_max,
        s_min,
        s_max,
        h_min,
        h_max,
    })
}
