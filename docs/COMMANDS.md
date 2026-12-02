# LineWork command reference

Generated from the program's command table (`crates/core/src/commands.rs`); `HELP` prints the same list.

Type a command or its alias at the command line and press Enter or Space. Enter or Space on an empty line repeats the last command.

## Commands

| Command (alias) | What it does |
|---|---|
| `LINE (L)` | Draw straight line segments |
| `CIRCLE (C)` | Circle by center/radius, Diameter, 2P or 3P |
| `ARC (A)` | 3-point, Start/Center/End, Angle, Radius variants |
| `PLINE (PL)` | Polyline with line and tangent-arc segments |
| `ELLIPSE (EL)` | Ellipse or elliptical Arc, by axis or Center |
| `SPLINE (SPL)` | Spline through fit points, or by control vertices (Method) |
| `POINT (PO)` | Point object |
| `RECTANG (REC)` | Rectangle from two corners as a closed polyline; Fillet rounds corners, Width |
| `POLYGON (POL)` | Regular polygon: sides, center, Inscribed/Circumscribed radius; or by Edge |
| `DONUT (DO)` | Filled ring or disc: inside and outside diameters, then centers |
| `REVCLOUD (RC)` | Revision cloud from two corners, or around a closed Object; Arc length |
| `DIVIDE (DIV), MEASURE (ME)` | Points splitting a curve into N parts, or every given length |
| `PEDIT (PE)` | Edit a polyline (lines/arcs convert): Close/Open, Join, Width, Decurve, Reverse |
| `ID, DIST (DI)` | Coordinates of a point; distance, angle and deltas between two points |
| `AREA (AA)` | Area and perimeter of picked points or of a closed Object |
| `LIST (LI)` | Type, layer, handle and geometry of the selected objects |
| `TEXT (DT)` | Single-line text; Justify; %%d %%p %%c codes |
| `MTEXT (T, MT)` | Paragraph text in a box (wraps to its width) |
| `TABLE (TB)` | Table from a title, column widths, row height and rows of \|-separated cells; grouped |
| `TEXTEDIT (ED)` | Edit text contents (or double-click a text object) |
| `STYLE (ST)` | Create or change a text style: font (TrueType or SHX), height, width, oblique angle |
| `SNAP (SN)` | Grid snap spacing / ON / OFF (F9) |
| `POLARANG` | Polar tracking increment in degrees (F10 toggles) |
| `OSNAP (OS)` | Drafting settings: object snap modes (F3 toggles) |
| `PROPERTIES (PR)` | Properties palette (Ctrl+1): layer, color, linetype, lineweight |
| `LTSCALE (LTS)` | Global linetype scale |
| `ERASE (E)` | Delete selected objects |
| `HATCH (H)` | Pick internal points or select closed objects; Pattern/sCale/Angle |
| `LAYOUT (LO)` | New/Rename/Delete/Set layouts; Paper size and orientation |
| `MVIEW (MV)` | Viewport on a layout (two corners or Fit) |
| `PENS` | Pen table for plotting: per color the printed color, pen width and screening (PLOT style Pens) |
| `VPLAYER` | Freeze or thaw layers in the current, a picked, or all viewports only |
| `VPSCALE, VPCENTER` | Viewport scale (1:50…) / recenter by picking inside it |
| `PLOT` | Model space (paper, orientation, scale or Fit) or the current layout to PDF/SVG |
| `PREVIEW (PRE)` | Show the plot on its sheet (paper, scale, plot style) before writing it |
| `DIMLINEAR (DLI)` | Horizontal/vertical (automatic) or rotated linear dimension |
| `DIMALIGNED (DAL)` | Dimension parallel to the two points |
| `DIMANGULAR (DAN)` | Angle between lines, of an arc, on a circle, or by 3 points |
| `DIMRADIUS (DRA), DIMDIAMETER (DDI)` | Radius / diameter of an arc or circle |
| `DIMORDINATE (DOR)` | X or Y coordinate of a feature on a leader (Xdatum/Ydatum) |
| `DIMBASELINE (DBA), DIMCONTINUE (DCO)` | Chain dimensions from the last one: stacked by DIMDLI, or end to end |
| `MLEADER (MLD)` | Multileader: arrowhead, landing, then the note; MLEADERADD (MLA) adds arrowheads |
| `QLEADER (LE)` | Leader: arrow point, more points, Enter, then the note line by line |
| `DIMSTYLE (D)` | Make a style current or create one; DIMSCALE, DIMASZ, DIMTXT, DIMDEC… |
| `BLOCK (B)` | Define a block from objects (they become a reference) |
| `INSERT (I)` | Place a block: point, scale, rotation, attribute values |
| `ATTDEF (ATT)` | Attribute definition (tag, prompt, default) |
| `EXPLODE (X)` | Blocks into their objects (one level), polylines into lines/arcs |
| `XATTACH (XA), XRELOAD, XDETACH` | External reference: another drawing (.lwk/.dxf) as a live block; reload or detach |
| `IMAGEATTACH (IAT)` | Raster image (PNG/JPEG) under the drawing: file, lower-left corner, width, rotation |
| `VIEW (V)` | Named views: Save the current view, Restore, Delete, ? to list |
| `GROUP (G), UNGROUP` | Name a selection as a group (picking one member selects all); UNGROUP dissolves it |
| `MOVE (M), COPY (CO)` | Base point → second point (COPY repeats) |
| `BREAK (BR)` | Remove the part of an object between two points, or split it at one (@) |
| `JOIN (J)` | Join collinear lines, arcs of one circle, or touching lines/arcs/polylines into one |
| `LENGTHEN (LEN)` | Show a length, or change it by DElta, Percent or to a Total at the picked end |
| `STRETCH (S)` | Crossing window: points inside move, objects fully inside move whole |
| `MATCHPROP (MA)` | Copy layer, color, linetype, lineweight (and text/dim style, hatch pattern) from one object to others |
| `ROTATE (RO)` | Angle, Copy, or Reference angle → new angle |
| `SCALE (SC)` | Factor, Copy, or Reference length → new length |
| `MIRROR (MI)` | Mirror line; optionally erase the source |
| `ARRAYPATH` | Copies of the selection evenly along a path curve, optionally aligned to it |
| `ARRAY (AR)` | Rectangular (rows × columns) or Polar (items, fill angle) |
| `OFFSET (O)` | Parallel copy at a distance or Through a point |
| `TRIM (TR), EXTEND (EX)` | Quick mode uses every object; cuTting/Boundary to choose |
| `FILLET (F), CHAMFER (CHA)` | Two lines, or every corner of a Polyline |
| `ZOOM (Z)` | Extents or Window |
| `U / UNDO` | Undo the last command / several commands |
| `REDO` | Redo |
| `LAYER (LA)` | Open the layer manager |
| `CLAYER` | Set the current layer by name |
| `NEW, OPEN, SAVE, SAVEAS` | Native .lwk files (OPEN also reads .dxf and, with LibreDWG, .dwg) |
| `DXFOUT` | Export a DXF copy |
| `DWGOUT` | Export a DWG (R2000) copy through LibreDWG's dxf2dwg |

## Aliases

| Alias | Command |
|---|---|
| `A` | `ARC` |
| `AA` | `AREA` |
| `AR` | `ARRAY` |
| `ATT` | `ATTDEF` |
| `B` | `BLOCK` |
| `BH` | `HATCH` |
| `BR` | `BREAK` |
| `C` | `CIRCLE` |
| `CHA` | `CHAMFER` |
| `CO` | `COPY` |
| `CP` | `COPY` |
| `D` | `DIMSTYLE` |
| `DAL` | `DIMALIGNED` |
| `DAN` | `DIMANGULAR` |
| `DBA` | `DIMBASELINE` |
| `DCO` | `DIMCONTINUE` |
| `DDEDIT` | `TEXTEDIT` |
| `DDI` | `DIMDIAMETER` |
| `DI` | `DIST` |
| `DIV` | `DIVIDE` |
| `DLI` | `DIMLINEAR` |
| `DO` | `DONUT` |
| `DOR` | `DIMORDINATE` |
| `DOUGHNUT` | `DONUT` |
| `DRA` | `DIMRADIUS` |
| `DS` | `OSNAP` |
| `DSETTINGS` | `OSNAP` |
| `DST` | `DIMSTYLE` |
| `DT` | `TEXT` |
| `DXFIN` | `OPEN` |
| `E` | `ERASE` |
| `ED` | `TEXTEDIT` |
| `EL` | `ELLIPSE` |
| `EX` | `EXTEND` |
| `F` | `FILLET` |
| `G` | `GROUP` |
| `H` | `HATCH` |
| `I` | `INSERT` |
| `IAT` | `IMAGEATTACH` |
| `J` | `JOIN` |
| `L` | `LINE` |
| `LA` | `LAYER` |
| `LE` | `QLEADER` |
| `LEAD` | `QLEADER` |
| `LEN` | `LENGTHEN` |
| `LI` | `LIST` |
| `LO` | `LAYOUT` |
| `LS` | `LIST` |
| `LTS` | `LTSCALE` |
| `M` | `MOVE` |
| `MA` | `MATCHPROP` |
| `ME` | `MEASURE` |
| `MI` | `MIRROR` |
| `MLA` | `MLEADERADD` |
| `MLD` | `MLEADER` |
| `MT` | `MTEXT` |
| `MV` | `MVIEW` |
| `O` | `OFFSET` |
| `OS` | `OSNAP` |
| `PE` | `PEDIT` |
| `PL` | `PLINE` |
| `PO` | `POINT` |
| `POL` | `POLYGON` |
| `PR` | `PROPERTIES` |
| `PRE` | `PREVIEW` |
| `PRINT` | `PLOT` |
| `QSAVE` | `SAVE` |
| `RC` | `REVCLOUD` |
| `REC` | `RECTANG` |
| `RECTANGLE` | `RECTANG` |
| `RO` | `ROTATE` |
| `S` | `STRETCH` |
| `SC` | `SCALE` |
| `SN` | `SNAP` |
| `SPL` | `SPLINE` |
| `ST` | `STYLE` |
| `T` | `MTEXT` |
| `TB` | `TABLE` |
| `TR` | `TRIM` |
| `TX` | `TEXT` |
| `V` | `VIEW` |
| `X` | `EXPLODE` |
| `XA` | `XATTACH` |
| `Z` | `ZOOM` |

## Point input

| Typed | Meaning |
|---|---|
| `x,y` | Absolute coordinates |
| `@dx,dy` | Relative to the last point |
| `d<angle` | Polar from the origin (degrees, counter-clockwise from +X) |
| `@d<angle` | Polar from the last point |
| a bare number | Direct distance entry: that far toward the cursor (along the ortho/polar/tracking direction) |
| `END`, `MID`, `CEN`, `NOD`, `QUA`, `INT`, `INS`, `PER`, `TAN`, `NEA` | One-shot object snap for the next point |
| keywords | The capital letters shown in `[...]` (for example `C` for `Close`) or any unambiguous prefix |

## Keys and mouse

| Key / action | Effect |
|---|---|
| F3 / F7 / F8 / F9 / F10 / F11 / F12 | Object snap / grid / ortho / grid snap / polar tracking / object snap tracking / dynamic input |
| Tab | Cycle overlapping object snaps |
| Esc | Cancel the command, or clear the selection |
| Delete | Erase the selection |
| Ctrl+Z / Ctrl+Y / Ctrl+S / Ctrl+P / Ctrl+1 | Undo / redo / save / Plot dialog / Properties |
| Wheel / middle drag / middle double-click | Zoom about the cursor / pan / zoom extents |
| Drag left→right / right→left | Window / crossing selection (Shift removes) |
| Click a grip | Stretch it; Enter or Space cycles MOVE, ROTATE, SCALE, MIRROR |
| Double-click text | Edit it |
| Double-click inside a layout viewport / outside it | Model space through the viewport / back to paper |
