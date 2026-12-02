# LineWork

A clean-room, open-source 2D CAD application written in Rust. It is command-line driven with precision input, object snaps and DXF interchange. Licensed GPL-3.0-or-later.

Built only from public documentation (the DXF reference), open standards and textbook geometry. It contains no third-party CAD code, assets, hatch patterns or linetype files. Its stroke fonts are built from the public-domain Hershey font data (see `crates/core/fonts/hershey/NOTICE`); TrueType fonts come from the operating system.

![An office plan in model space: brick-hatched walls, partition, table, desk, door swing and dimensions](docs/img/office-model.png)

| The same plan on an A3 layout, viewport at 4:1 | Plotted to PDF ([docs/examples/office.pdf](docs/examples/office.pdf)) |
|---|---|
| ![Layout](docs/img/office-layout.png) | ![PDF plot](docs/img/office-plot.png) |

## Status: Phase 5 (DWG and performance) complete

| Area | What works |
|---|---|
| Canvas | Wheel zoom about the cursor, middle-drag pan, middle double-click = zoom extents, adaptive grid with colored axes. Tessellation is cached per entity and zoom level. |
| Draw | `RECTANG` (Fillet, Width), `POLYGON` (Inscribed/Circumscribed, Edge), `DONUT`, `REVCLOUD` (rectangle or around a closed object), `DIVIDE` and `MEASURE` (points along a curve), `LINE`, `CIRCLE` (radius, Diameter, 2P, 3P), `ARC` (3-point, Start-Center-End/Angle, Center-Start-End/Angle, Start-End-Center/Angle/Radius), `PLINE` (lines and tangent arcs, Width, Close, Undo; wide polylines drawn and plotted as filled bands), `ELLIPSE` (axis or Center; elliptical Arc), `SPLINE` (through fit points, or by control vertices via Method; Close), `POINT`, `TEXT` (13 justifications, multi-line, `%%d %%p %%c`) |
| Modify | `PEDIT` (lines and arcs convert; Close/Open, Join, Width, Decurve, Reverse), `MOVE`, `COPY` (multiple), `ROTATE` and `SCALE` (Copy, Reference), `MIRROR` (keep or erase the source; text stays readable), `STRETCH` (crossing window: points inside move, arcs keep their bow, dimensions re-measure), `MATCHPROP`, `BREAK` (between two points, or split at one), `JOIN` (collinear lines, arcs of one circle, touching chains → polyline), `LENGTHEN` (DElta/Percent/Total), `ARRAY` (Rectangular, Polar), `ARRAYPATH` (along a curve, aligned or not), `OFFSET` (distance or Through; lines, arcs, circles, polylines with arcs, and ellipses/splines as fitted splines), `TRIM` and `EXTEND` (quick mode or chosen edges; work on every curve type; Undo inside the command), `FILLET` (any two of lines, arcs and circles, or every corner of a Polyline; radius 0 joins them) and `CHAMFER` (two lines or polyline corners), `ERASE` |
| Annotation | `TABLE` (title, column widths, rows of `|`-separated cells; grouped lines and cell text), `MTEXT` (wrapping paragraph text, 9 attachment points; inline fonts, bold/italic, heights, width factors, slant, underline/overline/strike-through and stacked fractions are displayed), `TEXTEDIT`/double-click editing, `HATCH` (pick internal points with automatic island detection, or select closed objects; solid or pattern; Pattern/sCale/Angle; associative: the hatch follows STRETCH, MOVE and grip edits of its boundary), dimensions `DIMLINEAR` (automatic horizontal/vertical or rotated), `DIMALIGNED`, `DIMANGULAR` (two lines, arc, circle or three points), `DIMRADIUS`, `DIMDIAMETER`, `DIMORDINATE`, `DIMBASELINE` and `DIMCONTINUE` (chains, stacked by `DIMDLI`), leaders with notes (`QLEADER`), multileaders (`MLEADER`, more arrows with `MLEADERADD`), dimension styles (Dimension Style dialog, `DIMSTYLE`, `DIMSCALE`, `DIMASZ`, `DIMTXT`, `DIMDEC`…; changing a style updates its dimensions) |
| Fonts and text styles | Text Style dialog (Format menu), `STYLE` and a toolbar style list. **Stroke fonts** named like the classic CAD `.shx` fonts (`txt`, `simplex`, `romans`, `romand`, `romant`, `italic`, `greeks`, `scripts`…) are built from the Hershey fonts those fonts descend from. **TrueType fonts** (`arial.ttf`, `times.ttf`…) are loaded from the system, with metric-compatible substitutes (Liberation, Arimo/Tinos, Carlito) when the original isn't installed. Width factor, oblique angle and fixed height work. Text is drawn and plotted as its real glyphs; PDFs keep an invisible text layer so they stay searchable. |
| Blocks | Raster images (`IMAGEATTACH`: a PNG or JPEG under the drawing, placed by corner, width and rotation; moved, rotated, scaled and stretched like any object; plotted into PDF and SVG; DXF `IMAGE`/`IMAGEDEF`), external references (`XATTACH`, `XRELOAD`, `XDETACH`: another drawing as a live block with `NAME|layer` layers, reloaded on open), `BLOCK` (selection becomes a reference; redefining updates all references), `INSERT` with preview and attribute prompts, `ATTDEF`, `EXPLODE`, attribute editing; nested blocks; non-uniform scale (circles become ellipses exactly); snapping and picking inside block references |
| Linetypes and properties | Built-in linetypes (own definitions) and DXF-loaded patterns, per-object linetype and scale, `LTSCALE`, lineweight display (LWT), Properties palette (Ctrl+1) for layer, color, linetype, lineweight and scale of the selection or of new objects, with editable geometry (radius, length/angle, text, heights, width, block scale/rotation, dimension text); Quick Properties (QP) beside the selection |
| Layouts and plotting | Model / layout tabs (right-click to rename or delete, + to add), paper sizes A4–A0, Letter, Tabloid; `MVIEW` viewports showing model space at a scale (`VPSCALE` 1:50 style, `VPCENTER`); double-click inside a viewport to draw and edit model space through it (wheel/middle-drag zoom and pan that viewport), double-click outside to return to paper; layers can be frozen in single viewports (`VPLAYER`, or the VP Freeze column of the layer manager in MSPACE); `PLOT` model space (paper, orientation, scale or Fit) or a layout 1:1 to **PDF** or **SVG** (with an optional print preview, also `PREVIEW`; or the Plot dialog, Ctrl+P), with lineweights, linetypes, fills, text and per-viewport clipping; plot style tables: None, Monochrome, Grayscale, or the drawing's own pen table (`PENS`: per color the printed color, pen width and screening) |
| Grips | Selected objects show grips (ends, midpoints, centers, quadrants, vertices, axis ends, fit/control points). Click a grip to stretch it; objects sharing that point move together. Enter/Space cycles the grip mode: STRETCH → MOVE → ROTATE → SCALE → MIRROR (about the grip, on the whole selection), with Base point and Copy (multiple) options. |
| Other commands | Named views (`VIEW` Save/Restore/Delete), groups (`GROUP`, `UNGROUP`; picking a member selects the group), `ZOOM` (Extents/Window), `U`/`UNDO`/`REDO`, `LAYER`, `CLAYER`, `SNAP`, `POLARANG`, `OSNAP`, `NEW`/`OPEN`/`SAVE`/`SAVEAS`/`DXFOUT`/`DWGOUT`, `HELP` |
| Input | `x,y` · `@dx,dy` · `d<angle` · `@d<angle` · direct distance (a bare number goes along the cursor/polar direction) · keywords by prefix or capital letters · one-shot snap overrides (`END`, `MID`, `TAN`…) · Enter/Space repeats the last command · ↑/↓ recall |
| Object snaps (F3) | Endpoint, Midpoint, Center, Node, Quadrant, Intersection, Insertion, Perpendicular, Tangent, Nearest. They work on every curve type, splines and ellipses included. Tab cycles through overlapping snaps. |
| Drafting aids | Dynamic input (F12: the prompt, your typing and the live distance/angle from the base point at the cursor). Object snap tracking (F11: rest on a snap point to acquire it; dotted alignment paths and their crossings, also with the polar/ortho ray from the base point), ortho (F8), polar tracking with a chosen increment (F10), grid snap (F9), grid display (F7), and a Drafting Settings dialog. Settings are saved with the drawing. |
| Inquiry | `ID`, `DIST` (distance, angle, deltas), `AREA` (picked points or a closed object; arcs exact), `LIST` (type, layer, handle, geometry, length or area) |
| Selection | Pick, window (drag left→right), crossing (drag right→left), Shift to remove, Esc to clear, Del to erase, rollover highlight. At Select objects prompts: `ALL`, `L` (last), `P` (previous). Commands accept a pre-made selection (pickfirst). |
| Layers | Color, linetype name, lineweight, on/off, freeze, lock, plot; rename/new/delete; all undoable |
| Files | Autosave every 5 minutes with drawing recovery after a crash. Native `.lwk` (SQLite, atomic save, bit-exact; v1 files still open). DXF import: ASCII R12 to current, UTF-8 or Windows-1252, mirrored-OCS entities converted; blocks, attributes, hatches (all boundary edge types), dimensions, MTEXT, SOLID. DXF export: R2000 with handles, tables, blocks, anonymous dimension blocks and lineweights; ezdxf's auditor reports 0 errors. **DWG:** opened, and exported with `DWGOUT`, through [LibreDWG](https://www.gnu.org/software/libredwg/)'s `dwg2dxf` and `dxf2dwg`, which must be installed separately. They run as a separate process, so a file that crashes the converter can't crash LineWork. |

| Tangent snap (typed `TAN` override) | Polar tracking at 45° |
|---|---|
| ![Tangent snap](docs/img/tangent-snap.png) | ![Polar tracking](docs/img/polar-tracking.png) |
| **Grip stretch of a shared corner** | **TRIM, FILLET Polyline and OFFSET** |
| ![Grip stretch](docs/img/grip-stretch.png) | ![Trim, fillet, offset](docs/img/trim-fillet-offset.png) |
| **Dimensions** | **HATCH: pick point with island, two patterns** |
| ![Dimensions](docs/img/dimensions.png) | ![Hatch](docs/img/hatch.png) |
| **Block references, non-uniform scale and attributes** | **Linetypes and the Properties palette** |
| ![Blocks](docs/img/blocks.png) | ![Linetypes](docs/img/linetypes-properties.png) |
| **Ordinate dimensions and a baseline stack** | **A multileader with three arrows** |
| ![Ordinate and baseline dimensions](docs/img/ordinate-baseline.png) | ![Multileader](docs/img/mleader.png) |
| **TABLE: a door schedule** | **RECTANG with fillets, POLYGON, DONUT, REVCLOUD and LIST** |
| ![Table](docs/img/table.png) | ![Draw tools](docs/img/draw-tools.png) |
| **Dynamic input at the cursor** | **Quick Properties beside the selection** |
| ![Dynamic input](docs/img/dynamic-input.png) | ![Quick Properties](docs/img/quick-properties.png) |
| **Object snap tracking: two acquired endpoints, cursor locked to where their paths cross** | **Drawing in model space through a layout viewport (MSPACE)** |
| ![OTRACK](docs/img/otrack.png) | ![MSPACE](docs/img/mspace.png) |
| **Fonts: TrueType (filled) and stroke fonts, width factor and oblique** | **Formatted MTEXT (file made by ezdxf)** |
| ![Fonts](docs/img/fonts.png) | ![MTEXT formatting](docs/img/mtext-formatting.png) |
| **A layout with a viewport** | **The same layout plotted to PDF (rendered by poppler)** |
| ![Layout](docs/img/layout.png) | ![PDF plot](docs/img/plot-pdf.png) |

## Download

Ready-to-run builds for Linux, Windows and macOS are attached to each [GitHub release](../../releases). Unpack the archive and run `linework` (`linework.exe` on Windows). On Linux the usual windowing libraries are needed (see below).

Maintainers: push a tag such as `v0.6.0`, or open the repository's Actions tab, choose **Release**, then **Run workflow** and type the version. The workflow tests, builds and publishes the archives.

## Build and run

```bash
cargo run --release -p linework
```

```bash
cargo run --release -p linework -- path/to/drawing.dxf
```

```bash
cargo test --workspace
```

On Linux the runtime needs the usual windowing libraries, e.g. `libxkbcommon-x11-0` and a Vulkan or GL driver. To build without native file dialogs, use `--no-default-features`; File menu items then fall back to typed paths on the command line.

DWG files need LibreDWG's command-line tools (GPL-3.0, like LineWork). Many Linux distributions and Homebrew package them; otherwise build them from the LibreDWG release tarball. LineWork looks for `dwg2dxf` and `dxf2dwg` in `$LINEWORK_LIBREDWG`, then on `PATH`, then next to its own executable:

```bash
LINEWORK_LIBREDWG=/opt/libredwg/bin cargo run --release -p linework -- drawing.dwg
```

Benchmark: release build, 21,390 mixed entities (splines, ellipses, polylines with arcs, text, blocks, dimensions, hatches):
- flattening everything takes 44 ms, which happens once per zoom level thanks to the cache;
- one object snap with all ten modes takes about 0.07 ms;
- window-selecting everything takes 92 ms, moving it 210 ms, and undo or redo 29 ms;
- a HATCH pick inside a loop takes 7 ms;
- native save and load take 50 ms each.

```bash
cargo test --release -p linework-core perf_10k -- --ignored --nocapture
```

## Layout

```
crates/core   linework-core: no GUI dependencies, fully unit-tested
  dwg.rs        DWG through LibreDWG's converters (child process, timeout, temp files)
  geom.rs       f64 basics: vectors, boxes, line/line, line/circle, circle/circle
  nurbs.rs      B-spline evaluation, flattening, interpolation, knot insertion, split/join
  curve.rs      Prim (segment, arc, elliptical arc, spline): closest point, bbox,
                intersections, perpendicular/tangent points, bulge math
  shape.rs      entity shapes → prims; snap points; text box model
  model.rs      entities, layers, drawing database, color palette
  spatial.rs    R*-tree over entity bounding boxes
  document.rs   live document: transactions, undo/redo, pick, window/crossing, edit stamps
  snap.rs       object snaps, ortho, polar tracking, grid snap, drafting settings
  coords.rs     coordinate grammar
  command.rs    prompts (point/distance/angle/selection/text) and the processor
  commands.rs   LINE, CIRCLE, ERASE, ZOOM, UNDO, settings and file commands
  draw_cmds.rs  ARC, PLINE, ELLIPSE, SPLINE, POINT, TEXT
  xform.rs      similarity transforms (move/rotate/scale/mirror) and grip editing
  edit.rs       path parameters, TRIM, EXTEND, OFFSET, FILLET, CHAMFER geometry
  modify_cmds.rs  MOVE … CHAMFER commands and the grip-stretch command
  linetype.rs   linetype patterns and dashing
  mtext.rs      MTEXT format codes, wrapping, layout
  block.rs      block definitions, references, expansion, general affine transforms
  block_cmds.rs BLOCK, INSERT, ATTDEF, EXPLODE
  hatch.rs      hatch patterns, clipping, boundary detection
  hatch_cmd.rs  HATCH
  dim.rs        dimension kinds, styles and generated graphics
  dim_cmds.rs   DIM* commands and style variables
  layout.rs     layouts, paper sizes, viewport transforms, scale parsing
  layout_cmds.rs LAYOUT, MVIEW, VPSCALE, VPCENTER, PLOT
  plot.rs       plot jobs and the SVG and PDF writers
  dxf.rs        DXF reader (R12–current) and R2000 writer
  store.rs      native SQLite format
crates/app    linework: eframe/egui shell (view, canvas, tessellation cache, panels)
docs/DESIGN.md  architecture, algorithms and roadmap
```

See [docs/COMMANDS.md](docs/COMMANDS.md) for every command, alias, input form and shortcut, and [docs/DESIGN.md](docs/DESIGN.md) for the architecture, algorithms and roadmap.
