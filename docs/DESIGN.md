# LineWork design

## Decisions

| Question | Decision | Consequence |
|---|---|---|
| Language | Rust | Memory safety; the kernel and file I/O are pure and testable |
| GUI | eframe/egui (MIT/Apache) | Immediate mode suits a canvas plus command line; docking panels come later via `egui_dock` |
| License | GPL-3.0-or-later | LibreDWG (GPLv3) is compatible; it is used as an external converter process (see Phase 5). Dependencies must stay GPL-compatible |
| Native format | SQLite `.lwk` | Atomic saves, schema versioning, incremental saves later |
| Scale target | ~10k entities interactive | Immediate-mode painting with R-tree culling is enough; GPU batching is deferred |
| DXF export | R2000 (AC1015), moved up from R12 in Phase 1 | R12 has no ELLIPSE, SPLINE, LWPOLYLINE or lineweights; R2000 is the oldest version that stores them, and almost every consumer reads it |
| Dimensionality | Strictly 2D | Z and OCS appear only on DXF import (mirrored −Z circles are flattened; tilted ones are skipped) |

## Layers of the system

```
geom → nurbs → curve → shape → model → spatial → document → snap/coords → command/commands/draw_cmds → app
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

## Phase 1 algorithms (implemented)

**One curve vocabulary.** Every entity decomposes into `Prim`s (`curve.rs`):
- `Seg(a, b)`;
- `Arc { c, r, start, sweep }`, always CCW, with a full circle as sweep 2π;
- `Ell { c, major, ratio, t0, t1 }`;
- `Spline(&Nurbs)`.

Each prim supports `point(t)`, `deriv(t)`, `range()`, `bbox()`, `closest(p)`, `flatten(tol)`, `perpendicular_feet(from)` and `tangent_points(from)`, plus `intersect(a, b)` for any pair. Snaps, picking, crossing selection and rendering are written once against this API, and Phase 2's TRIM, EXTEND and OFFSET use it too.

**Polyline bulges.** `bulge = tan(θ/4)`, where θ is the signed included angle.
- The center lies on the chord's perpendicular bisector at `half_chord / tan(θ/2)` to the left for CCW arcs. The same formula gives the major-arc center when θ > π, because tan turns negative.
- PLINE's tangent arcs use `bulge = tan(φ/2)`, where φ is the signed angle from the incoming tangent to the chord.
- The end tangent is the chord direction rotated by θ/2.

**Ellipses via affine maps.** Map the ellipse to the unit circle with `x' = q·M/|M|², y' = q·m/|m|²`. Lines stay lines and tangency is preserved under that map. So segment × ellipse intersections and tangents from a point to an ellipse are solved exactly against the unit circle and mapped back. The bbox uses the analytic extremes of `x(t)` and `y(t)`, at `t = atan2(mᵢ, Mᵢ)` and that value plus π.

**NURBS (`nurbs.rs`).**
- Basis: Cox–de Boor via the triangular scheme.
- Span lookup: binary search.
- Flattening: adaptive midpoint subdivision. Every knot span starts with 4 pieces so an S-bend whose midpoint lies on its chord is never missed.
- Fit-point splines: global interpolation with chord-length parameters and knot averaging, which satisfies Schoenberg–Whitney and keeps the system well conditioned. It's solved by Gaussian elimination with partial pivoting.
- Closed splines: periodic cubic interpolation. With the knots placed at the fit parameters, each fit point depends on 3 wrapped control points, which gives a cyclic system. The first 3 control points are appended to the end (wrapped) so any plain NURBS evaluator draws the closed curve.

**Generic numeric intersection.** This covers ellipse × arc, ellipse × ellipse and any pair involving a spline.
1. Flatten both curves to 1e-4 of their combined size.
2. Intersect the polylines, with bbox culling.
3. Refine each candidate with Newton's method on `A(s) − B(t) = 0`, using the 2×2 Jacobian `[A′(s), −B′(t)]`.
4. Accept only converged results inside both parameter ranges, then deduplicate.

The residual is exact even though spline derivatives come from central differences, so the converged points lie on both true curves; tests check this to 1e-9.

**Perpendicular and tangent on curved prims.**
- Circles: closed form. Perpendicular feet lie on the center–point line; tangent points come from Thales' circle.
- Splines: find the roots of `(C(t)−P)·C′(t)` for perpendicular and `(C(t)−P)×C′(t)` for tangent. Sign changes are bracketed on per-span samples, then bisected.
- Closest point on ellipses and splines: sample, then golden-section search around the best sample.

**Snap ranking.** Precise points (END, MID, INT, QUA, NOD, INS, PER, TAN) rank first, then CEN (triggered by hovering the curve), then NEA. Within a rank, the nearest to the cursor wins. Intersections are computed pairwise only among prims within the aperture, capped at 48.

**Polar tracking.**
1. Round the cursor angle about the base point to the nearest increment.
2. Engage if the cursor's perpendicular distance from that ray is within the aperture. Quadrant angles use exact unit vectors.
3. With grid snap also on, the distance along the ray steps in snap units.

Direct distance entry follows the resolved cursor, so typing `25` moves along the active polar ray or ortho axis.

**Text model.** A text box is as wide as the sum of its glyph advances × height × width factor (see *Fonts* below). The renderer draws the same glyphs, so picking, snapping and drawing agree. Justification offsets the box from the alignment point. Bottom alignment accounts for a descender of 0.3 × height.

**DXF details.**
- Mirrored entities (extrusion −Z) get `x → −x`. Arc angles become `θ → π − θ` with start and end swapped; bulges flip sign; text rotation becomes `π − r`. Ellipse parameters negate, because only the parameter direction depends on the normal.
- Classic `POLYLINE … VERTEX … SEQEND` sequences are assembled into LWPOLYLINE-equivalents. Spline-frame control points are dropped, and 3D polylines and meshes are skipped with a count.
- A SPLINE with only fit points is interpolated by us.
- Text decoding handles `\U+XXXX` escapes and `%%` codes. Non-UTF-8 files decode as Windows-1252.
- The writer allocates every table, block and dictionary handle above the drawing's handles and patches `$HANDSEED` at the end.

**Rendering cache.** Each entity's flattened paths are cached by its edit stamp (`Document::version_of`, bumped in the single `apply` choke point) and a tolerance bucket `floor(log2(0.3 px in world units))`. Panning costs nothing; zooming re-flattens only when the zoom crosses a factor of two.

## Phase 2 algorithms (implemented)

**Similarity transforms (`xform.rs`).** MOVE, ROTATE, SCALE and MIRROR are all `p ↦ M·p + t` with M a scaled rotation or reflection, so circles stay circles and arcs stay arcs. A negative determinant means the transform mirrors, which reverses curve direction:
- arcs: map both endpoints and swap them;
- bulges: negate;
- ellipses: start and end become −end and −start;
- splines: transform control points and fit points only (NURBS are affine invariant).

Mirrored text stays readable. The text frame is mirrored, then flipped back in one of two ways: if the mirrored up-vector still points up, the reading direction is reversed (alignment Left↔Right); otherwise the text is turned over (Top↔Bottom).

**Path parameters (`edit.rs`).** Each curve shape gets a single parameter range:
- line: 0..1;
- circle: angle 0..2π, closed;
- arc: angle from its start, 0..sweep;
- ellipse: its own parameter;
- spline: its knot domain;
- polyline: `segment + fraction` in drawing direction. For a bulge segment the fraction is of the included angle, so a sub-arc from fa to fb has bulge `tan((fb−fa)·θ/4)`.

Each shape supports `param_of(point)`, `point_at(u)` and `sub_shape(u0, u1)`. On closed shapes `sub_shape` wraps through the seam: a circle becomes an arc, a closed polyline becomes an open one, and a closed spline becomes two subcurves joined into one.

**Splitting splines.** Boehm knot insertion, done in homogeneous coordinates so rational curves stay exact. To cut out [u0, u1], insert both values until each has multiplicity p. Then `C(u0) = P[j−1]` where j is the last index of u0 minus p plus 1, and `C(u1) = P[m−1]` where m is the first index of u1. The control points in between, plus clamped knots, form the piece. Joining two clamped pieces concatenates their control points (sharing the junction point) and their knots (shifted, multiplicity p at the junction). Weights are rescaled so the shared point carries one weight.

**TRIM.**
1. Intersect every prim of the picked object with every cutting edge (the generic `intersect`).
2. Map each hit to a path parameter.
3. Sort, and drop the object's own ends.
- Open path: remove `(a, b)`, the nearest cuts either side of the pick. That leaves 0, 1 or 2 pieces.
- Closed path: needs at least 2 cuts; the kept piece runs from the cut after the pick around to the cut before it.

In quick mode every visible object near the target (an R-tree query on its bbox) is a cutting edge, and an object nothing crosses is erased. Each pick is recorded as an inner undo step: the prior state of every handle it touched.

**EXTEND.** The natural continuation of the end nearer the pick is intersected with the boundaries, and the nearest hit in the direction of travel wins:
- line: a ray from that end;
- arc: the complementary arc;
- elliptical arc: the complementary parameter range;
- polyline end segment: a ray for a line; for a bulge arc, the rest of its circle in its turning direction, with a new bulge `tan((θ + Δ)/4)`.

**OFFSET.**
- Lines shift along their normal; circles and arcs change radius.
- Polylines:
  1. Offset each segment. On an arc, offsetting toward the center (the left side of a CCW bulge) shrinks the radius; a segment that collapses is dropped.
  2. Rejoin neighbours at their carriers' intersection nearest the old joint: line–line, line–circle or circle–circle.
  3. Recompute the bulge of any arc whose endpoint moved.
  4. Drop straight segments that inverted, and repeat until stable.
  5. Bridge any remaining gap with a straight segment.
- Ellipses and splines: sample the exact offset `P(t) + d·n(t)` densely and interpolate a spline through the samples. Tests hold the result within 2e-3 of the true distance.

**FILLET and CHAMFER (lines).**
1. Find X, the apparent intersection, and the unit directions from X toward each pick (the kept sides).
2. With φ the angle between those directions, the tangent distance is `r / tan(φ/2)` and the center is at `X + bisector · r / sin(φ/2)`.
3. Each line is retargeted to its tangent point, which trims or extends it. Radius 0 just makes a sharp corner.

CHAMFER uses the two distances along the same directions. The Polyline option applies this to every corner between two straight segments: it replaces the vertex with two vertices, the first carrying bulge `±tan((π−φ)/4)` with its sign set by the turn direction. A corner is skipped if the cut would take more than half of an adjacent segment.

**Grips.** Each shape lists its grips in a fixed order and handles `with_grip_moved(i, p)`:
- line: ends and the midpoint (which moves the whole line);
- circle: center (move) and quadrants (radius);
- arc: ends and midpoint re-solve the arc through three points; the center moves it;
- polyline: vertices;
- ellipse: center, and axis ends (axes are swapped if the dragged axis becomes the shorter one);
- spline: fit points (re-interpolated), or control points (periodic copies kept in sync).

Clicking a grip moves every selected object that has a grip on that spot, so shared corners stay connected.

## Phase 3 algorithms (implemented)

**Generated geometry.** Block references and dimensions store only their definition (block name, insertion point, scale and rotation; or definition points and style). Their world-space geometry is generated and cached on the shape (`cache`, never saved). `Drawing::resolve` rebuilds it, and the Document calls that on every store, on load, and when a block or dimension style is redefined. Everything downstream (snaps, picking, crossing selection, bounding boxes, the R-tree, rendering, EXPLODE) uses the cached shapes like any others.

**Block expansion.**
- The reference transform is `T(pos) · R(rotation) · S(sx, sy) · T(−base)`. Nested references compose matrices; recursion stops on cycles and beyond 16 levels.
- Under a non-uniform scale, a circle or ellipse becomes the ellipse spanned by the transformed conjugate semi-diameters u and v. Its principal axes come from rotating the parameter by `½·atan2(2u·v, |u|²−|v|²)`.
- Arc parameter ranges are shifted to match, and reversed when the transform mirrors.
- Bulged polylines are split into lines and elliptical arcs; splines just transform their control points.
- Similarity transforms of references follow `M·R(θ)·S`: a rotation adds to θ; a mirror R(2α)·diag(1,−1) gives rotation 2α−θ and a negated Y scale.

**Hatch boundary detection.**
1. Flatten every visible curve, relative to its own size.
2. Split all segments at their mutual intersections (grid-bucketed), and merge endpoints into nodes.
3. Prune dangling edges (overshoots).
4. Sort each node's edges by angle, then trace faces: from half-edge u→v, continue with the edge just clockwise of v→u. Bounded faces come out counter-clockwise.
5. The boundary is the smallest bounded face containing the pick.
6. Islands are the clockwise outer contours of other connected pieces that lie inside it.

Fill and pattern use the even-odd rule, so nested islands alternate.

**Hatch patterns.** A family is the lines `base + k·offset` in direction `angle`, with a dash pattern starting at each line's base point. That is the DXF representation, so imported patterns render exactly.
- Clipping: intersect each line with all loop edges, sort the hits, and take inside spans in pairs. The dash walk starts from the period boundary before the span.
- Solid fills: triangulated with earcut, each hole paired with its enclosing loop by nesting depth.

**Dimensions.**
- Linear: extension-line feet are projections onto the dimension line through the location point.
- Angular: the arc point picks the side (the CCW sweep a→b if the point lies in it, otherwise b→a).
- Text is kept readable by flipping baselines that point into the left half-plane.
- Arrowheads are small solid hatches, so they render, plot and export like any fill.
- On DXF import, dimensions are rebuilt from their definition points with our style; the `*D` blocks are ignored. For the two-line angular type, the arc location is moved into the wedge the lines define, because the stored line directions decide that angle.

**MTEXT.** Contents keep their raw inline codes for round trips. Display parses them to paragraphs:
- `\P` breaks a paragraph; argument codes ending in `;` are dropped; stacks `\S a^b;` become `a/b` or a single-character fraction.
- Paragraphs word-wrap to the box width using the style's real glyph widths.
- Each displayed line becomes a TEXT shape, so rendering and picking are shared with TEXT.

**Linetypes.** Patterns are applied along the flattened, cached path in world units × LTSCALE × object scale. A pattern whose repeat is under 4 px on screen is drawn continuous.

## Phase 4 algorithms (implemented)

**Spaces.** Each entity carries `space`: 0 = model, otherwise a layout id. Picking, window/crossing selection, snaps, hatch boundary detection, TRIM/EXTEND edges, `ALL`/`L` and extents only consider the active space. Layouts are paper sheets in millimetres.

**Viewports.** A viewport is a paper-space shape. Model point q maps to paper `center + (q − view_center) · scale`, so the scale is paper millimetres per model unit ("1:50" = 0.02).
- On screen, each viewport draws model space with its own view and tessellation cache through a painter clipped to its rectangle; then the layout's own objects (including the viewport borders) draw on top.
- Palette color 7 draws black on the white sheet.

**Plotting.** `plot.rs` turns a space into device-independent items in paper millimetres:
- polylines with width and color;
- dots;
- even-odd fills;
- text placed by its baseline-left corner, angle, height and box width;
- clip begin/end markers.

Model plots fit the extents into the sheet less 10 mm margins, or use a given scale, centred. Layout plots are 1:1: each viewport emits a clip, model space through its transform, then an end-clip, followed by the layout's own objects. Entities on non-plotting, off or frozen layers are skipped; block contents use the ByBlock and layer-0 rules; dimensions and hatches plot as their generated lines and fills; linetypes are dashed in drawing units.

The two backends:
- **SVG:** y is flipped; strokes use round caps and joins; fills use `fill-rule="evenodd"`. Text is drawn as its glyph paths; a transparent monospace text run stretched over the same box keeps it searchable. Viewports become `clipPath`s.
- **PDF:** written directly, with no library. A single page; MediaBox in points (72/25.4 per mm); a Flate-compressed content stream (`miniz_oxide`); glyphs drawn as paths, plus an invisible (render mode 3) Courier text layer in WinAnsiEncoding for search and copy; xref offsets computed while writing.
  - Paths: `w RG m l S`. Fills: `rg … h f*`. Dots: zero-length round-cap lines.
  - Text: Courier's 0.6 em advance gives `Tf` from the cap height and `Tz` (horizontal scaling) to hit the model's box width.
  - Viewports: `q … re W n … Q`.

**DXF.**
- Read: paper-space objects (`67 1`) go to layout 1. Its name and sheet come from the first non-Model LAYOUT object (paper size `44/45`, inches when `72 = 0`, swapped when rotated). VIEWPORT entities give center, width, height, view center and view height; id 1, the sheet's own overall viewport, is skipped.
- Write: the first layout is the R2000 active paper space (objects with `67 1` in ENTITIES, owned by `*Paper_Space`). Each further layout is a `*Paper_SpaceN` block record and block holding its objects. An `ACAD_LAYOUT` dictionary has a LAYOUT object per tab, Model included: plot settings with the paper in mm at 1:1, the tab order, and the block record, which links back with code 340. Viewports are numbered from 2 within each layout. ezdxf reads every layout back with 0 audit errors.
- Read (several layouts): LAYOUT objects are sorted by tab order. The one whose block record is `*Paper_Space` takes the paper-space objects from ENTITIES; the others take the objects of their `*Paper_SpaceN` blocks.

## Phase 5 algorithms (implemented)

**DWG through LibreDWG, out of process.** `dwg.rs` runs LibreDWG's `dwg2dxf` / `dxf2dwg` programs instead of linking the C library:
- **Opening a DWG:** `dwg2dxf -y -o tmp/in.dxf file.dwg`, then the ordinary DXF reader. Warnings from the converter's log join the import report.
- **DWGOUT:** our R2000 DXF goes to `dxf2dwg -y -o tmp/out.dwg`. The result is copied next to the target as `*.dwg.part`, then renamed over it, so a failure never leaves half a file.

Why a separate process:
- LibreDWG still crashes or loops on some malformed files. In a child process that costs an error message, not the user's session; a converter that runs past 120 s is killed.
- Building LineWork needs no C toolchain or bindings, and LibreDWG can be upgraded on its own, which matters because its coverage improves with each release.
- Every entity the DXF reader understands is understood in DWG files too.

How it runs:
- Both of the converter's output pipes are drained on threads, so a verbose converter can't deadlock on a full pipe.
- The temporary folder is private (created with `create_dir`, so it never reuses an existing one) and is removed on drop.
- Programs are found through `$LINEWORK_LIBREDWG`, then `PATH`, then next to the executable, then the usual prefixes.
- LibreDWG exits 0 after errors it recovers from and 1 on critical ones. A run that exits 0 but writes no output is reported as a failure, with the last lines of its log.
- A plain SAVE never overwrites the DWG a drawing came from, because LibreDWG's DWG writer is still experimental. SAVE asks for a `.lwk` name instead, and DWGOUT writes a copy on request.

**HATCH boundary search grows outward from the pick point.** Building the planar graph of a whole 21k-entity drawing takes seconds. `boundary_at` first rejects picks outside the R-tree's root box, and picks where one of the four axis rays leaves the drawing without crossing a candidate. Then, for a square R around the point (1/64 of the drawing's diagonal, growing ×4), it detects using only objects whose boxes touch R.

A loop found strictly inside R is exact. Every object left out is disjoint from R, so it cannot cut that face, lie inside it as an island, or join one of its dangling edges into a cycle through it. Otherwise R keeps growing until it covers the drawing. A test checks the local result against whole-drawing detection, including a frame far larger than the first square and an island far from the pick.

Inside detection:
- A pair of segments sharing several grid cells is tested only in the first cell they share (the max of their minimum cells). This replaces a hash set of tested pairs.
- Edges are a sorted, de-duplicated `Vec`.
- Used half-edges are flags parallel to the adjacency lists.

**Undo/redo of large edits.** Each undo record now keeps the entity's bounding box before and after the change, so undo and redo never recompute exact boxes. This matters most for splines, dimensions and block references. From 2000 changes up, the R-tree is bulk-loaded once (STR packing) instead of being updated entry by entry.

Measured on the 21,390-entity benchmark (release, `perf_10k`):

| Operation | Before | After |
|---|---|---|
| HATCH pick inside a small loop | 4.6 s | 7 ms |
| HATCH pick outside the drawing | 4.6 s | 13 µs |
| HATCH pick in open space among the objects (full search) | 5.5 s | 1.6 s |
| Undo / redo of moving every object | 160 ms | 29 ms |

Unchanged: MOVE of every object takes 210 ms, window selection of all 92 ms, native save and load 50 ms each, DXF write 210 ms, and opening a document (block/dimension expansion plus the R-tree) 100 ms.

## Fonts (implemented)

CAD drawings name fonts through **text styles** (the STYLE table): a style holds a font file, a fixed height (0 = ask), a width factor and an oblique angle. TEXT and MTEXT use the current style (TEXTSTYLE, chosen on the toolbar or with `STYLE`). Styles are read from and written to DXF (codes 3, 4, 40, 41, 50; a TrueType family named only in the ACAD extended data becomes `family.ttf`) and saved in `.lwk` files.

There are two kinds of font, as in CAD programs:

- **Stroke fonts (`.shx` names).** The classic CAD fonts are single-stroke fonts descended from the public-domain Hershey fonts (1967). We ship the Hershey data (`crates/core/fonts/hershey`, with its required acknowledgement in `NOTICE`) rather than any vendor's font files.
  - `txt`, `simplex`, `romans` and unknown names use Roman Simplex; `romand` uses Duplex; `romant`/`romanc` Triplex; `italic*` Italic; `greek*` Greek; `script*` Script.
  - A `.jhf` glyph is a list of strokes on a grid whose capitals span y = −12…9. Scaling by 1/21 about the baseline (y = 9) gives *cap-height units*: the baseline is 0 and capitals reach 1, which is what a CAD text height means. The left and right bearings give the advance.
  - The CAD symbols °, ± and ⌀ (`%%d %%p %%c`) are drawn in the same stroke style.
- **TrueType/OpenType fonts (`.ttf`, `.otf`, `.ttc`).** These are loaded from the system font folders (Windows, macOS, Linux, `$LINEWORK_FONTS`) and parsed with `ttf-parser`.
  - Lookup order: the named file, then a metric-compatible substitute (Arial → Liberation Sans/Arimo, Times New Roman → Liberation Serif/Tinos, Courier New → Liberation Mono, Calibri → Carlito…), then any common sans-serif, then the stroke font. A substitute keeps every line the same width as with the original font, so justification, wrapping and dimension text don't move.
  - Outlines are scaled by the font's cap height (OS/2, else the height of "H"). Quadratic and cubic segments are flattened to 1/1000 em, closer than a pixel at any practical zoom.
  - Glyphs are filled using even-odd nesting: a contour inside an odd number of others is a hole of its parent. Each glyph is triangulated once (earcut) and cached.
  - Characters a stroke font lacks (accents, ½, CJK…) come from the fallback sans-serif.

**Formatted MTEXT.** Contents are parsed into runs of uniform format. `{ }` groups push and pop the format; `\f` is a font family with `|b1|i1`, mapped to the usual file names (`arialbd.ttf`) or an installed file named after the family; `\F` is a font file; `\H` is a height, absolute or `x` relative; `\W` a width factor; `\Q` an oblique angle; `\L \O \K` underline, overline and strike-through. Words are wrapped across runs by measured width. Each line's height is its tallest run, and baselines are 5/3 of that height apart. Each run becomes a Text shape with an internal style registered for its font and slant. The rules become line shapes, so screen, plots, picking and leaders need no special cases.

Text shapes store only a style name, so a process-wide registry maps style names to fonts. It is refreshed when a drawing is loaded and whenever `STYLE` changes a style. A style change also re-records every text-bearing object: their boxes, block contents and dimension graphics follow the new widths, and the edit adds nothing to undo.

A line's geometry is each glyph's points mapped through `origin + dir·((x0 + x + y·tan oblique)·h·w) + up·(y·h)`, giving strokes and triangles in world coordinates. The screen caches it per object version, since it doesn't depend on zoom; text under 2 px tall is drawn as its box. Plots emit the strokes as paths and the outlines as even-odd fills.

## Editing additions (implemented)

**STRETCH.** The window is two corners typed or clicked, or the crossing window that made the current selection. Objects crossing it are collected (they must also be on unlocked layers) and `Shape::stretched(window, d)` is applied to each:
- An object whose definition points all lie inside moves.
- Lines, polyline vertices (bulges kept), hatch boundary vertices and dimension definition points move one by one, so dimensions re-measure.
- Splines move their fit points (then are re-interpolated) or control points, through the same code as grip editing.
- An arc with one end inside keeps its *sagitta* (chord height): the new arc goes through the new chord with bulge `2·s / c`, as in CAD programs.
- Circles, ellipses, text, blocks and points move only when their center or insertion point is inside.

**Object snap tracking.** Resting on an object snap for 0.5 s acquires its point; resting again releases it. Up to 7 points are kept, until the command ends.
- Each acquired point casts paths at 0/90/180/270°, or at every polar angle when polar tracking is on.
- The cursor locks onto the nearest path within the aperture. If two paths from different points cross within 1.5 apertures of the cursor, it locks onto the crossing instead.
- With ortho or polar on, the rays from the prompt's base point also count, but only where they cross an acquired point's path. This gives "go horizontally from here until level with that endpoint".
- In the snap pipeline, tracking comes after object snaps and before ortho, polar and grid snap. The settings are saved with the drawing.

**FILLET with arcs and circles.** Each object is a curve family: an infinite line, or the full circle of an arc or circle. The fillet center is where offsets of the two curves by r cross: a line offsets to two parallels, a circle to radii R + r and |R − r|. Each candidate center has a tangent point on each object; the candidate whose tangent points lie nearest the two pick points wins, which selects the corner the user pointed at. Lines are trimmed or extended to the tangent point, keeping the end on the picked side. An arc keeps the part that holds the pick, or extends its nearer end, and circles are left whole. The new arc is the shorter one between the tangent points. With r = 0 the objects are simply joined where they meet.

**MSPACE through a viewport.** Double-clicking inside a layout viewport makes model space active while the layout stays on screen. The paper view (center c_p, scale s_p) composed with the viewport transform (paper = center + (m − view_center)·k) is itself a plain View: scale s_p·k, centered so the viewport's screen center shows view_center. While MSPACE is on, the canvas swaps this view in, so picking, snaps, tracking, grips, previews and commands work in model coordinates with no special cases; only the sheet is drawn with the paper view, and the active viewport gets a bold border. Zoom and pan change the view, which is written back to the viewport (view center = view center + offset of the viewport from the canvas center ÷ scale; viewport scale = view scale ÷ paper scale). Double-clicking outside the viewport, switching tabs, or erasing or undoing the viewport returns to paper space.

**Associative hatches.** A hatch stores the handles of its boundary objects. For a picked point, these are the candidates that a vertex of the detected loops lies on; in Select mode, the closed objects chosen. Just before a transaction is committed, the document looks at what it changed:
- **Boundary objects changed:** the hatch is rebuilt from them. If they are all closed, their outlines are the loops. Otherwise detection re-runs among them only, from a point inside the old hatch (the middle of the widest filled span on a few scan lines). If that point is no longer enclosed, it is shifted by how far the boundary's box moved. If no region can be found, or every boundary object was erased, the hatch keeps its shape and stops following.
- **The hatch changed on its own** (moved, stretched, copied or new): it stays associative only while it still covers the same region its boundary gives.

The updates are recorded in the same transaction, so one undo reverts the edit and the hatch together.

**Per-viewport layer freeze.** A viewport holds a list of layer handles frozen in it only, set with `VPLAYER` (wildcards; the current, all, or a picked viewport) or with the layer manager's "VP Freeze" column in MSPACE. Drawing through a viewport, on screen or in plots, skips objects on those layers. In DXF the list is VIEWPORT code 341, pointing to LAYER handles; on reading, those are mapped to the new layers.

**Plot style tables.** Plotting maps each object's palette color and lineweight to an ink and a pen width, as a CAD program's color-dependent (.ctb) table does. The choices are None (colors as drawn, with white printing black), Monochrome, Grayscale (the luminance 0.299 R + 0.587 G + 0.114 B), or Pens. Pens is the drawing's table, saved in the `.lwk` file and edited with `PENS`; for each color it gives an output color (or the object's own), a pen width (or the object's lineweight) and screening, which blends the ink toward white paper: c' = 255 − (255 − c)·s.

**Ordinate, baseline and continued dimensions.** An ordinate is the X or Y distance of a feature from the origin. Its leader runs along the perpendicular from the feature and jogs when its end is offset sideways, and the datum follows the leader direction unless one is chosen. DXF writes it as DIMENSION type 6 (+64 for X datum) with points 10, 13 and 14. DIMBASELINE and DIMCONTINUE start from the last linear, aligned or ordinate dimension, or a picked one:
- **Baseline:** keeps the first extension line and moves the dimension line outward by DIMDLI × DIMSCALE.
- **Continue:** starts at the previous second point on the same line.
- **Ordinates:** keep their leader ends level.

Each new dimension becomes the base for the next.

**Multileaders.** `DimKind::MLeader { lines, landing }` holds several leader lines, each from its arrow tip, meeting at one landing. From the landing a dogleg two arrow-lengths long runs away from the first tip, and the note (MTEXT) sits beyond it with its first line centred on the dogleg. `MLEADERADD` appends lines. In DXF each line is a LEADER, and the first one carries the note.

**BREAK, JOIN, LENGTHEN.** All three use the path parameters from TRIM:
- **BREAK** keeps the parts outside the two points. On a closed curve it keeps the part from the second point round to the first.
- **JOIN** handles three cases: collinear lines become their spanning line; arcs on one circle become the arc that leaves out the largest gap, or the full circle when there is none; anything else is chained end to end into a polyline, which is closed when its ends meet.
- **LENGTHEN** moves the end nearest the pick: lines along their direction, arcs by the change in angle (delta ÷ r), and polylines through their end segment (moved for a straight one, re-bulged for an arc).

**Autosave and recovery.** Every 5 minutes (`$LINEWORK_SAVETIME` overrides it), a drawing with changes newer than its last autosave is copied and written on a worker thread to the per-user recovery folder as `<name>.<pid>.autosave.lwk`. It is written to a temporary name and then renamed, with a `.txt` beside it naming the original file. Saving the drawing, or exiting cleanly (the app's `Drop`), deletes it. At start-up, autosaves whose process is no longer running are listed in a Drawing Recovery window. Recover opens one as an unsaved drawing pointing at its original file; Discard deletes it.

**Print preview.** PLOT builds the plot job (items in paper millimetres), then asks "Plot now? [Yes/Preview]". `PREVIEW` asks the same questions without the file name. The preview window draws the job's items on a white sheet at the window's scale: paths at their pen width, dots, fills (even-odd ones triangulated with their holes, nonzero pieces each on its own), and clip rectangles as nested clipping painters. It is the same job the PDF/SVG writers receive, and its Plot button writes it.

**Named views and groups.** A named view stores the visible window (center, width, height) and its space. The app publishes what the screen shows each frame for VIEW Save, and Restore fits that window exactly. In DXF views are VIEW table records (plan views; paper views flagged 1).

A group is a name and its member handles. Clicking or windowing any member selects the whole group. In DXF groups are GROUP objects in the ACAD_GROUP dictionary, members listed with 340, and each member names its group as a persistent reactor; ezdxf reports 0 errors and 0 fixes.

**External references.** XATTACH reads another drawing (`.lwk` or `.dxf`) and defines its model space as the block `NAME`. NAME is the file stem. Its layers are added as `NAME|layer` with their settings, and its blocks as `NAME|block`, with nested references renamed to match. The path is stored, relative paths resolving against the host's folder, along with the contents. XRELOAD, and opening the host, read the file again and redefine the block, so every reference updates; a missing file keeps the stored copy. Reloading doesn't mark the host as changed. In DXF the block carries flag 4 and its path in group 1.

**Raster images.** `Shape::Image` stores the file path (absolute) and a parallelogram: `pos`, the lower-left corner, with edges `u` along the bottom and `v` up the side. Any affine transform maps it exactly, and a mirror swaps in the far corner and flips `u` so the picture stays readable from the front, as CAD programs do. Selection, snapping and the frame use the four edges. On screen the file is decoded once (cached by path and modification time, at most 4096 px per side) into a texture drawn as a quad beneath everything else; a missing file shows a crossed frame. SVG embeds the file as base64 on a unit `<image>` with a matrix transform. PDF decodes it to RGB and writes one Flate-compressed image XObject per file, drawn with `cm`. DXF writes an `IMAGE` entity (insertion point, pixel vectors in groups 11/12, size in pixels) pointing to an `IMAGEDEF` object in the `ACAD_IMAGE_DICT` dictionary that holds the path.

**MATCHPROP.** Copies layer, color, linetype, linetype scale and lineweight from a source object to the selected objects. Between objects of the same kind it also copies the text style (text and MTEXT), the dimension style, and the hatch pattern, scale and angle.

## Leaders (implemented)

A leader is a dimension kind, `DimKind::Leader { points }`, with the note as the dimension's text (MTEXT codes allowed). It therefore shares the dimension machinery: the style supplies arrow size, text height and gap; graphics are cached and refreshed when the style changes; grips, MOVE and STRETCH work on its points.
- The graphics are the path, a solid arrowhead at the first point, and a horizontal landing one arrow-length long (unless the last segment is already horizontal).
- The note is laid out as MTEXT beside the landing, on the side the leader arrives from, with the middle of its first line level with the landing.
- DXF writes it as AutoCAD stores it: a LEADER entity (vertices, style, "with text" flag) whose 340 handle points to a separate MTEXT. On reading, model-space LEADERs are joined to their MTEXT by that handle, so the note comes back as part of the leader. ezdxf's auditor reports 0 errors.

## Algorithms for the next phases

GPU batching (wgpu) would only pay off well past 100k entities: tessellation is already cached per zoom level, and drawing is culled through the R-tree. Incremental `.lwk` saves would write only the entities changed since the last save (from the version stamps). With full saves at about 50 ms for 21k entities, they aren't needed yet.

## Roadmap

0. **Phase 0 — MVP:** done.
1. **Phase 1 — Drafting (done):**
   - ARC, PLINE (bulges), ELLIPSE, SPLINE, POINT, TEXT.
   - Intersection, perpendicular, tangent, quadrant and nearest snaps; polar tracking.
   - Grid snap (F9).
   - DXF read and write for those entities (writer upgraded to R2000).
   - Object snap tracking was added later (see *Editing additions*). Tab cycles overlapping snaps: `find_snaps` returns every candidate in rank order without duplicates, and the app passes a cycle index that resets when the mouse moves.
2. **Phase 2 — Editing (done):**
   - MOVE, COPY, ROTATE, SCALE, MIRROR, STRETCH, TRIM, EXTEND, OFFSET, FILLET, CHAMFER, ARRAY.
   - Grips and a properties palette.
   - `Affine2` transforms in the kernel.
   - STRETCH and MATCHPROP were added later (see *Editing additions*).
   - Deferred: CHAMFER on arcs, FILLET on ellipses and splines, EXTEND in edge mode, OFFSET self-intersection cleanup for polylines,.
3. **Phase 3 — Annotation and organization (done):**
   - MTEXT (TrueType via rustybuzz), HATCH, dimensions with DIMSTYLE, blocks and attributes.
   - Linetype patterns and lineweight display.
   - DXF writer upgraded to R2000+ (handles, BLOCK_RECORD, OBJECTS).
4. **Phase 4 — Layouts and plotting (done):** paper space, viewports (model→paper transform plus clipping), and plotting to PDF/SVG at a chosen scale through a vector plot-device trait shared with the screen renderer.
5. **Phase 5 — DWG and scale (done):**
   - DWG read and DWGOUT through LibreDWG's converters, run as a separate process.
   - Local HATCH boundary search, and cheaper undo/redo for large edits.
   - Later: GPU (wgpu) batching once drawings exceed ~100k entities; incremental `.lwk` saves.

## Known limitations

- Polylines have one constant width (no per-segment start/end widths); wide polylines are drawn as filled bands with mitered joins.
- MTEXT inline colors (`\C`, `\c`), tracking (`\T`), paragraph indents/tabs (`\p`) and per-paragraph alignment (`\A`) are kept but not displayed; columns aren't supported.
- Hatch associativity is kept in `.lwk` files; DXF export writes hatches as non-associative. A copy of a hatch made with COPY isn't associative. Fit-point-only spline edges in imported hatches are interpolated by us and may differ slightly from the source program's curve.
- Dimensions are not associative. Multileaders are written to DXF as LEADER entities sharing one MTEXT (AutoCAD's MULTILEADER entities in files we read are skipped). Ordinate dimensions measure from the world origin (there is no UCS). Leaders are straight (no spline path) and always have an arrowhead. Imported dimensions are redrawn with our style rules, so their look may differ while the measurement is the same.
- Layouts: viewports are rectangular (no clipping boundaries of other shapes); multi-page plots, and plot styles are color-dependent only (no named plot styles).
- The searchable text layer in PDFs is limited to the Windows-1252 character set (the visible glyphs are not).
- EXPLODE works one level at a time. Block definitions aren't part of undo (references are).
- Binary DXF isn't supported.
- DWG needs LibreDWG installed (its `dwg2dxf` and `dxf2dwg` programs). DWGOUT writes R2000 only, and LibreDWG calls its DWG writer experimental, so check important files in the program that will receive them. Conversion runs on a worker thread (the window stays usable and shows a spinner).
- A HATCH pick that encloses nothing, in the middle of a large dense drawing, still builds the whole drawing's planar graph (1.6 s at 21k objects).
- Text has no kerning, as in CAD programs. Big fonts (Asian `.shx`) are kept in styles but drawn with the fallback TrueType font. Per-text oblique angles and backwards/upside-down flags aren't modelled; the style's oblique angle applies.
- Typed angles for ELLIPSE arcs are measured from the X axis, not from the major axis.
- DXF output is validated with ezdxf's auditor, not yet in other CAD programs.
- FILLET works on lines, arcs and circles (and polyline corners between straight segments); CHAMFER on lines and polyline corners. Neither works on ellipses or splines.
- OFFSET of a polyline drops inverted straight segments but doesn't yet remove the loops some large inward offsets create.
- OFFSET of ellipses and splines gives a fitted spline (very close, not exact). Trimming a spline drops its fit points; its grips then become control points.
