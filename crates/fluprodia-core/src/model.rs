//! Core data structures: full states, state curves, diagram data.
//!
//! All values stored here are in SI units (Pa, K, J/kg, J/kgK, m^3/kg, -),
//! exactly like the Python reference: conversion to display units happens
//! only at projection/label time via [`crate::units::UnitSystem`].

use std::collections::BTreeMap;

use crate::property::{IsolineKind, LineStyle, Property};
use crate::units::UnitSystem;

/// A complete thermodynamic state (all six properties, SI).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FullState {
    /// Pressure (Pa).
    pub p: f64,
    /// Temperature (K).
    pub temperature: f64,
    /// Specific enthalpy (J/kg).
    pub h: f64,
    /// Specific entropy (J/kgK).
    pub s: f64,
    /// Specific volume (m^3/kg).
    pub vol: f64,
    /// Vapour mass fraction (-). Single-phase states produced by
    /// CoolProp report `-1.0`; backends should do the same so that
    /// fixtures compare equal.
    pub q: f64,
}

impl FullState {
    /// NaN-filled state (used as the "flash failed" marker, like the
    /// `np.nan` placeholders of Python `_single_isoline`).
    pub fn nan() -> Self {
        FullState {
            p: f64::NAN,
            temperature: f64::NAN,
            h: f64::NAN,
            s: f64::NAN,
            vol: f64::NAN,
            q: f64::NAN,
        }
    }

    /// Value of one property.
    pub fn get(&self, property: Property) -> f64 {
        match property {
            Property::Pressure => self.p,
            Property::SpecificVolume => self.vol,
            Property::Temperature => self.temperature,
            Property::Enthalpy => self.h,
            Property::Entropy => self.s,
            Property::Quality => self.q,
        }
    }

    /// Set one property.
    pub fn set(&mut self, property: Property, value: f64) {
        match property {
            Property::Pressure => self.p = value,
            Property::SpecificVolume => self.vol = value,
            Property::Temperature => self.temperature = value,
            Property::Enthalpy => self.h = value,
            Property::Entropy => self.s = value,
            Property::Quality => self.q = value,
        }
    }

    /// True if every property is finite.
    pub fn is_finite(&self) -> bool {
        [self.p, self.temperature, self.h, self.s, self.vol, self.q]
            .iter()
            .all(|v| v.is_finite())
    }
}

/// A curve of states: one array per property, all of equal length.
/// This is the Rust analogue of the Python `datapoints` dict
/// (`{'h': [...], 'T': [...], 'vol': [...], 's': [...], 'p': [...], 'Q': [...]}`)
/// returned by `_single_isoline`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StateCurve {
    /// Pressure values (Pa).
    pub p: Vec<f64>,
    /// Temperature values (K).
    pub temperature: Vec<f64>,
    /// Specific enthalpy values (J/kg).
    pub h: Vec<f64>,
    /// Specific entropy values (J/kgK).
    pub s: Vec<f64>,
    /// Specific volume values (m^3/kg).
    pub vol: Vec<f64>,
    /// Quality values (-).
    pub q: Vec<f64>,
}

impl StateCurve {
    /// Number of points (length of the pressure array; all arrays have
    /// the same length by construction).
    pub fn len(&self) -> usize {
        self.p.len()
    }

    /// True if the curve has no points.
    pub fn is_empty(&self) -> bool {
        self.p.is_empty()
    }

    /// Values of one property.
    pub fn get(&self, property: Property) -> &[f64] {
        match property {
            Property::Pressure => &self.p,
            Property::SpecificVolume => &self.vol,
            Property::Temperature => &self.temperature,
            Property::Enthalpy => &self.h,
            Property::Entropy => &self.s,
            Property::Quality => &self.q,
        }
    }

    /// Mutable values of one property.
    pub fn get_mut(&mut self, property: Property) -> &mut Vec<f64> {
        match property {
            Property::Pressure => &mut self.p,
            Property::SpecificVolume => &mut self.vol,
            Property::Temperature => &mut self.temperature,
            Property::Enthalpy => &mut self.h,
            Property::Entropy => &mut self.s,
            Property::Quality => &mut self.q,
        }
    }

    /// Append a full state to the curve.
    pub fn push_state(&mut self, state: &FullState) {
        self.p.push(state.p);
        self.temperature.push(state.temperature);
        self.h.push(state.h);
        self.s.push(state.s);
        self.vol.push(state.vol);
        self.q.push(state.q);
    }

    /// Build a curve from per-property arrays (JSON import).
    /// All arrays must have the same length.
    pub fn from_arrays(arrays: BTreeMap<Property, Vec<f64>>) -> Self {
        let mut curve = StateCurve::default();
        for (prop, values) in arrays {
            *curve.get_mut(prop) = values;
        }
        curve
    }

    /// Keep only the points for which `keep[i]` is true, in every array.
    pub fn retain(&mut self, keep: &[bool]) {
        for prop in Property::ALL {
            let arr = self.get_mut(prop);
            let mut i = 0;
            arr.retain(|_| {
                let k = keep.get(i).copied().unwrap_or(false);
                i += 1;
                k
            });
        }
    }
}

/// One calculated isoline: its kind, its constant value (SI) and data.
#[derive(Debug, Clone, PartialEq)]
pub struct IsolineCurve {
    /// Zero-based index in the isoline set (Python dict key).
    pub index: usize,
    /// Kind of this isoline.
    pub kind: IsolineKind,
    /// Constant property value in SI units.
    pub value_si: f64,
    /// State data along the isoline (SI).
    pub data: StateCurve,
}

/// All isolines of one kind, with style and label positioning
/// (Python e.g. `diagram.pressure = {'isolines': …, 'isoline_data': …,
/// 'style': …, 'label_position': …}`).
#[derive(Debug, Clone, PartialEq)]
pub struct IsolineSet {
    /// Kind of these isolines.
    pub kind: IsolineKind,
    /// Line style (defaults from [`IsolineKind::default_style`]).
    pub style: LineStyle,
    /// Default fractional label position along each curve.
    pub label_position: f64,
    /// Curves in index order.
    pub curves: Vec<IsolineCurve>,
}

impl IsolineSet {
    /// New empty set with default style/label position for `kind`.
    pub fn new(kind: IsolineKind) -> Self {
        IsolineSet {
            kind,
            style: kind.default_style(),
            label_position: kind.default_label_position(),
            curves: Vec::new(),
        }
    }
}

/// Complete diagram dataset: everything needed to draw any of the five
/// diagram types without recalculating (Python: attributes of
/// `FluidPropertyDiagram` after `calc_isolines()`).
#[derive(Debug, Clone, PartialEq)]
pub struct DiagramData {
    /// Fluid name as in CoolProp (e.g. `"R290"`, `"water"`).
    pub fluid: String,
    /// Backend name (e.g. `"HEOS"`).
    pub backend: String,
    /// Active display units.
    pub units: UnitSystem,
    /// Isoline sets by kind (only kinds present in the spec are stored).
    pub isolines: BTreeMap<IsolineKind, IsolineSet>,
    /// Saturation dome, when available (see `crate::saturation`).
    pub saturation: Option<crate::saturation::SaturationCurve>,
}

impl DiagramData {
    /// New empty diagram data for a fluid/backend with SI units.
    pub fn new(fluid: impl Into<String>, backend: impl Into<String>) -> Self {
        DiagramData {
            fluid: fluid.into(),
            backend: backend.into(),
            units: UnitSystem::default(),
            isolines: BTreeMap::new(),
            saturation: None,
        }
    }

    /// Isoline set for a kind, if calculated.
    pub fn set(&self, kind: IsolineKind) -> Option<&IsolineSet> {
        self.isolines.get(&kind)
    }
}
