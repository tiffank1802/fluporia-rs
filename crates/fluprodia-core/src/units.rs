//! Unit handling — the Rust analogue of Python `fluprodia._units.Units`.
//!
//! Python delegates to `pint` and therefore accepts *any* dimensionally
//! compatible unit string. The Rust port must stay dependency-light and
//! WASM-friendly, so it supports an explicit table of the units used in
//! fluprodia examples/documentation (and commonly in TESPy models):
//!
//! - pressure: `Pa`, `kPa`, `MPa`, `GPa`, `bar`, `mbar`, `atm`, `psi`
//! - temperature: `K`, `°C`/`degC`, `°F`/`degF`, `°R`/`degR` (affine!)
//! - enthalpy: `J/kg`, `kJ/kg`, `MJ/kg`, `cal/kg`, `kcal/kg`
//! - entropy: `J/kgK`, `kJ/kgK`, `MJ/kgK`, `cal/kgK`, plus the `/K` spellings
//! - specific volume: `m^3/kg`, `m3/kg`, `m**3/kg`, `l/kg`/`L/kg`, `mL/kg`, `cm3/kg`
//! - quality: `-`, `1`, `%`/`percent`
//!
//! Anything else yields [`FluidError::UnknownUnit`]; a known unit of a
//! different property yields [`FluidError::InvalidUnit`] — matching the
//! two failure modes of `Units.set_defaults` in Python.
//!
//! The exact factors are the pint definitions: 1 bar = 1e5 Pa,
//! 1 atm = 101325 Pa, 1 psi = 6894.757293168361 Pa (exact by definition
//! via the pound-force), 1 cal = 4.184 J (thermochemical calorie, pint's
//! default), 1 l = 1e-3 m^3. Temperature offsets: °C = K - 273.15,
//! °F = (°C)*9/5 + 32.

use std::collections::BTreeMap;

use crate::error::{FluidError, Result};
use crate::property::Property;

/// Conversion rule between a display unit and SI.
#[derive(Debug, Clone, Copy)]
enum Rule {
    /// `si = value * factor`, `value = si / factor`.
    Scale(f64),
    /// Affine rule used for temperatures: `si = value * scale + offset`.
    Affine { scale: f64, offset: f64 },
}

/// Look up `unit` (already trimmed) for `property`.
///
/// Returns `Ok(Some(rule))` if supported for this property,
/// `Ok(None)` if the string is not a known unit of *any* property, and
/// `Err(())` if it is a known unit of a different property.
fn lookup(property: Property, unit: &str) -> std::result::Result<Option<Rule>, ()> {
    // Temperature spellings are checked before scale factors because
    // "K" would otherwise be ambiguous in composite strings.
    let table: &[(Property, &[(&str, Rule)])] = &[
        (
            Property::Pressure,
            &[
                ("Pa", Rule::Scale(1.0)),
                ("pascal", Rule::Scale(1.0)),
                ("kPa", Rule::Scale(1e3)),
                ("MPa", Rule::Scale(1e6)),
                ("GPa", Rule::Scale(1e9)),
                ("bar", Rule::Scale(1e5)),
                ("mbar", Rule::Scale(1e2)),
                ("atm", Rule::Scale(101_325.0)),
                ("psi", Rule::Scale(6_894.757_293_168_361)),
            ],
        ),
        (
            Property::Temperature,
            &[
                (
                    "K",
                    Rule::Affine {
                        scale: 1.0,
                        offset: 0.0,
                    },
                ),
                (
                    "kelvin",
                    Rule::Affine {
                        scale: 1.0,
                        offset: 0.0,
                    },
                ),
                (
                    "°C",
                    Rule::Affine {
                        scale: 1.0,
                        offset: 273.15,
                    },
                ),
                (
                    "degC",
                    Rule::Affine {
                        scale: 1.0,
                        offset: 273.15,
                    },
                ),
                (
                    "celsius",
                    Rule::Affine {
                        scale: 1.0,
                        offset: 273.15,
                    },
                ),
                (
                    "°F",
                    Rule::Affine {
                        scale: 5.0 / 9.0,
                        offset: 273.15 - 32.0 * 5.0 / 9.0,
                    },
                ),
                (
                    "degF",
                    Rule::Affine {
                        scale: 5.0 / 9.0,
                        offset: 273.15 - 32.0 * 5.0 / 9.0,
                    },
                ),
                (
                    "fahrenheit",
                    Rule::Affine {
                        scale: 5.0 / 9.0,
                        offset: 273.15 - 32.0 * 5.0 / 9.0,
                    },
                ),
                (
                    "°R",
                    Rule::Affine {
                        scale: 5.0 / 9.0,
                        offset: 0.0,
                    },
                ),
                (
                    "degR",
                    Rule::Affine {
                        scale: 5.0 / 9.0,
                        offset: 0.0,
                    },
                ),
            ],
        ),
        (
            Property::Enthalpy,
            &[
                ("J/kg", Rule::Scale(1.0)),
                ("kJ/kg", Rule::Scale(1e3)),
                ("MJ/kg", Rule::Scale(1e6)),
                ("cal/kg", Rule::Scale(4.184)),
                ("kcal/kg", Rule::Scale(4_184.0)),
            ],
        ),
        (
            Property::Entropy,
            &[
                ("J/kgK", Rule::Scale(1.0)),
                ("J/kg/K", Rule::Scale(1.0)),
                ("J/(kg*K)", Rule::Scale(1.0)),
                ("kJ/kgK", Rule::Scale(1e3)),
                ("kJ/kg/K", Rule::Scale(1e3)),
                ("MJ/kgK", Rule::Scale(1e6)),
                ("cal/kgK", Rule::Scale(4.184)),
                ("cal/kg/K", Rule::Scale(4.184)),
                ("kcal/kgK", Rule::Scale(4_184.0)),
            ],
        ),
        (
            Property::SpecificVolume,
            &[
                ("m^3/kg", Rule::Scale(1.0)),
                ("m3/kg", Rule::Scale(1.0)),
                ("m**3/kg", Rule::Scale(1.0)),
                ("l/kg", Rule::Scale(1e-3)),
                ("L/kg", Rule::Scale(1e-3)),
                ("mL/kg", Rule::Scale(1e-6)),
                ("ml/kg", Rule::Scale(1e-6)),
                ("cm3/kg", Rule::Scale(1e-6)),
                ("cm^3/kg", Rule::Scale(1e-6)),
            ],
        ),
        (
            Property::Quality,
            &[
                ("-", Rule::Scale(1.0)),
                ("1", Rule::Scale(1.0)),
                ("%", Rule::Scale(0.01)),
                ("percent", Rule::Scale(0.01)),
            ],
        ),
    ];

    let mut known_elsewhere = false;
    for (prop, entries) in table {
        for (name, rule) in *entries {
            if *name == unit {
                if *prop == property {
                    return Ok(Some(*rule));
                }
                known_elsewhere = true;
            }
        }
    }
    if known_elsewhere {
        Err(())
    } else {
        Ok(None)
    }
}

fn rule_for(property: Property, unit: &str) -> Result<Rule> {
    match lookup(property, unit.trim()) {
        Ok(Some(rule)) => Ok(rule),
        Ok(None) => Err(FluidError::UnknownUnit(unit.to_owned())),
        Err(()) => Err(FluidError::InvalidUnit {
            property: property.key().to_owned(),
            unit: unit.to_owned(),
        }),
    }
}

/// SI unit string for a property (Python `SI_UNITS`).
pub fn si_unit(property: Property) -> &'static str {
    match property {
        Property::Pressure => "Pa",
        Property::Temperature => "K",
        Property::Enthalpy => "J/kg",
        Property::Entropy => "J/kgK",
        Property::SpecificVolume => "m^3/kg",
        Property::Quality => "-",
    }
}

/// The active display unit of every property.
///
/// Defaults are exactly the Python defaults (SI):
/// `p=Pa, T=K, s=J/kgK, h=J/kg, vol=m^3/kg, Q=-`.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitSystem {
    units: BTreeMap<Property, String>,
}

impl Default for UnitSystem {
    fn default() -> Self {
        let mut units = BTreeMap::new();
        for prop in Property::ALL {
            units.insert(prop, si_unit(prop).to_owned());
        }
        UnitSystem { units }
    }
}

impl UnitSystem {
    /// Active unit string for `property` (as provided by the user,
    /// used verbatim in axis/isoline labels like Python).
    pub fn unit(&self, property: Property) -> &str {
        self.units
            .get(&property)
            .map(String::as_str)
            .unwrap_or_else(|| si_unit(property))
    }

    /// Set the display unit for one property, validating compatibility.
    ///
    /// Mirrors one entry of Python `Units.set_defaults`.
    pub fn set(&mut self, property: Property, unit: &str) -> Result<&mut Self> {
        rule_for(property, unit)?;
        self.units.insert(property, unit.trim().to_owned());
        Ok(self)
    }

    /// Apply a batch of `(key, unit)` pairs given with short keys,
    /// long names or tespy-style keys (`pressure`, `specific_volume`,
    /// `vapor_mass_fraction`, …).
    ///
    /// Python silently skips keys without a fluprodia equivalent so a
    /// TESPy `Units.default` dict can be passed directly; this method
    /// does the same and returns the list of skipped keys.
    /// The deprecated keys `v` and `volume`-as-specific-volume are handled
    /// by [`Property::from_any_key`] only for `v`; note Python's
    /// `set_unit_system(units_obj)` explicitly *ignores* TESPy's absolute
    /// `volume` — callers passing a TESPy dict should filter that key out
    /// first (see `apply_tespy_map`).
    pub fn apply_map<I, K, V>(&mut self, pairs: I) -> Result<Vec<String>>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut skipped = Vec::new();
        for (key, value) in pairs {
            let (key, value) = (key.as_ref(), value.as_ref());
            match Property::from_any_key(key) {
                Some(prop) => {
                    self.set(prop, value)?;
                }
                None => skipped.push(key.to_owned()),
            }
        }
        Ok(skipped)
    }

    /// Apply a TESPy-style unit dict: like [`UnitSystem::apply_map`] but
    /// TESPy's absolute `volume` key is skipped (Python compatibility:
    /// `set_unit_system(units)` filters `key != 'volume'`).
    pub fn apply_tespy_map<I, K, V>(&mut self, pairs: I) -> Result<Vec<String>>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let filtered: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|(k, _)| k.as_ref() != "volume")
            .map(|(k, v)| (k.as_ref().to_owned(), v.as_ref().to_owned()))
            .collect();
        self.apply_map(filtered)
    }

    fn active_rule(&self, property: Property) -> Rule {
        // The stored unit was validated by `set`, and defaults are SI,
        // so this lookup cannot fail in practice; fall back to SI scale 1.
        rule_for(property, self.unit(property)).unwrap_or(Rule::Scale(1.0))
    }

    /// Convert `value` from the active display unit to SI.
    /// (Python `Units.to_SI` / `FluidPropertyDiagram.convert_to_SI`.)
    pub fn to_si(&self, value: f64, property: Property) -> f64 {
        match self.active_rule(property) {
            Rule::Scale(factor) => value * factor,
            Rule::Affine { scale, offset } => value * scale + offset,
        }
    }

    /// Convert `value` from SI to the active display unit.
    /// (Python `Units.from_SI` / `convert_from_SI`.)
    pub fn from_si(&self, value: f64, property: Property) -> f64 {
        match self.active_rule(property) {
            Rule::Scale(factor) => value / factor,
            Rule::Affine { scale, offset } => (value - offset) / scale,
        }
    }

    /// Vectorised [`UnitSystem::to_si`].
    pub fn to_si_slice(&self, values: &[f64], property: Property) -> Vec<f64> {
        values.iter().map(|v| self.to_si(*v, property)).collect()
    }

    /// Vectorised [`UnitSystem::from_si`].
    pub fn from_si_slice(&self, values: &[f64], property: Property) -> Vec<f64> {
        values.iter().map(|v| self.from_si(*v, property)).collect()
    }

    /// Serialise to the plain dict form of Python `Units._serialize` /
    /// `Units.default`: short keys mapped to unit strings.
    pub fn to_map(&self) -> BTreeMap<String, String> {
        Property::ALL
            .iter()
            .map(|p| (p.key().to_owned(), self.unit(*p).to_owned()))
            .collect()
    }

    /// Restore from a serialised dict (Python `Units.from_json`).
    /// Unknown keys are skipped, like `apply_map`.
    pub fn from_map(map: &BTreeMap<String, String>) -> Result<Self> {
        let mut units = UnitSystem::default();
        units.apply_map(map.iter().map(|(k, v)| (k.clone(), v.clone())))?;
        Ok(units)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn si_defaults_match_python() {
        let u = UnitSystem::default();
        assert_eq!(u.unit(Property::Pressure), "Pa");
        assert_eq!(u.unit(Property::Temperature), "K");
        assert_eq!(u.unit(Property::Entropy), "J/kgK");
        assert_eq!(u.unit(Property::Enthalpy), "J/kg");
        assert_eq!(u.unit(Property::SpecificVolume), "m^3/kg");
        assert_eq!(u.unit(Property::Quality), "-");
    }

    #[test]
    fn temperature_celsius_roundtrip() {
        // Python doctest: round(u.to_SI(100.0,'T'),2)==373.15 with °C.
        let mut u = UnitSystem::default();
        u.set(Property::Temperature, "°C").unwrap();
        assert!((u.to_si(100.0, Property::Temperature) - 373.15).abs() < 1e-9);
        assert!((u.from_si(373.15, Property::Temperature) - 100.0).abs() < 1e-9);
        assert!((u.to_si(0.0, Property::Temperature) - 273.15).abs() < 1e-9);
    }

    #[test]
    fn pressure_bar_and_mpa() {
        let mut u = UnitSystem::default();
        u.set(Property::Pressure, "bar").unwrap();
        assert!((u.to_si(1.0, Property::Pressure) - 1e5).abs() < 1e-9);
        u.set(Property::Pressure, "MPa").unwrap();
        assert!((u.to_si(1.0, Property::Pressure) - 1e6).abs() < 1e-9);
    }

    #[test]
    fn incompatible_unit_is_rejected() {
        // Python test: set_unit_system(p='K') raises "not compatible".
        let mut u = UnitSystem::default();
        match u.set(Property::Pressure, "K") {
            Err(FluidError::InvalidUnit { property, unit }) => {
                assert_eq!(property, "p");
                assert_eq!(unit, "K");
            }
            other => panic!("expected InvalidUnit, got {other:?}"),
        }
        match u.set(Property::Pressure, "furlong/fortnight") {
            Err(FluidError::UnknownUnit(_)) => {}
            other => panic!("expected UnknownUnit, got {other:?}"),
        }
    }

    #[test]
    fn long_keys_and_unknown_keys_skipped() {
        let mut u = UnitSystem::default();
        let skipped = u
            .apply_map([
                ("pressure", "bar"),
                ("temperature", "°C"),
                ("mass_flow", "kg/s"),
                ("power", "W"),
            ])
            .unwrap();
        assert_eq!(skipped, vec!["mass_flow".to_string(), "power".to_string()]);
        assert_eq!(u.unit(Property::Pressure), "bar");
        assert_eq!(u.unit(Property::Temperature), "°C");
    }

    #[test]
    fn quality_percent() {
        let mut u = UnitSystem::default();
        u.set(Property::Quality, "%").unwrap();
        assert!((u.to_si(50.0, Property::Quality) - 0.5).abs() < 1e-12);
        assert!((u.from_si(0.5, Property::Quality) - 50.0).abs() < 1e-9);
    }
}
