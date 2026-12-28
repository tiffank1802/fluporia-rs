#!/usr/bin/env python3
"""Generate golden fixtures for the Rust port from Python fluprodia/CoolProp.

Reference implementation: https://github.com/fwitte/fluprodia (v4.4 inspected),
which itself builds on CoolProp.  Nothing in this script invents values:
every number comes from ``FluidPropertyDiagram`` or CoolProp ``PropsSI``.

Outputs (all SI inside, exactly like ``FluidPropertyDiagram.to_json``):
  fixtures/r290_isolines.json    fluprodia to_json() data for a small custom
                                  isoline set + a CoolProp saturation table
                                  under the extra key "saturation".
  fixtures/water_saturation.json CoolProp saturation table for water.
  fixtures/ranges.json           outputs of fluprodia._utils range helpers
                                  (_linear_range/_log_range/_isolines_log).

Usage:
  pip install fluprodia numpy          (CoolProp comes with fluprodia)
  python scripts/generate_fixtures.py
"""

import json
import os

import CoolProp as CP
import numpy as np

from fluprodia import FluidPropertyDiagram
from fluprodia._utils import _isolines_log, _linear_range, _log_range

ROOT = os.path.join(os.path.dirname(__file__), "..")
FIXTURES = os.path.join(ROOT, "fixtures")


def saturation_table(fluid, n=25):
    """Sample the saturation dome with CoolProp at equally spaced T."""
    fs = f"HEOS::{fluid}"
    st = CP.AbstractState("HEOS", fluid)
    t_trip = st.trivial_keyed_output(CP.iT_triple)
    t_crit = st.trivial_keyed_output(CP.iT_critical)
    p_crit = st.trivial_keyed_output(CP.iP_critical)
    rho_crit = st.trivial_keyed_output(CP.irhomass_critical)
    temperatures = np.linspace(t_trip + 1.0, t_crit, n)
    cols = {k: [] for k in ("T", "p", "h_l", "h_v", "s_l", "s_v", "v_l", "v_v")}
    for T in temperatures:
        p = CP.CoolProp.PropsSI("P", "T", float(T), "Q", 1, fs)
        cols["T"].append(float(T))
        cols["p"].append(float(p))
        cols["h_l"].append(float(CP.CoolProp.PropsSI("H", "T", float(T), "Q", 0, fs)))
        cols["h_v"].append(float(CP.CoolProp.PropsSI("H", "T", float(T), "Q", 1, fs)))
        cols["s_l"].append(float(CP.CoolProp.PropsSI("S", "T", float(T), "Q", 0, fs)))
        cols["s_v"].append(float(CP.CoolProp.PropsSI("S", "T", float(T), "Q", 1, fs)))
        cols["v_l"].append(float(1.0 / CP.CoolProp.PropsSI("D", "T", float(T), "Q", 0, fs)))
        cols["v_v"].append(float(1.0 / CP.CoolProp.PropsSI("D", "T", float(T), "Q", 1, fs)))
    return {
        "fluid": fluid,
        "backend": "HEOS",
        "critical": {"p": float(p_crit), "T": float(t_crit), "v": float(1.0 / rho_crit)},
        "triple": {
            "p": float(st.trivial_keyed_output(CP.iP_triple)),
            "T": float(t_trip),
        },
        **cols,
    }


def r290_isolines():
    diagram = FluidPropertyDiagram(fluid="R290")
    global _R290_DEFAULTS
    _R290_DEFAULTS = {
        name: [float(v) for v in getattr(diagram, name)["isolines"].values()]
        for name in ("pressure", "temperature", "quality", "entropy", "enthalpy", "volume")
    }
    # Same unit choices as the README example of fluprodia.
    diagram.set_unit_system(T="°C", h="kJ/kg", p="bar")
    diagram.set_isolines(
        Q=np.linspace(0, 1, 11),
        T=np.array([-50.0, -25.0, 0.0, 25.0, 50.0, 75.0, 100.0]),
        p=np.geomspace(0.01, 100, 5),
        vol=np.geomspace(0.001, 10, 5),
        s=np.linspace(-1000, 3000, 5),
        h=np.linspace(0, 600, 4),
    )
    diagram.calc_isolines()
    path = os.path.join(FIXTURES, "r290_isolines.json")
    diagram.to_json(path)
    with open(path, encoding="utf-8") as fh:
        data = json.load(fh)
    data["saturation"] = saturation_table("R290")
    # Extension key understood by the Rust PrecomputedBackend (ignored by
    # Python): the derived limits of _setup_isoline_defaults, which the
    # precomputed backend cannot recompute from probe states.
    data["limits"] = {
        ("t_" + k[2:].lower() if k.startswith("T_") else k): float(getattr(diagram, k))
        for k in (
            "p_trip", "p_min", "p_max", "T_trip", "T_min", "T_max",
            "p_crit", "T_crit", "v_crit", "v_intermediate",
            "v_min", "v_max", "s_min", "s_max", "h_min", "h_max",
        )
    }
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(data, fh, indent=2, ensure_ascii=False)
    print("wrote", path)


def ranges():
    cases = {
        "linear_including_0_8000": _linear_range(0.0, 8000.0).tolist(),
        "linear_including_neg50_150": _linear_range(-50.0, 150.0).tolist(),
        "linear_excluding_0_8": _linear_range(
            0.0, 8.0, include_endpoints=False
        ).tolist(),
        "linear_including_0_8": _linear_range(0.0, 8.0).tolist(),
        "log_1000_4676297": _log_range(1000.0, 4676297.9).tolist(),
        "log_20000_4676297": _log_range(20000.0, 4676297.9).tolist(),
        "r290_default_isolines": _R290_DEFAULTS,
        "isolines_log_r290_p": _isolines_log(
            0.00017184840809308612 + 1e-2, 1e9
        ).tolist(),
    }
    payload = {
        "source": "fluprodia._utils (_linear_range/_log_range/_isolines_log)",
        "fluprodia-version": __import__("fluprodia").__version__,
        "CoolProp-version": CP.__version__,
        "cases": cases,
    }
    path = os.path.join(FIXTURES, "ranges.json")
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(payload, fh, indent=2, ensure_ascii=False)
    print("wrote", path)


def main():
    os.makedirs(FIXTURES, exist_ok=True)
    r290_isolines()
    water = {
        "source": "CoolProp PropsSI saturation sampling (see script docstring)",
        "CoolProp-version": CP.__version__,
        "saturation": saturation_table("water", n=21),
    }
    path = os.path.join(FIXTURES, "water_saturation.json")
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(water, fh, indent=2, ensure_ascii=False)
    print("wrote", path)
    ranges()


if __name__ == "__main__":
    main()
