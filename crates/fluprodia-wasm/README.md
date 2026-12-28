# fluprodia-wasm

Browser bindings for fluprodia — **pure WASM, no Pyodide, no Python
runtime**. Thermodynamic data is produced offline by Python
fluprodia/CoolProp and exported with `FluidPropertyDiagram.to_json()`;
this crate loads that JSON, projects/clips it with the exact
`fluprodia-core` logic, and draws it on an HTML `<canvas>` (via
`plotters-canvas`) or returns an SVG string.

## Build

```sh
wasm-pack build crates/fluprodia-wasm --target web --out-dir ../../pkg
```

This produces the JavaScript glue, `.wasm` and `.d.ts` in the
repository-root `pkg/`. Note: `--out-dir` is relative to the crate
directory when a crate path is given, hence `../../pkg`.

Without `wasm-pack`, a plain release build also works (bare `.wasm`,
no JS glue):

```sh
cargo build -p fluprodia-wasm --target wasm32-unknown-unknown --release
```

## Run the example

From the repository root, after the build above:

```sh
python3 -m http.server 8000
```

Then open http://localhost:8000/examples/web/ in your browser. (Do
not append `# ...` comments when pasting into an interactive zsh:
interactive zsh does not treat `#` as a comment by default.)

## JavaScript / TypeScript API

```js
import init, {
  FluprodiaDiagram,
  supportedDiagramTypes,
  diagramJsonToSvg,
  drawJsonToCanvas,
  version,
} from "./pkg/fluprodia_wasm.js";

await init();

const json = await (await fetch("r290_isolines.json")).text();
const diagram = new FluprodiaDiagram(json);   // throws on bad JSON

diagram.fluid();        // "R290"
diagram.backendName();  // "HEOS"
diagram.units();        // {p: "bar", T: "°C", s: "J/kgK", h: "kJ/kg", vol: "m^3/kg", Q: "-"}
diagram.isolineCounts(); // {p: 34, vol: 37, T: 16, h: 14, s: 15, Q: 11} (defaults export)

diagram.setUnits({ p: "MPa", T: "K" });  // returns skipped keys; throws on bad unit
diagram.calcIsolines({ Q: [0, 0.5, 1] }); // display units; null restores stored data
diagram.reset();                          // back to the data exactly as loaded
diagram.toJson();                         // Python-compatible JSON of current data

// Draw on <canvas id="chart" width="960" height="600">
diagram.drawToCanvas("chart", {
  diagram_type: "logph",          // Ts | hs | logph | Th | plogv (aliases: diagramType, xMin, ...)
  x_min: 0, x_max: 800,           // display units
  y_min: 0.1, y_max: 100,
  title: "R290 log(p)-h",
  show_labels: true,              // default true
  show_saturation: true,          // default true
  latex_units: false,             // default false (plotters prints LaTeX literally)
  theme: "dark",                  // "dark" (default, black reference style) | "light"
  grid: false,                     // default false (no grid lines)
  cycle: {                        // optional, SI points in cycle order
    closed: true,
    color: "#d62728",
    points: [
      { p: 150000, T: 263.15, h: 520000, s: 2000, vol: 0.15, q: 1 },
      // …
    ],
  },
});

const svg = diagram.renderSvg({ diagram_type: "Ts", x_min: -1500, x_max: 8500, y_min: -190, y_max: 100 });
const traces = diagram.traces({ diagram_type: "logph", x_min: 0, x_max: 800, y_min: 0.1, y_max: 100 });
```

One-shot helpers without holding a diagram object:
`drawJsonToCanvas(canvasId, json, options)` and
`diagramJsonToSvg(json, options)`.

### Notes / limitations

- All incoming JSON must be a Python fluprodia export (v4, legacy v3,
  or a fixture with the `saturation`/`limits` extension keys) — the
  browser never flashes new thermodynamic states from scratch.
- `calcIsolines(spec)` reproduces stored curves exactly and can
  evaluate new `Q`-pair curves via the saturation table; specs whose
  values are not in the JSON otherwise require a real backend
  (single-phase pair flashes), which the precomputed data cannot do.
- Canvas size comes from the `<canvas>` element's `width`/`height`
  attributes; `width`/`height` options only affect `renderSvg`.
- Errors are thrown as JS strings with the core error message.
