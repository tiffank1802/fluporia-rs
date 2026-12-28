//! `fluprodia-core` — pure-Rust, WASM-ready core of the fluprodia
//! fluid-property-diagram library.
//!
//! This crate is a faithful port of the Python reference
//! [`fwitte/fluprodia`](https://github.com/fwitte/fluprodia) (v4.4):
//! same diagram types (`Ts`, `hs`, `logph`, `Th`, `plogv`), same
//! isoline kinds (`p`, `vol`, `T`, `h`, `s`, `Q`), same unit defaults
//! and conversions, same iterator sequences for isoline generation,
//! same clipping/labelling logic. No formula is invented here: every
//! thermodynamic value comes from a [`FluidPropertyBackend`].
//!
//! The core compiles for `wasm32-unknown-unknown`: no PyO3, no native
//! FFI, no filesystem access.
//!
//! # Quick start (precomputed data, no solver needed)
//!
//! ```no_run
//! use fluprodia_core::precomputed::PrecomputedBackend;
//! use fluprodia_core::diagram;
//! use fluprodia_core::property::DiagramType;
//! use fluprodia_core::diagram::AxisLimits;
//!
//! # fn main() -> fluprodia_core::error::Result<()> {
//! let json = std::fs::read_to_string("fixtures/r290_isolines.json")
//!     .map_err(|e| fluprodia_core::FluidError::Backend(e.to_string()))?;
//! let backend = PrecomputedBackend::from_json_str(&json)?;
//! let data = backend.diagram_data();
//! let traces = diagram::traces(&data, DiagramType::LogPh,
//!     &AxisLimits { x_min: 0.0, x_max: 800.0, y_min: 0.1, y_max: 100.0 })?;
//! println!("{} traces", traces.len());
//! # Ok(())
//! # }
//! ```
//!
//! # Backends
//!
//! Implement [`FluidPropertyBackend`] to plug in a real EOS later
//! (a pure-Rust IAPWS implementation behind the `pure-rust-backend`
//! feature is the planned route). Until then, Python-generated JSON
//! via [`PrecomputedBackend`] is the supported data source — which is
//! also exactly what the browser build uses.

pub mod backend;
pub mod diagram;
pub mod error;
pub mod isoline;
pub mod json_io;
pub mod model;
pub mod precomputed;
pub mod property;
pub mod ranges;
pub mod saturation;
pub mod units;

// Convenient re-exports of the most used items.
pub use backend::{compute_limits, FluidLimits, FluidPropertyBackend, PhaseSpec};
pub use error::{FluidError, Result};
pub use model::{DiagramData, FullState, IsolineCurve, IsolineSet, StateCurve};
pub use property::{AxisScale, DiagramType, IsolineKind, LineStyle, Property};
pub use units::UnitSystem;
