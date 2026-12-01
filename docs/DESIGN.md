# LineWork design

## Decisions

| Question | Decision | Consequence |
|---|---|---|
| Language | Rust | Memory safety; the kernel and file I/O are pure and testable |
| GUI | eframe/egui (MIT/Apache) | Immediate mode suits a canvas plus command line; docking panels come later via `egui_dock` |
| License | GPL-3.0-or-later | LibreDWG (GPLv3) can be linked directly in the DWG phase; dependencies must stay GPL-compatible |
| Native format | SQLite `.lwk` | Atomic saves, schema versioning, incremental saves later |
| Scale target | ~10k entities interactive | Immediate-mode painting with R-tree culling is enough; GPU batching is deferred |
| Dimensionality | Strictly 2D | Z and OCS appear only on DXF import (mirrored −Z circles are flattened; tilted ones are skipped) |

## Layers of the system

```
geom → model → spatial → document → snap/coords → command/commands → app (egui)
                  └────────────── dxf, store (I/O on model) ──────────────┘
```

- **Geometry kernel (`geom`).** Pure f64 functions with no entity knowledge. Intersections return *parameters*, not just points, so callers decide whether they need bounded results (selection) or apparent ones (TRIM/EXTEND).
- **Model (`model`).** `Entity { layer, color, lineweight, shape }`, `Layer`, and `Drawing`, which holds layers and entities in `BTreeMap<Handle, _>`. Handles are monotonic u64 values and never reused, so handle order is also draw order. Colors use the DXF group-62 encoding. The palette in `aci_rgb` is derived from a hue/brightness formula rather than copied.
- **Spatial index (`spatial`).** An `rstar` R*-tree, bulk-loaded on open and updated incrementally on every change. It stores each handle's bounding box, because rstar removes items by exact value.
- **Document (`document`).** Every edit goes through `record(handle, after)`, which:
  1. snapshots `before`;
  2. writes `after` to the drawing;
  3. updates the R-tree;
  4. appends the change to the open transaction.

  Commit coalesces changes per handle (first `before`, last `after`) and drops no-ops. That's how LINE's `Undo` keyword inside a command leaves no trace. Undo replays `before` values in reverse; rollback (Esc) does the same for the open transaction. No command needs its own inverse logic.
- **Command processor (`command`).** Commands are explicit state machines implementing `start` and `input`, which return `Step::Next(Prompt)` or `Step::Done`. A `Prompt` declares its kind (Point/Distance/Selection/Text), keywords, base point and default. The processor handles everything generic:
  - coordinate parsing and direct distance entry;
  - keyword matching (keywords win over coordinates, so `2P` isn't read as a malformed number);
  - LASTPOINT tracking for `@` input;
  - the transaction lifecycle;
  - Enter to repeat;
  - the history log.

  Commands ask the shell for UI actions (zoom, file dialogs) through `Request`s, so the core never depends on the GUI.
- **App (`app`).** View transform (it subtracts the view center in f64 before casting to f32, so far-from-origin coordinates stay precise), canvas interaction, panels and the layer manager. The command line keeps keyboard focus, so typing anywhere enters a command, as in traditional CAD.

### Why state machines instead of async coroutines

`async fn LINE(ctx) { let p = ctx.get_point().await; ... }` reads nicely, but in Rust it needs an executor, pinned futures holding borrows of the document, and awkward cancellation. An explicit state enum gives:
- cancellation by dropping the command;
- previews by reading its current state (`preview(cursor)`);
- tests by feeding inputs (see `command::tests`).

The cost is a little more boilerplate per command.

### Point-resolution pipeline (per mouse move)

```
raw cursor (world) → object snap within aperture? ──yes──▶ snap point
                         │ no
                         ▼
                  ortho relative to prompt.base (if on) ──▶ point
```

Object snap wins over ortho. Typed numbers at a point prompt use the (ortho-adjusted) cursor direction from `base`.

## Key algorithms (implemented)

**Hit-testing with a tolerance.**
- `tol = pickbox_px / scale` (world units), so picking feels the same at every zoom.
- Broad phase: R-tree query with `cursor ± tol`.
- Narrow phase: exact distance to the curve.
  - Segment: clamp the projection `t = (p−a)·(b−a)/|b−a|²` to [0,1].
  - Circle: `| |p−c| − r |`. The interior doesn't count.
- Ties go to the most recently drawn entity, which is the one on top.

**Window vs. crossing selection.** A window needs the entity's bounding box fully inside. A crossing accepts that, or the curve touching the rectangle:
- A segment touches if an endpoint is inside or it intersects one of the four edges.
- A circle touches if the nearest rectangle point is within `r` and the farthest corner is outside `r`. This correctly rejects a rectangle entirely inside the circle.

**Object snaps.** Candidates come from the R-tree within the aperture: END/MID points within the aperture, and CEN when the cursor is over the circle's *curve*. Point snaps beat center snaps; ties go to the nearest.

**Line–line (`line_line`).** With `p + t·r = q + u·s` and `d = r × s`:
- If `|d| ≤ ε|r||s|`, the lines are parallel, or collinear if `(q−p) × r ≈ 0`.
- Otherwise `t = (q−p)×s / d` and `u = (q−p)×r / d`.

The ε is relative, so the test is unit-independent.

**Line–circle (`line_circle`).**
1. Project the center onto the line to get the foot point and the distance `h`.
2. Classify: no hit if `h > r`, a tangent if `h ≈ r`, otherwise two hits at `foot ± √(r²−h²)·dir`.

This is better conditioned than the raw quadratic, and a test checks it at 1e7 from the origin.

**Circle–circle.** With `d = |c₂−c₁|`, `a = (r₁²−r₂²+d²)/2d` and `h = √(r₁²−a²)`, the points are `c₁ + a·û ± h·û⊥`.

**Three-point circle.** Solve `|x−a|² = |x−b|² = |x−c|²` relative to `a`. A near-zero `2·(ab × ac)` means the points are collinear and is rejected.

**Exact quadrant angles.** `@d<90` produces an exact `(0, d)`. Floating-point `cos 90°` noise would otherwise break later coincidence and ortho tests.

## Algorithms for the next phases

**TRIM.**
1. Intersect the picked curve with every cutting edge and collect the parameters along the picked curve.
2. Sort them and add the curve's ends.
3. Remove the interval that contains the pick parameter, leaving 0, 1 or 2 pieces.
- Closed curves are cyclic and need at least 2 cuts (a trimmed circle becomes an arc).
- Polyline parameters are `segment + local t`.

**EXTEND.**
1. Use the end nearer the pick.
2. Intersect the curve's natural extension (a ray for a line, more sweep for an arc) with the boundaries.
3. Move that end to the nearest hit beyond it.
- "Edge mode" treats boundaries as infinite, which the parameter-returning intersection API already supports.

**OFFSET.**
- Lines shift along the normal. The side is `sign(cross(dir, pick−a))`.
- Arcs and circles use `r ± d`; a result with `r ≤ 0` is rejected.
- Polylines:
  1. Offset each segment. A bulge keeps its value and the radius changes.
  2. Rejoin neighbors by line–line intersection, with fillet arcs on convex gaps.
  3. Drop segments whose direction flipped.
  4. Split at self-intersections and discard pieces closer to the original than `|d| − ε`.
- Ellipses and splines have no closed-form offset: sample and fit a spline within tolerance.

**FILLET.** The fillet center is where the two curves, each offset by R toward the picked sides, intersect. Each tangent point is the center's projection onto its curve. Both curves are then trimmed or extended to those points.

**CHAMFER.** Measure the two distances back from the intersection along each line.

**HATCH boundary detection.**
1. Split nearby curves at their mutual intersections into a planar half-edge graph.
2. Trace the faces of that graph.
3. Pick the smallest face containing the pick point; faces nested inside it are islands.
4. Fill with pattern lines clipped by an even-odd scanline.

**Tangent snap.** The tangent points from the base point P to a circle are where the circle with diameter P–center meets the target circle (`circle_circle`, already implemented).

## Roadmap

1. **Phase 1 — Drafting:**
   - ARC, PLINE (bulges), ELLIPSE, SPLINE, POINT, TEXT.
   - Intersection, perpendicular, tangent, quadrant and nearest snaps; polar tracking.
   - Grid snap (F9).
   - DXF read and write for those entities.
2. **Phase 2 — Editing:**
   - MOVE, COPY, ROTATE, SCALE, MIRROR, STRETCH, TRIM, EXTEND, OFFSET, FILLET, CHAMFER, ARRAY.
   - Grips and a properties palette.
   - `Affine2` transforms in the kernel.
3. **Phase 3 — Annotation and organization:**
   - MTEXT (TrueType via rustybuzz), HATCH, dimensions with DIMSTYLE, blocks and attributes.
   - Linetype patterns and lineweight display.
   - DXF writer upgraded to R2000+ (handles, BLOCK_RECORD, OBJECTS).
4. **Phase 4 — Layouts and plotting:** paper space, viewports (model→paper transform plus clipping), and plotting to PDF/SVG at a chosen scale through a vector plot-device trait shared with the screen renderer.
5. **Phase 5 — DWG and scale:**
   - DWG via LibreDWG through FFI. GPLv3 is compatible with our GPL license.
   - GPU (wgpu) batching once drawings exceed ~100k entities.
   - Incremental `.lwk` saves.

## Known MVP limitations

- DXF export is R12, which has no lineweights. Linetype patterns aren't modelled yet; the names are kept.
- Binary DXF and legacy code-page text aren't supported yet (text is read as lossy UTF-8).
- No grips, no grid snap, and no polar tracking yet (Phase 1).
