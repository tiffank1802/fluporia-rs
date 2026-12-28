//! Fluid properties, isoline kinds and diagram types.
//!
//! Keys and names mirror the Python reference exactly:
//! internal short keys are `p`, `vol`, `T`, `h`, `s`, `Q`
//! (`FluidPropertyDiagram.properties`), long names are `pressure`,
//! `volume`, `temperature`, `enthalpy`, `entropy`, `quality`.

use crate::error::{FluidError, Result};

/// A thermodynamic property of a state, in SI units everywhere in the core.
///
/// SI references (Python `SI_UNITS`): pressure Pa, temperature K,
/// specific enthalpy J/kg, specific entropy J/kgK, specific volume
/// m^3/kg, quality `-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Property {
    /// Pressure `p` (Pa).
    Pressure,
    /// Specific volume `vol` (m^3/kg). Python key is `vol`
    /// (the legacy key `v` is still accepted on input).
    SpecificVolume,
    /// Temperature `T` (K).
    Temperature,
    /// Specific enthalpy `h` (J/kg).
    Enthalpy,
    /// Specific entropy `s` (J/kgK).
    Entropy,
    /// Vapour mass fraction / quality `Q` (-).
    Quality,
}

impl Property {
    /// All properties, in the iteration order of the Python
    /// `properties` dict: `p, vol, T, h, s, Q`.
    pub const ALL: [Property; 6] = [
        Property::Pressure,
        Property::SpecificVolume,
        Property::Temperature,
        Property::Enthalpy,
        Property::Entropy,
        Property::Quality,
    ];

    /// Short internal key used everywhere in Python (`p`, `vol`, …).
    pub fn key(&self) -> &'static str {
        match self {
            Property::Pressure => "p",
            Property::SpecificVolume => "vol",
            Property::Temperature => "T",
            Property::Enthalpy => "h",
            Property::Entropy => "s",
            Property::Quality => "Q",
        }
    }

    /// Long property name used as datastructure / JSON key in Python
    /// (`pressure`, `volume`, `temperature`, `enthalpy`, `entropy`,
    /// `quality`).
    pub fn long_name(&self) -> &'static str {
        match self {
            Property::Pressure => "pressure",
            Property::SpecificVolume => "volume",
            Property::Temperature => "temperature",
            Property::Enthalpy => "enthalpy",
            Property::Entropy => "entropy",
            Property::Quality => "quality",
        }
    }

    /// Parse a short key. The deprecated Python key `v` is accepted as an
    /// alias for `vol` (Python emits a `FutureWarning`; Rust simply maps it).
    pub fn from_key(key: &str) -> Result<Self> {
        Ok(match key {
            "p" => Property::Pressure,
            "vol" | "v" => Property::SpecificVolume,
            "T" => Property::Temperature,
            "h" => Property::Enthalpy,
            "s" => Property::Entropy,
            "Q" => Property::Quality,
            _ => return Err(FluidError::UnknownProperty(key.to_owned())),
        })
    }

    /// Parse a long Python name (`pressure`, `volume`, …).
    /// `specific_volume` (the unit-system long key) is accepted too.
    pub fn from_long_name(name: &str) -> Result<Self> {
        Ok(match name {
            "pressure" => Property::Pressure,
            "volume" | "specific_volume" => Property::SpecificVolume,
            "temperature" => Property::Temperature,
            "enthalpy" => Property::Enthalpy,
            "entropy" => Property::Entropy,
            "quality" | "vapor_mass_fraction" => Property::Quality,
            _ => return Err(FluidError::UnknownProperty(name.to_owned())),
        })
    }

    /// Parse either a short key, a long name, or a tespy-style unit key
    /// (`specific_volume`, `vapor_mass_fraction`, …). Returns `None` for
    /// keys that have no fluprodia equivalent — mirroring Python's
    /// `Units.set_defaults`, which silently skips unknown keys.
    pub fn from_any_key(key: &str) -> Option<Self> {
        Self::from_key(key)
            .ok()
            .or_else(|| Self::from_long_name(key).ok())
    }
}

/// The kind of an isoline: a curve of constant [`Property`].
///
/// This is a distinct type from [`Property`] because the Python API treats
/// "which property defines a line" separately from "which properties a
/// state carries", and because each kind carries its own default style and
/// label position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IsolineKind {
    /// Constant pressure.
    Pressure,
    /// Constant specific volume.
    Volume,
    /// Constant temperature.
    Temperature,
    /// Constant enthalpy.
    Enthalpy,
    /// Constant entropy.
    Entropy,
    /// Constant quality.
    Quality,
}

impl IsolineKind {
    /// All kinds, in Python `properties` dict order.
    pub const ALL: [IsolineKind; 6] = [
        IsolineKind::Pressure,
        IsolineKind::Volume,
        IsolineKind::Temperature,
        IsolineKind::Enthalpy,
        IsolineKind::Entropy,
        IsolineKind::Quality,
    ];

    /// The property held constant along this isoline.
    pub fn property(&self) -> Property {
        match self {
            IsolineKind::Pressure => Property::Pressure,
            IsolineKind::Volume => Property::SpecificVolume,
            IsolineKind::Temperature => Property::Temperature,
            IsolineKind::Enthalpy => Property::Enthalpy,
            IsolineKind::Entropy => Property::Entropy,
            IsolineKind::Quality => Property::Quality,
        }
    }

    /// Inverse of [`IsolineKind::property`].
    pub fn from_property(property: Property) -> Self {
        match property {
            Property::Pressure => IsolineKind::Pressure,
            Property::SpecificVolume => IsolineKind::Volume,
            Property::Temperature => IsolineKind::Temperature,
            Property::Enthalpy => IsolineKind::Enthalpy,
            Property::Entropy => IsolineKind::Entropy,
            Property::Quality => IsolineKind::Quality,
        }
    }

    /// Short key (`p`, `vol`, `T`, `h`, `s`, `Q`).
    pub fn key(&self) -> &'static str {
        self.property().key()
    }

    /// Long name (`pressure`, `volume`, …).
    pub fn long_name(&self) -> &'static str {
        self.property().long_name()
    }

    /// Default matplotlib-style line style, exactly as in Python
    /// `_setup_default_line_layout`.
    pub fn default_style(&self) -> LineStyle {
        // (linestyle, color, linewidth) from _setup_default_line_layout.
        let (linestyle, color, linewidth) = match self {
            IsolineKind::Pressure => ("-.", "#363636", 0.5),
            IsolineKind::Volume => ("dotted", "#363636", 0.5),
            IsolineKind::Quality => ("-", "#363636", 0.5),
            IsolineKind::Entropy => ("solid", "#d1d1d1", 0.5),
            IsolineKind::Enthalpy => ("--", "#363636", 0.5),
            IsolineKind::Temperature => ("--", "#363636", 0.5),
        };
        LineStyle {
            linestyle: linestyle.to_owned(),
            color: color.to_owned(),
            linewidth,
        }
    }

    /// Default label position (fraction along the curve), exactly as in
    /// Python `_setup_default_label_positioning`.
    pub fn default_label_position(&self) -> f64 {
        match self {
            IsolineKind::Pressure => 0.85,
            IsolineKind::Volume => 0.7,
            IsolineKind::Quality => 0.225,
            IsolineKind::Entropy => 0.95,
            IsolineKind::Enthalpy => 0.85,
            IsolineKind::Temperature => 0.95,
        }
    }
}

/// Matplotlib-style line style (`linestyle`, `color`, `linewidth`).
/// `linestyle` keeps the Python/matplotlib strings (`"-"`, `"--"`,
/// `"-."`, `":"`, `"dotted"`, `"solid"`, …); renderers map them.
#[derive(Debug, Clone, PartialEq)]
pub struct LineStyle {
    /// Matplotlib linestyle string.
    pub linestyle: String,
    /// CSS/matplotlib colour string, e.g. `"#363636"`.
    pub color: String,
    /// Line width in points.
    pub linewidth: f64,
}

/// Axis scaling of a diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisScale {
    /// Linear scale.
    Linear,
    /// Base-10 logarithmic scale.
    Log,
}

/// A supported diagram type. Names, axis properties and scales mirror
/// Python `FluidPropertyDiagram.supported_diagrams` exactly:
///
/// | name     | x        | y        | x scale | y scale |
/// |----------|----------|----------|---------|---------|
/// | `Ts`     | `s`      | `T`      | linear  | linear  |
/// | `hs`     | `s`      | `h`      | linear  | linear  |
/// | `logph`  | `h`      | `p`      | linear  | log     |
/// | `Th`     | `h`      | `T`      | linear  | linear  |
/// | `plogv`  | `vol`    | `p`      | log     | linear  |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagramType {
    /// Temperature over entropy (`Ts`).
    Ts,
    /// Enthalpy over entropy (`hs`).
    Hs,
    /// log(pressure) over enthalpy (`logph`).
    LogPh,
    /// Temperature over enthalpy (`Th`).
    Th,
    /// Pressure over log(specific volume) (`plogv`).
    PlogV,
}

impl DiagramType {
    /// All diagram types, in Python `supported_diagrams` insertion order.
    pub const ALL: [DiagramType; 5] = [
        DiagramType::Ts,
        DiagramType::Hs,
        DiagramType::LogPh,
        DiagramType::Th,
        DiagramType::PlogV,
    ];

    /// Python diagram-type name (`"Ts"`, `"hs"`, `"logph"`, `"Th"`, `"plogv"`).
    pub fn name(&self) -> &'static str {
        match self {
            DiagramType::Ts => "Ts",
            DiagramType::Hs => "hs",
            DiagramType::LogPh => "logph",
            DiagramType::Th => "Th",
            DiagramType::PlogV => "plogv",
        }
    }

    /// Parse a Python diagram-type name. Unknown names are an error with
    /// the same wording as Python `_check_diagram_types`
    /// (surfaced through [`FluidError::UnknownDiagramType`]).
    pub fn from_name(name: &str) -> Result<Self> {
        Ok(match name {
            "Ts" => DiagramType::Ts,
            "hs" => DiagramType::Hs,
            "logph" => DiagramType::LogPh,
            "Th" => DiagramType::Th,
            "plogv" => DiagramType::PlogV,
            _ => return Err(FluidError::UnknownDiagramType(name.to_owned())),
        })
    }

    /// Property plotted on the x axis.
    pub fn x_property(&self) -> Property {
        match self {
            DiagramType::Ts | DiagramType::Hs => Property::Entropy,
            DiagramType::LogPh | DiagramType::Th => Property::Enthalpy,
            DiagramType::PlogV => Property::SpecificVolume,
        }
    }

    /// Property plotted on the y axis.
    pub fn y_property(&self) -> Property {
        match self {
            DiagramType::Ts | DiagramType::Th => Property::Temperature,
            DiagramType::Hs => Property::Enthalpy,
            DiagramType::LogPh | DiagramType::PlogV => Property::Pressure,
        }
    }

    /// X axis scale.
    pub fn x_scale(&self) -> AxisScale {
        match self {
            DiagramType::PlogV => AxisScale::Log,
            _ => AxisScale::Linear,
        }
    }

    /// Y axis scale.
    pub fn y_scale(&self) -> AxisScale {
        match self {
            DiagramType::LogPh => AxisScale::Log,
            _ => AxisScale::Linear,
        }
    }
}

impl std::fmt::Display for DiagramType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
