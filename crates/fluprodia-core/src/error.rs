//! Typed errors for the core crate.
//!
//! The Rust port deliberately mirrors the exception situations of the
//! Python reference (`ValueError` for unknown diagram types / isolines /
//! incompatible units, CoolProp flash failures for unreachable states)
//! but with typed variants so WASM callers can match on them.

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, FluidError>;

/// All errors produced by `fluprodia-core`.
#[derive(Debug, thiserror::Error)]
pub enum FluidError {
    /// A thermodynamic backend could not evaluate a state or a trivial
    /// quantity (the analogue of a CoolProp `ValueError` during a flash).
    #[error("backend error: {0}")]
    Backend(String),

    /// A requested unit string is not supported for the property, or is a
    /// known unit of a *different* property (Python: "not compatible").
    #[error("unit '{unit}' is not compatible with property '{property}'")]
    InvalidUnit {
        /// Short internal property key (`p`, `T`, `vol`, `h`, `s`, `Q`).
        property: String,
        /// The rejected unit string.
        unit: String,
    },

    /// A unit string is not present in the supported table at all.
    /// Python delegates this to pint; the Rust port supports the common
    /// diagram units explicitly (see `crate::units`).
    #[error("unit '{0}' is not recognised")]
    UnknownUnit(String),

    /// Unknown diagram type (Python `supported_diagrams` keys are
    /// `Ts`, `hs`, `logph`, `Th`, `plogv`).
    #[error("diagram type '{0}' is not available; expected one of: Ts, hs, logph, Th, plogv")]
    UnknownDiagramType(String),

    /// Unknown isoline / property key.
    #[error("property '{0}' is not available; expected one of: p, vol, T, h, s, Q")]
    UnknownProperty(String),

    /// Invalid numeric range or limit (empty geomspace, zero step, …).
    #[error("invalid range: {0}")]
    InvalidRange(String),

    /// JSON (fixture / Python `to_json` export) could not be parsed.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// Structurally invalid diagram JSON (missing keys, ragged arrays…).
    #[error("invalid diagram data: {0}")]
    InvalidData(String),

    /// The requested isoline/value is not present in a precomputed backend.
    #[error("no precomputed data for {kind} = {value} (SI) in backend '{backend}'")]
    MissingPrecomputed {
        /// Isoline kind long name.
        kind: String,
        /// Requested value in SI units.
        value: f64,
        /// Backend / fluid description.
        backend: String,
    },
}
