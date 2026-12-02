//! MVP command implementations and the command registry.

use crate::command::{Command, Ctx, Input, Prompt, Request, Step};
use crate::document::Document;
use crate::geom::{circle_from_3_points, v2, Aabb, Vec2};
use crate::model::{Handle, Shape};
use crate::modify_cmds::{ArrayCmd, FilletCmd, OffsetCmd, TransformCmd, TrimExtendCmd, XKind};
use std::path::PathBuf;

const ALIASES: &[(&str, &str)] = &[
    ("L", "LINE"),
    ("A", "ARC"),
    ("PL", "PLINE"),
    ("EL", "ELLIPSE"),
    ("SPL", "SPLINE"),
    ("PO", "POINT"),
    ("DT", "TEXT"),
    ("MT", "MTEXT"),
    ("T", "MTEXT"),
    ("ED", "TEXTEDIT"),
    ("TB", "TABLE"),
    ("ST", "STYLE"),
    ("DDEDIT", "TEXTEDIT"),
    ("TX", "TEXT"),
    ("SN", "SNAP"),
    ("M", "MOVE"),
    ("V", "VIEW"),
    ("XA", "XATTACH"),
    ("IAT", "IMAGEATTACH"),
    ("G", "GROUP"),
    ("S", "STRETCH"),
    ("BR", "BREAK"),
    ("J", "JOIN"),
    ("LEN", "LENGTHEN"),
    ("MA", "MATCHPROP"),
    ("B", "BLOCK"),
    ("REC", "RECTANG"),
    ("RECTANGLE", "RECTANG"),
    ("POL", "POLYGON"),
    ("DO", "DONUT"),
    ("DOUGHNUT", "DONUT"),
    ("RC", "REVCLOUD"),
    ("DIV", "DIVIDE"),
    ("ME", "MEASURE"),
    ("PE", "PEDIT"),
    ("DI", "DIST"),
    ("AA", "AREA"),
    ("LI", "LIST"),
    ("LS", "LIST"),
    ("H", "HATCH"),
    ("MV", "MVIEW"),
    ("LO", "LAYOUT"),
    ("PRINT", "PLOT"),
    ("PRE", "PREVIEW"),
    ("DLI", "DIMLINEAR"),
    ("DAL", "DIMALIGNED"),
    ("DAN", "DIMANGULAR"),
    ("DRA", "DIMRADIUS"),
    ("DOR", "DIMORDINATE"),
    ("DBA", "DIMBASELINE"),
    ("DCO", "DIMCONTINUE"),
    ("LE", "QLEADER"),
    ("MLD", "MLEADER"),
    ("MLA", "MLEADERADD"),
    ("LEAD", "QLEADER"),
    ("DDI", "DIMDIAMETER"),
    ("D", "DIMSTYLE"),
    ("DST", "DIMSTYLE"),
    ("BH", "HATCH"),
    ("I", "INSERT"),
    ("ATT", "ATTDEF"),
    ("X", "EXPLODE"),
    ("CO", "COPY"),
    ("CP", "COPY"),
    ("RO", "ROTATE"),
    ("SC", "SCALE"),
    ("MI", "MIRROR"),
    ("AR", "ARRAY"),
    ("O", "OFFSET"),
    ("TR", "TRIM"),
    ("EX", "EXTEND"),
    ("F", "FILLET"),
    ("CHA", "CHAMFER"),
    ("OS", "OSNAP"),
    ("PR", "PROPERTIES"),
    ("LTS", "LTSCALE"),
    ("DS", "OSNAP"),
    ("DSETTINGS", "OSNAP"),
    ("C", "CIRCLE"),
    ("E", "ERASE"),
    ("Z", "ZOOM"),
    ("LA", "LAYER"),
    ("DXFIN", "OPEN"),
    ("QSAVE", "SAVE"),
];

const COMMANDS: &[(&str, &str)] = &[
    ("LINE (L)", "Draw straight line segments"),
    ("CIRCLE (C)", "Circle by center/radius, Diameter, 2P or 3P"),
    ("ARC (A)", "3-point, Start/Center/End, Angle, Radius variants"),
    ("PLINE (PL)", "Polyline with line and tangent-arc segments"),
    ("ELLIPSE (EL)", "Ellipse or elliptical Arc, by axis or Center"),
    ("SPLINE (SPL)", "Spline through fit points, or by control vertices (Method)"),
    ("POINT (PO)", "Point object"),
    ("RECTANG (REC)", "Rectangle from two corners as a closed polyline; Fillet rounds corners, Width"),
    ("POLYGON (POL)", "Regular polygon: sides, center, Inscribed/Circumscribed radius; or by Edge"),
    ("DONUT (DO)", "Filled ring or disc: inside and outside diameters, then centers"),
    ("REVCLOUD (RC)", "Revision cloud from two corners, or around a closed Object; Arc length"),
    ("DIVIDE (DIV), MEASURE (ME)", "Points splitting a curve into N parts, or every given length"),
    ("PEDIT (PE)", "Edit a polyline (lines/arcs convert): Close/Open, Join, Width, Decurve, Reverse"),
    ("ID, DIST (DI)", "Coordinates of a point; distance, angle and deltas between two points"),
    ("AREA (AA)", "Area and perimeter of picked points or of a closed Object"),
    ("LIST (LI)", "Type, layer, handle and geometry of the selected objects"),
    ("TEXT (DT)", "Single-line text; Justify; %%d %%p %%c codes"),
    ("MTEXT (T, MT)", "Paragraph text in a box (wraps to its width)"),
    ("TABLE (TB)", "Table from a title, column widths, row height and rows of |-separated cells; grouped"),
    ("TEXTEDIT (ED)", "Edit text contents (or double-click a text object)"),
    ("STYLE (ST)", "Create or change a text style: font (TrueType or SHX), height, width, oblique angle"),
    ("SNAP (SN)", "Grid snap spacing / ON / OFF (F9)"),
    ("POLARANG", "Polar tracking increment in degrees (F10 toggles)"),
    ("OSNAP (OS)", "Drafting settings: object snap modes (F3 toggles)"),
    ("PROPERTIES (PR)", "Properties palette (Ctrl+1): layer, color, linetype, lineweight"),
    ("LTSCALE (LTS)", "Global linetype scale"),
    ("ERASE (E)", "Delete selected objects"),
    ("HATCH (H)", "Pick internal points or select closed objects; Pattern/sCale/Angle"),
    ("LAYOUT (LO)", "New/Rename/Delete/Set layouts; Paper size and orientation"),
    ("MVIEW (MV)", "Viewport on a layout (two corners or Fit)"),
    ("PENS", "Pen table for plotting: per color the printed color, pen width and screening (PLOT style Pens)"),
    ("VPLAYER", "Freeze or thaw layers in the current, a picked, or all viewports only"),
    ("VPSCALE, VPCENTER", "Viewport scale (1:50…) / recenter by picking inside it"),
    ("PLOT", "Model space (paper, orientation, scale or Fit) or the current layout to PDF/SVG"),
    ("PREVIEW (PRE)", "Show the plot on its sheet (paper, scale, plot style) before writing it"),
    ("DIMLINEAR (DLI)", "Horizontal/vertical (automatic) or rotated linear dimension"),
    ("DIMALIGNED (DAL)", "Dimension parallel to the two points"),
    ("DIMANGULAR (DAN)", "Angle between lines, of an arc, on a circle, or by 3 points"),
    ("DIMRADIUS (DRA), DIMDIAMETER (DDI)", "Radius / diameter of an arc or circle"),
    ("DIMORDINATE (DOR)", "X or Y coordinate of a feature on a leader (Xdatum/Ydatum)"),
    ("DIMBASELINE (DBA), DIMCONTINUE (DCO)", "Chain dimensions from the last one: stacked by DIMDLI, or end to end"),
    ("MLEADER (MLD)", "Multileader: arrowhead, landing, then the note; MLEADERADD (MLA) adds arrowheads"),
    ("QLEADER (LE)", "Leader: arrow point, more points, Enter, then the note line by line"),
    ("DIMSTYLE (D)", "Make a style current or create one; DIMSCALE, DIMASZ, DIMTXT, DIMDEC…"),
    ("BLOCK (B)", "Define a block from objects (they become a reference)"),
    ("INSERT (I)", "Place a block: point, scale, rotation, attribute values"),
    ("ATTDEF (ATT)", "Attribute definition (tag, prompt, default)"),
    ("EXPLODE (X)", "Blocks into their objects (one level), polylines into lines/arcs"),
    (
        "XATTACH (XA), XRELOAD, XDETACH",
        "External reference: another drawing (.lwk/.dxf) as a live block; reload or detach",
    ),
    ("IMAGEATTACH (IAT)", "Raster image (PNG/JPEG) under the drawing: file, lower-left corner, width, rotation"),
    ("VIEW (V)", "Named views: Save the current view, Restore, Delete, ? to list"),
    ("GROUP (G), UNGROUP", "Name a selection as a group (picking one member selects all); UNGROUP dissolves it"),
    ("MOVE (M), COPY (CO)", "Base point → second point (COPY repeats)"),
    ("BREAK (BR)", "Remove the part of an object between two points, or split it at one (@)"),
    ("JOIN (J)", "Join collinear lines, arcs of one circle, or touching lines/arcs/polylines into one"),
    ("LENGTHEN (LEN)", "Show a length, or change it by DElta, Percent or to a Total at the picked end"),
    ("STRETCH (S)", "Crossing window: points inside move, objects fully inside move whole"),
    (
        "MATCHPROP (MA)",
        "Copy layer, color, linetype, lineweight (and text/dim style, hatch pattern) from one object to others",
    ),
    ("ROTATE (RO)", "Angle, Copy, or Reference angle → new angle"),
    ("SCALE (SC)", "Factor, Copy, or Reference length → new length"),
    ("MIRROR (MI)", "Mirror line; optionally erase the source"),
    ("ARRAYPATH", "Copies of the selection evenly along a path curve, optionally aligned to it"),
    ("ARRAY (AR)", "Rectangular (rows × columns) or Polar (items, fill angle)"),
    ("OFFSET (O)", "Parallel copy at a distance or Through a point"),
    ("TRIM (TR), EXTEND (EX)", "Quick mode uses every object; cuTting/Boundary to choose"),
    ("FILLET (F), CHAMFER (CHA)", "Two lines, or every corner of a Polyline"),
    ("ZOOM (Z)", "Extents or Window"),
    ("U / UNDO", "Undo the last command / several commands"),
    ("REDO", "Redo"),
    ("LAYER (LA)", "Open the layer manager"),
    ("CLAYER", "Set the current layer by name"),
    ("NEW, OPEN, SAVE, SAVEAS", "Native .lwk files (OPEN also reads .dxf and, with LibreDWG, .dwg)"),
    ("DXFOUT", "Export a DXF copy"),
    ("DWGOUT", "Export a DWG (R2000) copy through LibreDWG's dxf2dwg"),
];

pub fn resolve_alias(upper: &str) -> &str {
    ALIASES.iter().find(|(a, _)| *a == upper).map_or(upper, |(_, c)| c)
}

pub fn help_text() -> String {
    let mut s = String::from("Commands:");
    for (c, d) in COMMANDS {
        s += &format!("\n  {c:<26} {d}");
    }
    s + "\nCoordinates: x,y  @dx,dy  @dist<angle  or a bare distance along the cursor direction."
}

pub fn create(name: &str) -> Option<Box<dyn Command>> {
    Some(match name {
        "LINE" => Box::new(LineCmd::default()),
        "RECTANG" => Box::new(crate::quick_cmds::RectangCmd::default()),
        "POLYGON" => Box::new(crate::quick_cmds::PolygonCmd::default()),
        "DONUT" => Box::new(crate::quick_cmds::DonutCmd::default()),
        "REVCLOUD" => Box::new(crate::quick_cmds::RevCloudCmd::default()),
        "DIVIDE" => Box::new(crate::quick_cmds::DivideCmd::new(false)),
        "MEASURE" => Box::new(crate::quick_cmds::DivideCmd::new(true)),
        "PEDIT" => Box::new(crate::quick_cmds::PeditCmd::default()),
        "ID" => Box::new(crate::quick_cmds::IdCmd),
        "DIST" => Box::new(crate::quick_cmds::DistCmd::default()),
        "AREA" => Box::new(crate::quick_cmds::AreaCmd::default()),
        "LIST" => Box::new(crate::quick_cmds::ListCmd),
        "ARC" => Box::new(crate::draw_cmds::ArcCmd::new()),
        "PLINE" => Box::new(crate::draw_cmds::PlineCmd::new()),
        "ELLIPSE" => Box::new(crate::draw_cmds::EllipseCmd::new()),
        "SPLINE" => Box::new(crate::draw_cmds::SplineCmd::new()),
        "POINT" => Box::new(crate::draw_cmds::PointCmd),
        "TEXT" => Box::new(crate::draw_cmds::TextCmd::new()),
        "MTEXT" => Box::new(crate::draw_cmds::MTextCmd::new()),
        "TABLE" => Box::new(crate::draw_cmds::TableCmd::new()),
        "STYLE" => Box::new(crate::draw_cmds::StyleCmd::new()),
        "TEXTEDIT" => Box::new(crate::draw_cmds::TextEditCmd::new(None)),
        "SNAP" => Box::new(SnapCmd),
        "MOVE" => Box::new(TransformCmd::new(XKind::Move)),
        "STRETCH" => Box::new(crate::modify_cmds::StretchCmd::new()),
        "BREAK" => Box::new(crate::modify_cmds::BreakCmd::new()),
        "JOIN" => Box::new(crate::modify_cmds::JoinCmd),
        "LENGTHEN" => Box::new(crate::modify_cmds::LengthenCmd::new()),
        "MATCHPROP" => Box::new(crate::modify_cmds::MatchPropCmd::new()),
        "BLOCK" => Box::new(crate::block_cmds::BlockCmd::new()),
        "HATCH" => Box::new(crate::hatch_cmd::HatchCmd::new()),
        "LAYOUT" => Box::new(crate::layout_cmds::LayoutCmd::new()),
        "MVIEW" => Box::new(crate::layout_cmds::MViewCmd::new()),
        "VPLAYER" => Box::new(crate::layout_cmds::VpLayerCmd::new()),
        "PENS" => Box::new(crate::layout_cmds::PensCmd::new()),
        "VPSCALE" => Box::new(crate::layout_cmds::VpEditCmd::new(false)),
        "VPCENTER" => Box::new(crate::layout_cmds::VpEditCmd::new(true)),
        "PLOT" => Box::new(crate::layout_cmds::PlotCmd::new()),
        "PREVIEW" => Box::new(crate::layout_cmds::PlotCmd::preview()),
        "DIMLINEAR" => Box::new(crate::dim_cmds::DimLinearCmd::new(false)),
        "DIMALIGNED" => Box::new(crate::dim_cmds::DimLinearCmd::new(true)),
        "DIMANGULAR" => Box::new(crate::dim_cmds::DimAngularCmd::new()),
        "DIMRADIUS" => Box::new(crate::dim_cmds::DimRadialCmd::new(false)),
        "QLEADER" | "LEADER" => Box::new(crate::dim_cmds::LeaderCmd::new()),
        "MLEADER" => Box::new(crate::dim_cmds::MLeaderCmd::new()),
        "MLEADERADD" => Box::new(crate::dim_cmds::MLeaderAddCmd::new()),
        "DIMDIAMETER" => Box::new(crate::dim_cmds::DimRadialCmd::new(true)),
        "DIMSTYLE" => Box::new(crate::dim_cmds::DimStyleCmd),
        "DIMSCALE" => Box::new(crate::dim_cmds::DimVarCmd("DIMSCALE")),
        "DIMASZ" => Box::new(crate::dim_cmds::DimVarCmd("DIMASZ")),
        "DIMTXT" => Box::new(crate::dim_cmds::DimVarCmd("DIMTXT")),
        "DIMDEC" => Box::new(crate::dim_cmds::DimVarCmd("DIMDEC")),
        "DIMGAP" => Box::new(crate::dim_cmds::DimVarCmd("DIMGAP")),
        "DIMEXO" => Box::new(crate::dim_cmds::DimVarCmd("DIMEXO")),
        "DIMEXE" => Box::new(crate::dim_cmds::DimVarCmd("DIMEXE")),
        "DIMCEN" => Box::new(crate::dim_cmds::DimVarCmd("DIMCEN")),
        "DIMDLI" => Box::new(crate::dim_cmds::DimVarCmd("DIMDLI")),
        "DIMORDINATE" => Box::new(crate::dim_cmds::DimOrdinateCmd::new()),
        "DIMBASELINE" => Box::new(crate::dim_cmds::DimChainCmd::new(false)),
        "DIMCONTINUE" => Box::new(crate::dim_cmds::DimChainCmd::new(true)),
        "INSERT" => Box::new(crate::block_cmds::InsertCmd::new()),
        "ATTDEF" => Box::new(crate::block_cmds::AttDefCmd::new()),
        "EXPLODE" => Box::new(crate::block_cmds::ExplodeCmd),
        "COPY" => Box::new(TransformCmd::new(XKind::Copy)),
        "ROTATE" => Box::new(TransformCmd::new(XKind::Rotate)),
        "SCALE" => Box::new(TransformCmd::new(XKind::Scale)),
        "MIRROR" => Box::new(TransformCmd::new(XKind::Mirror)),
        "ARRAYPATH" => Box::new(crate::modify_cmds::ArrayPathCmd::new()),
        "ARRAY" => Box::new(ArrayCmd::new()),
        "OFFSET" => Box::new(OffsetCmd::new()),
        "TRIM" => Box::new(TrimExtendCmd::new(false)),
        "EXTEND" => Box::new(TrimExtendCmd::new(true)),
        "FILLET" => Box::new(FilletCmd::new(false)),
        "CHAMFER" => Box::new(FilletCmd::new(true)),
        "POLARANG" => Box::new(PolarAngCmd),
        "OSNAP" => Box::new(Immediate(Request::ShowDraftSettings)),
        "PROPERTIES" => Box::new(Immediate(Request::ShowProperties)),
        "LTSCALE" => Box::new(LtScaleCmd),
        "CIRCLE" => Box::new(CircleCmd::default()),
        "ERASE" => Box::new(EraseCmd),
        "ZOOM" => Box::new(ZoomCmd { first: None }),
        "UNDO" => Box::new(UndoCmd),
        "LAYER" => Box::new(Immediate(Request::ShowLayers)),
        "NEW" => Box::new(Immediate(Request::New)),
        "SAVE" => Box::new(Immediate(Request::Save)),
        "OPEN" => Box::new(FileCmd { msg: "Enter name of drawing to open", make: Request::Open }),
        "SAVEAS" => Box::new(FileCmd { msg: "Save drawing as", make: Request::SaveAs }),
        "DXFOUT" => Box::new(FileCmd { msg: "Export DXF file name", make: Request::ExportDxf }),
        "DWGOUT" => Box::new(FileCmd { msg: "Export DWG file name", make: Request::ExportDwg }),
        "CLAYER" => Box::new(CLayerCmd),
        "VIEW" => Box::new(ViewCmd { op: None }),
        "XATTACH" => Box::new(XAttachCmd::default()),
        "IMAGEATTACH" => Box::new(ImageAttachCmd::default()),
        "XRELOAD" => Box::new(XReloadCmd),
        "XDETACH" => Box::new(XDetachCmd),
        "GROUP" => Box::new(GroupCmd { name: None }),
        "UNGROUP" => Box::new(UngroupCmd),
        _ => return None,
    })
}

/// An angle in degrees for prompts: up to 6 decimals, trailing zeros trimmed.
pub fn fmt_deg(rad: f64) -> String {
    let s = format!("{:.6}", rad.to_degrees());
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

/// Display format for lengths in prompts (LUPREC-like, 4 decimals).
pub fn fmt_len(v: f64) -> String {
    format!("{v:.4}")
}

// ------------------------------------------------------------------- LINE

#[derive(Default)]
struct LineCmd {
    points: Vec<Vec2>,
    segments: Vec<Handle>,
}

impl LineCmd {
    fn next_prompt(&self) -> Step {
        let kw: &[&str] = if self.segments.len() >= 2 { &["Close", "Undo"] } else { &["Undo"] };
        Step::Next(Prompt::point("Specify next point").keywords(kw).base(*self.points.last().unwrap()))
    }
}

impl Command for LineCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify first point"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Point(p) if self.points.is_empty() => {
                self.points.push(p);
                self.next_prompt()
            }
            Input::Point(p) => {
                let a = *self.points.last().unwrap();
                if a == p {
                    cx.message("Zero-length segment ignored.");
                } else {
                    self.segments.push(cx.doc.add_shape(Shape::Line { a, b: p }));
                    self.points.push(p);
                }
                self.next_prompt()
            }
            Input::Keyword("Undo") => {
                match self.segments.pop() {
                    Some(h) => {
                        cx.doc.erase(h);
                        self.points.pop();
                        cx.doc.last_point = self.points.last().copied();
                    }
                    None => cx.message("All segments already undone."),
                }
                if self.points.is_empty() {
                    self.start(cx)
                } else {
                    self.next_prompt()
                }
            }
            Input::Keyword("Close") => {
                let (a, b) = (*self.points.last().unwrap(), self.points[0]);
                cx.doc.add_shape(Shape::Line { a, b });
                cx.doc.last_point = Some(b);
                Step::Done
            }
            Input::Enter => Step::Done,
            _ => self.next_prompt(),
        }
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        self.points.last().map(|&a| vec![Shape::Line { a, b: cursor }]).unwrap_or_default()
    }
}

// ----------------------------------------------------------------- CIRCLE

#[derive(Default, Clone, Copy)]
enum CircleState {
    #[default]
    Center,
    Radius(Vec2),
    Diameter(Vec2),
    TwoP1,
    TwoP2(Vec2),
    ThreeP1,
    ThreeP2(Vec2),
    ThreeP3(Vec2, Vec2),
}

#[derive(Default)]
struct CircleCmd {
    state: CircleState,
}

impl CircleCmd {
    fn prompt(&self, doc: &Document) -> Step {
        use CircleState::*;
        let def = (doc.circle_radius > 0.0).then(|| fmt_len(doc.circle_radius));
        let with_def = |p: Prompt, v: Option<String>| match v {
            Some(v) => p.default_value(v),
            None => p,
        };
        Step::Next(match self.state {
            Center => Prompt::point("Specify center point for circle").keywords(&["3P", "2P"]),
            Radius(c) => with_def(Prompt::distance("Specify radius of circle", c).keywords(&["Diameter"]), def),
            Diameter(c) => with_def(
                Prompt::distance("Specify diameter of circle", c),
                def.map(|_| fmt_len(doc.circle_radius * 2.0)),
            ),
            TwoP1 => Prompt::point("Specify first end point of circle's diameter"),
            TwoP2(a) => Prompt::point("Specify second end point of circle's diameter").base(a),
            ThreeP1 => Prompt::point("Specify first point on circle"),
            ThreeP2(a) => Prompt::point("Specify second point on circle").base(a),
            ThreeP3(_, b) => Prompt::point("Specify third point on circle").base(b),
        })
    }

    fn finish(&self, cx: &mut Ctx, center: Vec2, radius: f64) -> Step {
        if !(radius > 0.0 && radius.is_finite()) {
            cx.message("Value must be positive and nonzero.");
            return self.prompt(cx.doc);
        }
        cx.doc.add_shape(Shape::Circle { center, radius });
        cx.doc.circle_radius = radius;
        Step::Done
    }

    fn circle_at(&self, cursor: Vec2) -> Option<(Vec2, f64)> {
        use CircleState::*;
        match self.state {
            Radius(c) => Some((c, c.dist(cursor))),
            Diameter(c) => Some((c, c.dist(cursor) / 2.0)),
            TwoP2(a) => Some((a.mid(cursor), a.dist(cursor) / 2.0)),
            ThreeP3(a, b) => circle_from_3_points(a, b, cursor),
            _ => None,
        }
    }
}

impl Command for CircleCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use CircleState::*;
        let last_r = cx.doc.circle_radius;
        match (self.state, input) {
            (Center, Input::Point(c)) => self.state = Radius(c),
            (Center, Input::Keyword("2P")) => self.state = TwoP1,
            (Center, Input::Keyword("3P")) => self.state = ThreeP1,
            (Radius(c), Input::Keyword("Diameter")) => self.state = Diameter(c),
            (Radius(c), Input::Distance(r)) => return self.finish(cx, c, r),
            (Radius(c), Input::Enter) if last_r > 0.0 => return self.finish(cx, c, last_r),
            (Diameter(c), Input::Distance(d)) => return self.finish(cx, c, d / 2.0),
            (Diameter(c), Input::Enter) if last_r > 0.0 => return self.finish(cx, c, last_r),
            (TwoP1, Input::Point(a)) => self.state = TwoP2(a),
            (TwoP2(a), Input::Point(b)) => return self.finish(cx, a.mid(b), a.dist(b) / 2.0),
            (ThreeP1, Input::Point(a)) => self.state = ThreeP2(a),
            (ThreeP2(a), Input::Point(b)) => self.state = ThreeP3(a, b),
            (ThreeP3(a, b), Input::Point(c)) => match circle_from_3_points(a, b, c) {
                Some((center, r)) => return self.finish(cx, center, r),
                None => cx.message("Points are collinear."),
            },
            (_, Input::Enter) => return Step::Done,
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        let mut out = vec![];
        match self.state {
            CircleState::Radius(c) | CircleState::Diameter(c) | CircleState::TwoP2(c) => {
                out.push(Shape::Line { a: c, b: cursor })
            }
            CircleState::ThreeP2(a) => out.push(Shape::Line { a, b: cursor }),
            _ => {}
        }
        if let Some((center, radius)) = self.circle_at(cursor).filter(|(_, r)| *r > 0.0) {
            out.push(Shape::Circle { center, radius });
        }
        out
    }
}

// ------------------------------------------------------------------ ERASE

struct EraseCmd;

impl EraseCmd {
    fn erase_selection(cx: &mut Ctx) -> Step {
        let sel: Vec<_> = std::mem::take(&mut cx.doc.selection).into_iter().collect();
        for h in &sel {
            cx.doc.erase(*h);
        }
        if !sel.is_empty() {
            cx.message(format!("{} object(s) erased", sel.len()));
        }
        Step::Done
    }
}

impl Command for EraseCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if cx.doc.selection.is_empty() {
            Step::Next(Prompt::selection())
        } else {
            Self::erase_selection(cx) // pickfirst
        }
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Enter => Self::erase_selection(cx),
            _ => Step::Next(Prompt::selection()),
        }
    }
}

// ------------------------------------------------------------------- ZOOM

struct ZoomCmd {
    first: Option<Vec2>,
}

impl Command for ZoomCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify corner of window").keywords(&["Extents", "Window"]))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.first, input) {
            (_, Input::Keyword("Extents")) => {
                cx.requests.push(Request::ZoomExtents);
                Step::Done
            }
            (_, Input::Keyword("Window")) => {
                self.first = None;
                Step::Next(Prompt::point("Specify first corner"))
            }
            (None, Input::Point(p)) => {
                self.first = Some(p);
                Step::Next(Prompt::point("Specify opposite corner").base(p))
            }
            (Some(a), Input::Point(b)) => {
                cx.requests.push(Request::ZoomWindow(Aabb::from_points(a, b)));
                Step::Done
            }
            _ => Step::Done,
        }
    }
    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        let Some(a) = self.first else { return vec![] };
        let (b, c, d) = (v2(cursor.x, a.y), cursor, v2(a.x, cursor.y));
        vec![Shape::Line { a, b }, Shape::Line { a: b, b: c }, Shape::Line { a: c, b: d }, Shape::Line { a: d, b: a }]
    }
}

// ------------------------------------------------------------------- UNDO

struct UndoCmd;

impl Command for UndoCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        Step::Next(Prompt::text("Enter the number of operations to undo").default_value("1"))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let n = match input {
            Input::Enter => 1,
            Input::Text(t) => match t.trim().parse::<usize>() {
                Ok(n) if n > 0 => n,
                _ => {
                    cx.message("Requires a positive integer.");
                    return self.start(cx);
                }
            },
            _ => return Step::Done,
        };
        for _ in 0..n {
            match cx.doc.undo() {
                Some(l) => cx.message(format!("Undo: {l}")),
                None => {
                    cx.message("Everything has been undone");
                    break;
                }
            }
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

// ------------------------------------------------------------------ misc

struct Immediate(Request);

impl Command for Immediate {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        cx.requests.push(self.0.clone());
        Step::Done
    }
    fn input(&mut self, _: Input, _: &mut Ctx) -> Step {
        Step::Done
    }
}

struct FileCmd {
    msg: &'static str,
    make: fn(PathBuf) -> Request,
}

impl Command for FileCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let p = Prompt::text(self.msg);
        Step::Next(match &cx.doc.path {
            Some(path) => p.default_value(path.display().to_string()),
            None => p,
        })
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let path = match input {
            Input::Text(t) => PathBuf::from(t.trim().trim_matches('"')),
            Input::Enter => match cx.doc.path.clone() {
                Some(p) => p,
                None => return Step::Done,
            },
            _ => return Step::Done,
        };
        cx.requests.push((self.make)(path));
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

struct CLayerCmd;

impl Command for CLayerCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let d = cx.doc.drawing();
        let cur = d.layers.get(&d.current_layer).map(|l| l.name.clone()).unwrap_or_default();
        Step::Next(Prompt::text("Enter new value for CLAYER").default_value(cur))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Text(name) = input {
            let name = name.trim();
            match cx.doc.drawing().layer_by_name(name) {
                Some(h) if cx.doc.set_current_layer(h) => {}
                Some(_) => cx.message("Cannot set a frozen layer current."),
                None => cx.message(format!("Layer \"{name}\" not found.")),
            }
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

// ------------------------------------------------------------- settings

struct SnapCmd;

impl Command for SnapCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let s = &cx.doc.settings;
        let mut p = Prompt::new_distance_free("Specify snap spacing").keywords(&["ON", "OFF"]);
        p.default = Some(fmt_len(s.snap_spacing));
        Step::Next(p)
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let s = &mut cx.doc.settings;
        match input {
            Input::Keyword("ON") => s.grid_snap = true,
            Input::Keyword("OFF") => s.grid_snap = false,
            Input::Distance(d) if d > 0.0 => {
                s.snap_spacing = d;
                s.grid_snap = true;
            }
            Input::Enter => {}
            _ => cx.message("Requires a positive number, ON or OFF."),
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

struct PolarAngCmd;

impl Command for PolarAngCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let mut p = Prompt::new_distance_free("Enter new value for POLARANG");
        p.default = Some(format!("{}", cx.doc.settings.polar_increment));
        Step::Next(p)
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Distance(d) if d > 0.0 && d <= 180.0 => {
                cx.doc.settings.polar_increment = d;
                cx.doc.settings.set_polar(true);
            }
            Input::Enter => {}
            _ => cx.message("Requires an angle between 0 and 180."),
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

struct LtScaleCmd;

impl Command for LtScaleCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let mut p = Prompt::new_distance_free("Enter new linetype scale factor");
        p.default = Some(format!("{}", cx.doc.drawing().ltscale));
        Step::Next(p)
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Distance(d) = input {
            if d > 0.0 {
                cx.doc.set_ltscale(d);
            } else {
                cx.message("Requires a positive number.");
            }
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

/// The command reference (docs/COMMANDS.md), generated from the command and alias tables so
/// it can't drift from the program. `LWK_BLESS=1 cargo test command_reference` rewrites it.
pub fn command_reference_markdown() -> String {
    let mut s = String::from(
        "# LineWork command reference\n\n\
         Generated from the program's command table (`crates/core/src/commands.rs`); `HELP` prints the same list.\n\n\
         Type a command or its alias at the command line and press Enter or Space. Enter or Space on an empty line repeats the last command.\n\n\
         ## Commands\n\n| Command (alias) | What it does |\n|---|---|\n",
    );
    for (name, what) in COMMANDS {
        s += &format!("| `{name}` | {} |\n", what.replace('|', "\\|"));
    }
    s += "\n## Aliases\n\n| Alias | Command |\n|---|---|\n";
    let mut aliases: Vec<&(&str, &str)> = ALIASES.iter().collect();
    aliases.sort();
    for (a, c) in aliases {
        s += &format!("| `{a}` | `{c}` |\n");
    }
    s += "\n## Point input\n\n\
         | Typed | Meaning |\n|---|---|\n\
         | `x,y` | Absolute coordinates |\n\
         | `@dx,dy` | Relative to the last point |\n\
         | `d<angle` | Polar from the origin (degrees, counter-clockwise from +X) |\n\
         | `@d<angle` | Polar from the last point |\n\
         | a bare number | Direct distance entry: that far toward the cursor (along the ortho/polar/tracking direction) |\n\
         | `END`, `MID`, `CEN`, `NOD`, `QUA`, `INT`, `INS`, `PER`, `TAN`, `NEA` | One-shot object snap for the next point |\n\
         | keywords | The capital letters shown in `[...]` (for example `C` for `Close`) or any unambiguous prefix |\n\
         \n## Keys and mouse\n\n\
         | Key / action | Effect |\n|---|---|\n\
         | F3 / F7 / F8 / F9 / F10 / F11 / F12 | Object snap / grid / ortho / grid snap / polar tracking / object snap tracking / dynamic input |\n\
         | Tab | Cycle overlapping object snaps |\n\
         | Esc | Cancel the command, or clear the selection |\n\
         | Delete | Erase the selection |\n\
         | Ctrl+Z / Ctrl+Y / Ctrl+S / Ctrl+P / Ctrl+1 | Undo / redo / save / Plot dialog / Properties |\n\
         | Wheel / middle drag / middle double-click | Zoom about the cursor / pan / zoom extents |\n\
         | Drag left→right / right→left | Window / crossing selection (Shift removes) |\n\
         | Click a grip | Stretch it; Enter or Space cycles MOVE, ROTATE, SCALE, MIRROR |\n\
         | Double-click text | Edit it |\n\
         | Double-click inside a layout viewport / outside it | Model space through the viewport / back to paper |\n";
    s
}

/// VIEW: save the current view under a name, restore or delete one, or list them.
struct ViewCmd {
    op: Option<&'static str>,
}

impl Command for ViewCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(
            Prompt::point("Enter an option").keywords(&["?", "Save", "Restore", "Delete"]).default_value("Restore"),
        )
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let Some(op) = self.op else {
            let op = match input {
                Input::Keyword(k) => k,
                Input::Enter => "Restore",
                Input::Text(t) if t.trim() == "?" => "?",
                _ => return Step::Done,
            };
            if op == "?" {
                let names: Vec<String> = cx.doc.drawing().views.values().map(|v| v.name.clone()).collect();
                cx.message(if names.is_empty() {
                    "No named views.".into()
                } else {
                    format!("Views: {}", names.join(", "))
                });
                return Step::Done;
            }
            self.op = Some(op);
            return Step::Next(Prompt::text(format!("Enter view name to {}", op.to_lowercase())));
        };
        let Input::Text(t) = input else { return Step::Done };
        let name = t.trim();
        if name.is_empty() {
            return Step::Done;
        }
        match op {
            "Save" => match cx.doc.view_area {
                Some(a) => {
                    let v = crate::model::NamedView {
                        name: name.to_string(),
                        center: a.center(),
                        width: a.size().x,
                        height: a.size().y,
                        space: cx.doc.active_space,
                    };
                    cx.doc.set_view(name, Some(v));
                    cx.message(format!("View {name} saved."));
                }
                None => cx.message("No view to save."),
            },
            "Delete" => {
                if cx.doc.drawing().views.contains_key(&name.to_ascii_uppercase()) {
                    cx.doc.set_view(name, None);
                    cx.message(format!("View {name} deleted."));
                } else {
                    cx.message(format!("No view named {name}."));
                }
            }
            _ => match cx.doc.drawing().views.get(&name.to_ascii_uppercase()).cloned() {
                Some(v) => {
                    if v.space != cx.doc.active_space {
                        cx.doc.set_active_space(v.space);
                    }
                    let half = v2(v.width / 2.0, v.height / 2.0);
                    cx.requests.push(Request::RestoreView(Aabb::from_points(v.center - half, v.center + half)));
                }
                None => cx.message(format!("No view named {name}.")),
            },
        }
        Step::Done
    }

    fn transactional(&self) -> bool {
        false
    }
}

/// GROUP: name the selection as a group.
struct GroupCmd {
    name: Option<String>,
}

impl Command for GroupCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let n = (1..).map(|i| format!("Group{i}")).find(|n| !cx.doc.drawing().groups.contains_key(n)).unwrap();
        Step::Next(Prompt::text("Enter group name").default_value(n))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.name.is_none() {
            let name = match input {
                Input::Text(t) if !t.trim().is_empty() => t.trim().to_string(),
                _ => (1..).map(|i| format!("Group{i}")).find(|n| !cx.doc.drawing().groups.contains_key(n)).unwrap(),
            };
            self.name = Some(name);
            if !cx.doc.selection.is_empty() {
                return self.finish(cx);
            }
            let mut p = Prompt::selection();
            p.message = "Select objects for the group".into();
            return Step::Next(p);
        }
        match input {
            Input::Enter => self.finish(cx),
            _ => Step::Next(Prompt::selection()),
        }
    }

    fn transactional(&self) -> bool {
        false
    }
}

impl GroupCmd {
    fn finish(&mut self, cx: &mut Ctx) -> Step {
        let members = cx.doc.take_selection();
        let name = self.name.take().unwrap_or_default();
        if members.len() < 2 {
            cx.message("A group needs at least two objects.");
            return Step::Done;
        }
        cx.message(format!("Group {name} created ({} objects).", members.len()));
        cx.doc.set_group(&name, Some(members));
        Step::Done
    }
}

/// UNGROUP: dissolve the groups of a picked object.
struct UngroupCmd;

impl Command for UngroupCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::entity("Select a grouped object"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Entity { handle, .. } = input {
            let names: Vec<String> =
                cx.doc.drawing().groups.iter().filter(|(_, m)| m.contains(&handle)).map(|(n, _)| n.clone()).collect();
            if names.is_empty() {
                cx.message("That object is not in a group.");
            }
            for n in names {
                cx.doc.set_group(&n, None);
                cx.message(format!("Group {n} removed."));
            }
        }
        Step::Done
    }

    fn transactional(&self) -> bool {
        false
    }
}

/// XATTACH: a drawing file as an external reference: path, insertion point, scale, rotation.
#[derive(Default)]
struct XAttachCmd {
    path: Option<String>,
    block: Option<String>,
    pos: Option<Vec2>,
    scale: Option<f64>,
}

impl Command for XAttachCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::text("Enter the drawing file to reference (.lwk or .dxf)"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.block.is_none() {
            let Input::Text(t) = input else { return Step::Done };
            let stored = t.trim().trim_matches('"').to_string();
            let path = crate::xref::resolve_path(&stored, cx.doc.path.as_deref());
            let name = crate::xref::name_for(&path);
            match crate::xref::read_drawing(&path).and_then(|src| crate::xref::import(cx.doc, &name, &src)) {
                Ok(_) => {
                    cx.doc.set_xref(&name, Some(stored));
                    self.path = Some(path.display().to_string());
                    self.block = Some(name);
                    return Step::Next(Prompt::point("Specify insertion point"));
                }
                Err(e) => {
                    cx.message(e.to_string());
                    return Step::Done;
                }
            }
        }
        match (self.pos, self.scale, input) {
            (None, _, Input::Point(p)) => {
                self.pos = Some(p);
                return Step::Next(Prompt::new_distance_free("Enter scale factor").default_value("1"));
            }
            (Some(_), None, Input::Distance(s)) if s != 0.0 => {
                self.scale = Some(s);
                return Step::Next(Prompt::new_distance_free("Enter rotation angle (degrees)").default_value("0"));
            }
            (Some(_), None, Input::Enter) => {
                self.scale = Some(1.0);
                return Step::Next(Prompt::new_distance_free("Enter rotation angle (degrees)").default_value("0"));
            }
            (Some(pos), Some(s), input) => {
                let rot = match input {
                    Input::Distance(a) => a.to_radians(),
                    _ => 0.0,
                };
                let block = self.block.clone().unwrap_or_default();
                cx.doc.add_shape(Shape::Insert {
                    block: block.clone(),
                    pos,
                    scale: v2(s, s),
                    rotation: rot,
                    attribs: vec![],
                    cache: vec![],
                });
                cx.message(format!("Xref {block} attached from {}.", self.path.clone().unwrap_or_default()));
            }
            _ => {}
        }
        Step::Done
    }
}

/// IMAGEATTACH: a raster image (PNG, JPEG) under the drawing: file, insertion point (the
/// image's lower-left corner), width, rotation. The height follows the pixel aspect ratio.
#[derive(Default)]
struct ImageAttachCmd {
    path: Option<String>,
    /// Pixel height / width.
    aspect: f64,
    pos: Option<Vec2>,
    width: Option<f64>,
}

impl ImageAttachCmd {
    fn image(&self, pos: Vec2, width: f64, rotation: f64) -> Shape {
        let u = Vec2::from_polar(width, rotation);
        Shape::Image { path: self.path.clone().unwrap_or_default(), pos, u, v: u.perp() * self.aspect }
    }
}

impl Command for ImageAttachCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::text("Enter the image file to attach (.png or .jpg)"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.path.is_none() {
            let Input::Text(t) = input else { return Step::Done };
            let stored = t.trim().trim_matches('"');
            let path = crate::xref::resolve_path(stored, cx.doc.path.as_deref());
            let path = std::path::absolute(&path).unwrap_or(path).display().to_string();
            let Some((w, h)) = crate::raster::pixel_size(&path).filter(|(w, h)| *w > 0 && *h > 0) else {
                cx.message(format!("Cannot read the image {path}."));
                return Step::Done;
            };
            self.aspect = h as f64 / w as f64;
            self.path = Some(path);
            return Step::Next(Prompt::point("Specify insertion point"));
        }
        match (self.pos, self.width, input) {
            (None, _, Input::Point(p)) => {
                self.pos = Some(p);
                Step::Next(Prompt::distance("Specify width", p).default_value("1"))
            }
            (Some(p), None, Input::Distance(w)) if w > 0.0 => {
                self.width = Some(w);
                Step::Next(Prompt::angle("Specify rotation angle", p).default_value("0"))
            }
            (Some(p), None, Input::Point(q)) if q.dist(p) > 0.0 => {
                self.width = Some(q.dist(p));
                Step::Next(Prompt::angle("Specify rotation angle", p).default_value("0"))
            }
            (Some(p), None, Input::Enter) => {
                self.width = Some(1.0);
                Step::Next(Prompt::angle("Specify rotation angle", p).default_value("0"))
            }
            (Some(p), Some(w), input) => {
                let rot = match input {
                    Input::Angle(a) => a,
                    Input::Distance(a) => a.to_radians(),
                    Input::Point(q) if q.dist(p) > 0.0 => (q - p).angle(),
                    _ => 0.0,
                };
                let shape = self.image(p, w, rot);
                cx.doc.add_shape(shape);
                Step::Done
            }
            _ => Step::Done,
        }
    }

    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        match (self.pos, self.width) {
            (Some(p), None) if cursor.dist(p) > 0.0 => vec![self.image(p, cursor.dist(p), 0.0)],
            (Some(p), Some(w)) if cursor.dist(p) > 0.0 => vec![self.image(p, w, (cursor - p).angle())],
            _ => vec![],
        }
    }
}

/// XRELOAD: read every external reference again from its file.
struct XReloadCmd;

impl Command for XReloadCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let msgs = crate::xref::reload_all(cx.doc);
        if msgs.is_empty() {
            cx.message("No external references.");
        }
        for m in msgs {
            cx.message(m);
        }
        Step::Done
    }
    fn input(&mut self, _input: Input, _cx: &mut Ctx) -> Step {
        Step::Done
    }
}

/// XDETACH: remove an external reference (its references, block and nested blocks).
struct XDetachCmd;

impl Command for XDetachCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let names: Vec<String> = cx.doc.drawing().xrefs.keys().cloned().collect();
        Step::Next(Prompt::text(format!("Enter xref to detach ({})", names.join(", "))))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let Input::Text(t) = input else { return Step::Done };
        let key = t.trim().to_ascii_uppercase();
        if !cx.doc.drawing().xrefs.contains_key(&key) {
            cx.message(format!("No xref named {}.", t.trim()));
            return Step::Done;
        }
        let refs: Vec<Handle> = cx
            .doc
            .drawing()
            .entities
            .iter()
            .filter(|(_, e)| matches!(&e.shape, Shape::Insert { block, .. } if block.to_ascii_uppercase() == key))
            .map(|(h, _)| *h)
            .collect();
        for h in &refs {
            cx.doc.erase(*h);
        }
        cx.doc.set_xref(&key, None);
        cx.message(format!("Xref {} detached ({} reference(s) removed).", t.trim(), refs.len()));
        Step::Done
    }
}

#[cfg(test)]
mod reference_tests {
    #[test]
    fn command_reference_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/COMMANDS.md");
        let want = super::command_reference_markdown();
        if std::env::var_os("LWK_BLESS").is_some() {
            std::fs::write(&path, &want).unwrap();
        }
        let have = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
        assert!(have == want, "docs/COMMANDS.md is out of date: run `LWK_BLESS=1 cargo test command_reference`");
    }
}
