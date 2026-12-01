# LineWork

A clean-room, open-source 2D CAD application written in Rust. It is command-line driven with precision input, object snaps and DXF interchange. Licensed GPL-3.0-or-later.

Built only from public documentation (the DXF reference), open standards and textbook geometry. It contains no third-party CAD code, assets, fonts, hatch patterns or linetype files.

![Midpoint snap while drawing a line](docs/img/snap-midpoint.png)

## Status: Phase 0 (MVP)

| Area | What works |
|---|---|
| Canvas | Wheel zoom about the cursor, middle-drag pan, middle double-click = zoom extents, adaptive grid with colored axes |
| Commands | `LINE` (Undo/Close), `CIRCLE` (center-radius, Diameter, 2P, 3P), `ERASE`, `ZOOM` (Extents/Window), `U`/`UNDO`/`REDO`, `LAYER`, `CLAYER`, `NEW`/`OPEN`/`SAVE`/`SAVEAS`/`DXFOUT`, `HELP` |
| Input | `x,y` · `@dx,dy` · `d<angle` · `@d<angle` · direct distance (a bare number goes along the cursor direction) · keywords by prefix or capital letters · Enter/Space repeats the last command · ↑/↓ recall |
| Precision aids | Endpoint / Midpoint / Center object snaps (F3), Ortho (F8), Grid (F7) |
| Selection | Pick, window (drag left→right), crossing (drag right→left), Shift to remove, Esc to clear, Del to erase, rollover highlight |
| Layers | Color, linetype name, lineweight, on/off, freeze, lock, plot; rename/new/delete; all undoable |
| Files | Native `.lwk` (SQLite, atomic save) · DXF import (R12 to current, ASCII) · DXF export (R12) |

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

## Layout

```
crates/core   linework-core: no GUI dependencies, fully unit-tested
  geom.rs       f64 kernel: vectors, boxes, distances, intersections
  model.rs      entities, layers, drawing database, color palette
  spatial.rs    R*-tree over entity bounding boxes
  document.rs   live document: transactions, undo/redo, pick, window/crossing
  snap.rs       object snaps, ortho, point resolution
  coords.rs     coordinate grammar
  command.rs    prompts and the command processor
  commands.rs   LINE, CIRCLE, ERASE, ZOOM, UNDO, file commands
  dxf.rs        DXF reader/writer
  store.rs      native SQLite format
crates/app    linework: eframe/egui shell (view transform, canvas, panels)
docs/DESIGN.md  architecture, algorithms and roadmap
```

See [docs/DESIGN.md](docs/DESIGN.md) for the architecture, algorithms and roadmap.
