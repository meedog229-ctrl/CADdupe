//! Application shell: menus, toolbar, canvas, command line, status bar, layer manager.

use crate::view::View;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Event, FontId, Key, Modifiers, PointerButton, Pos2,
    Rect, Sense, Shape as EShape, Stroke, StrokeKind,
};
use linework_core::command::{Processor, PromptKind, Request};
use linework_core::draw_cmds::TextEditCmd;
use linework_core::model::{
    aci_rgb, Color, Drawing, Entity, Handle, Layer, Shape, SnapKind, LW_BYBLOCK, LW_BYLAYER, LW_DEFAULT,
};
use linework_core::modify_cmds::GripCmd;
use linework_core::shape::TextFrame;
use linework_core::snap::{resolve_cursor, PolarTrack, Resolved, SnapModes, TrackHit};
use linework_core::{dwg, dxf, store, Aabb, Document, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const BG: Color32 = Color32::from_rgb(30, 34, 40);
const SNAP_COLOR: Color32 = Color32::from_rgb(255, 196, 0);
const APERTURE_PX: f32 = 10.0;
const PICKBOX_PX: f32 = 5.0;
const GRIP_PX: f32 = 7.0;
const GRIP_OBJ_LIMIT: usize = 200;

/// What to do once the user has answered "discard unsaved changes?".
#[derive(Clone)]
enum PendingAction {
    New,
    Open(PathBuf),
    Quit,
}

pub struct LineWorkApp {
    doc: Document,
    proc: Processor,
    view: View,
    show_settings: bool,
    show_props: bool,
    /// Flattened curves per entity, valid for one tolerance bucket and one entity version.
    tess: TessCache,
    /// Per-viewport caches (each viewport draws model space at its own scale).
    vp_tess: HashMap<Handle, TessCache>,
    /// Remembered view per space (model = 0, layouts by id).
    views: HashMap<u32, View>,
    shown_space: u32,
    /// MSPACE: editing model space through a viewport (layout id, viewport handle).
    mspace: Option<(u32, Handle)>,
    rename_layout: Option<(u32, String)>,
    /// Resolved cursor (after snaps/ortho/polar) — direct distance entry aims at it.
    cursor_point: Option<Vec2>,

    cmd_text: String,
    typed_history: Vec<String>,
    history_cursor: Option<usize>,

    canvas_rect: Rect,
    cursor_world: Option<Vec2>,
    /// First corner of a click-click selection window.
    window_start: Option<Vec2>,
    /// Object snap tracking: acquired points, and the snap point being hovered (point,
    /// since when, already toggled).
    acquired: Vec<Vec2>,
    /// Autosave: when the last one was written (seconds) and at which document revision.
    autosaved_at: f64,
    autosaved_revision: u64,
    /// Drawings recovered from autosaves of earlier sessions that ended abnormally.
    recoveries: Vec<crate::autosave::Recovery>,
    /// Style dialogs: the style being edited (a working copy until Apply).
    text_style_dialog: Option<linework_core::font::TextStyle>,
    dimstyle_dialog: Option<linework_core::dim::DimStyle>,
    /// The Plot dialog's settings while it is open.
    plot_dialog: Option<PlotDialog>,
    /// QP: show Quick Properties beside the selection.
    quick_props: bool,
    /// Print preview: the plot and where it would be written.
    preview: Option<(linework_core::plot::PlotJob, PathBuf)>,
    /// A DWG being converted on a worker thread.
    converting: Option<(PathBuf, std::sync::mpsc::Receiver<ImportResult>)>,
    snap_hover: Option<(Vec2, f64, bool)>,
    /// Tab cycles overlapping object snaps; the cycle resets when the mouse moves away.
    snap_cycle: usize,
    cycle_anchor: Option<Pos2>,
    show_layers: bool,
    layer_names: HashMap<Handle, String>,
    confirm: Option<PendingAction>,
    allow_close: bool,
    last_title: String,
}

impl LineWorkApp {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut app = LineWorkApp {
            doc: Document::default(),
            proc: Processor::default(),
            view: View::default(),
            show_settings: false,
            show_props: false,
            tess: TessCache::default(),
            vp_tess: HashMap::new(),
            views: HashMap::new(),
            shown_space: 0,
            mspace: None,
            rename_layout: None,
            cursor_point: None,
            cmd_text: String::new(),
            typed_history: vec![],
            history_cursor: None,
            canvas_rect: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)),
            cursor_world: None,
            window_start: None,
            acquired: vec![],
            converting: None,
            preview: None,
            quick_props: true,
            plot_dialog: None,
            text_style_dialog: None,
            dimstyle_dialog: None,
            autosaved_at: 0.0,
            autosaved_revision: 0,
            recoveries: crate::autosave::orphans(),
            snap_hover: None,
            snap_cycle: 0,
            cycle_anchor: None,
            show_layers: false,
            layer_names: HashMap::new(),
            confirm: None,
            allow_close: false,
            last_title: String::new(),
        };
        app.proc.log.push("LineWork 2D — type a command (HELP lists them) or use the toolbar.".into());
        if let Some(p) = open {
            app.open_file(&p);
        }
        app
    }

    fn log(&mut self, s: impl Into<String>) {
        self.proc.log.push(s.into());
    }

    // ----------------------------------------------------------------- files

    fn open_file(&mut self, path: &Path) {
        let mut pending_settings = None;
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        let imported = |r: Result<(Drawing, dxf::DxfReport), String>, log: &mut Vec<String>| {
            r.map(|(d, rep)| {
                log.push(rep.summary());
                for w in rep.warnings.iter().take(5) {
                    log.push(format!("  warning: {w}"));
                }
                d
            })
        };
        let result = if ext.as_deref() == Some("dxf") {
            let r = std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| dxf::read_dxf(&bytes).map_err(|e| e.to_string()));
            imported(r, &mut self.proc.log)
        } else if ext.as_deref() == Some("dwg") {
            // Converting can take a while: do it on a worker thread; `poll_background_open`
            // finishes the job when the result arrives.
            let (tx, rx) = std::sync::mpsc::channel();
            let p = path.to_path_buf();
            std::thread::spawn(move || {
                let _ = tx.send(dwg::Converter::find().read(&p).map_err(|e| e.to_string()));
            });
            self.log(format!("Converting {} with LibreDWG…", path.display()));
            self.converting = Some((path.to_path_buf(), rx));
            return;
        } else {
            store::load(path).map_err(|e| e.to_string()).map(|(d, settings)| {
                pending_settings = settings;
                d
            })
        };
        self.finish_open(path, result, pending_settings);
    }

    fn finish_open(
        &mut self,
        path: &Path,
        result: Result<Drawing, String>,
        settings: Option<linework_core::snap::DraftSettings>,
    ) {
        match result {
            Ok(d) => {
                self.replace_document(d);
                if let Some(s) = settings {
                    self.doc.settings = s;
                }
                self.doc.path = Some(path.to_path_buf());
                self.log(format!("Opened {}", path.display()));
                // External references are read again from their files; that alone doesn't
                // count as a change to this drawing.
                if !self.doc.drawing().xrefs.is_empty() {
                    let clean = !self.doc.is_dirty();
                    for m in linework_core::xref::reload_all(&mut self.doc) {
                        self.log(m);
                    }
                    if clean {
                        self.doc.mark_saved();
                    }
                }
                self.zoom_extents();
            }
            Err(e) => self.log(format!("Cannot open {}: {e}", path.display())),
        }
    }

    fn open_text_style_dialog(&mut self) {
        self.text_style_dialog = Some(self.doc.drawing().current_style().clone());
    }

    fn open_dimstyle_dialog(&mut self) {
        let d = self.doc.drawing();
        self.dimstyle_dialog = Some(d.dimstyle(&d.current_dimstyle));
    }

    /// Text Style dialog: pick a style on the left; edit its font, fixed height, width factor
    /// and oblique angle; Apply updates every text using it; Set Current makes new text use it.
    fn text_style_window(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.text_style_dialog.take() else { return };
        let d = self.doc.drawing();
        let names: Vec<String> = d.text_styles.values().map(|s| s.name.clone()).collect();
        let current = d.current_style().name.clone();
        let fonts = linework_core::font::available_fonts();
        let (mut open, mut apply, mut make_current, mut switch, mut new) = (true, false, false, None, false);
        egui::Window::new("Text Style").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.strong("Styles");
                    egui::ScrollArea::vertical().max_height(180.0).id_salt("ts-list").show(ui, |ui| {
                        for n in &names {
                            let label = if *n == current { format!("{n}  (current)") } else { n.clone() };
                            if ui.selectable_label(n.eq_ignore_ascii_case(&st.name), label).clicked() {
                                switch = Some(n.clone());
                            }
                        }
                    });
                    if ui.button("New…").clicked() {
                        new = true;
                    }
                });
                ui.add_space(16.0);
                egui::Grid::new("ts-fields").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Name");
                    ui.add_sized([200.0, 20.0], egui::TextEdit::singleline(&mut st.name));
                    ui.end_row();
                    ui.label("Font");
                    egui::ComboBox::from_id_salt("ts-font").width(200.0).selected_text(&st.font).height(320.0).show_ui(
                        ui,
                        |ui| {
                            for f in &fonts {
                                ui.selectable_value(&mut st.font, f.clone(), f);
                            }
                        },
                    );
                    ui.end_row();
                    ui.label("");
                    ui.label(
                        egui::RichText::new(format!("→ {}", linework_core::font::resolve_font(&st.font).label))
                            .weak()
                            .small(),
                    );
                    ui.end_row();
                    ui.label("Height (0 = ask)");
                    ui.add(egui::DragValue::new(&mut st.height).range(0.0..=1e6).speed(0.1));
                    ui.end_row();
                    ui.label("Width factor");
                    ui.add(egui::DragValue::new(&mut st.width).range(0.01..=100.0).speed(0.01));
                    ui.end_row();
                    ui.label("Oblique angle (°)");
                    let mut deg = st.oblique.to_degrees();
                    if ui.add(egui::DragValue::new(&mut deg).range(-85.0..=85.0).speed(0.5)).changed() {
                        st.oblique = deg.to_radians();
                    }
                    ui.end_row();
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                make_current = ui.button("Set Current").clicked();
            });
        });
        if !open {
            return;
        }
        let valid = !st.name.trim().is_empty();
        if (apply || make_current) && valid {
            st.name = st.name.trim().to_string();
            self.doc.set_text_style(st.clone());
            if make_current {
                self.doc.set_current_text_style(&st.name);
            }
        }
        if let Some(n) = switch {
            st = self.doc.drawing().text_styles[&n.to_ascii_uppercase()].clone();
        }
        if new {
            let n = (1..)
                .map(|i| format!("Style{i}"))
                .find(|n| !self.doc.drawing().text_styles.contains_key(&n.to_ascii_uppercase()))
                .unwrap();
            st = linework_core::font::TextStyle { name: n, ..st };
        }
        self.text_style_dialog = Some(st);
    }

    /// Dimension Style dialog: every style variable, applied to the style (and so to all
    /// its dimensions) with Apply; Set Current makes new dimensions use it.
    fn dimstyle_window(&mut self, ctx: &egui::Context) {
        let Some(mut ds) = self.dimstyle_dialog.take() else { return };
        let d = self.doc.drawing();
        let names: Vec<String> = d.dimstyles.values().map(|s| s.name.clone()).collect();
        let current = d.current_dimstyle.clone();
        let (mut open, mut apply, mut make_current, mut switch, mut new) = (true, false, false, None, false);
        egui::Window::new("Dimension Style").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.strong("Styles");
                    for n in &names {
                        let label =
                            if n.eq_ignore_ascii_case(&current) { format!("{n}  (current)") } else { n.clone() };
                        if ui.selectable_label(n.eq_ignore_ascii_case(&ds.name), label).clicked() {
                            switch = Some(n.clone());
                        }
                    }
                    if ui.button("New…").clicked() {
                        new = true;
                    }
                });
                ui.add_space(16.0);
                egui::Grid::new("ds-fields").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("Name");
                    ui.add_sized([150.0, 20.0], egui::TextEdit::singleline(&mut ds.name));
                    ui.end_row();
                    let f = |ui: &mut egui::Ui, label: &str, v: &mut f64| {
                        ui.label(label);
                        ui.add(egui::DragValue::new(v).range(0.0..=1e6).speed(0.05).max_decimals(4));
                        ui.end_row();
                    };
                    f(ui, "Overall scale (DIMSCALE)", &mut ds.scale);
                    f(ui, "Arrow size (DIMASZ)", &mut ds.arrow);
                    f(ui, "Text height (DIMTXT)", &mut ds.text_height);
                    f(ui, "Text gap (DIMGAP)", &mut ds.gap);
                    f(ui, "Extension offset (DIMEXO)", &mut ds.ext_offset);
                    f(ui, "Extension beyond (DIMEXE)", &mut ds.ext_extend);
                    f(ui, "Center mark (DIMCEN)", &mut ds.center_mark);
                    f(ui, "Baseline spacing (DIMDLI)", &mut ds.baseline);
                    ui.label("Decimal places (DIMDEC)");
                    ui.add(egui::DragValue::new(&mut ds.decimals).range(0..=8));
                    ui.end_row();
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                make_current = ui.button("Set Current").clicked();
            });
        });
        if !open {
            return;
        }
        if (apply || make_current) && !ds.name.trim().is_empty() && ds.scale > 0.0 && ds.text_height > 0.0 {
            ds.name = ds.name.trim().to_string();
            self.doc.set_dimstyle(ds.clone());
            if make_current {
                self.doc.set_current_dimstyle(&ds.name);
            }
        }
        if let Some(n) = switch {
            let d = self.doc.drawing();
            ds = d.dimstyle(&n);
        }
        if new {
            let n = (1..)
                .map(|i| format!("DimStyle{i}"))
                .find(|n| !self.doc.drawing().dimstyles.contains_key(&n.to_ascii_uppercase()))
                .unwrap();
            ds = linework_core::dim::DimStyle { name: n, ..ds };
        }
        self.dimstyle_dialog = Some(ds);
    }

    fn open_plot_dialog(&mut self) {
        let path = self.doc.path.as_ref().map(|p| p.with_extension("pdf")).unwrap_or_else(|| PathBuf::from("plot.pdf"));
        let styles = if self.doc.drawing().pens.is_empty() {
            linework_core::plot::PlotStyles::None
        } else {
            linework_core::plot::PlotStyles::Pens
        };
        self.plot_dialog = Some(PlotDialog {
            path: path.display().to_string(),
            paper: 1,
            landscape: true,
            scale: "Fit".into(),
            styles,
        });
    }

    /// Build the plot the dialog describes (model space with paper/scale, or the current
    /// layout 1:1).
    fn plot_job(&mut self, pd: &PlotDialog) -> Option<linework_core::plot::PlotJob> {
        use linework_core::layout::{paper_size, parse_scale, scale_label, PAPER_SIZES};
        use linework_core::plot::{plot_layout, plot_model, PlotOptions};
        let opts = PlotOptions { styles: pd.styles };
        let d = self.doc.drawing();
        let space = self.mspace.map_or(self.doc.active_space, |m| m.0);
        if space != 0 {
            return plot_layout(d, space, opts);
        }
        let Some(area) = d.extents_in(0) else {
            self.log("Nothing to plot.");
            return None;
        };
        let scale = if pd.scale.trim().eq_ignore_ascii_case("fit") {
            None
        } else {
            match parse_scale(&pd.scale) {
                Some(k) => Some(k),
                None => {
                    self.log("Enter a scale like 1:50, 2:1, 0.5, or Fit.");
                    return None;
                }
            }
        };
        let size = paper_size(PAPER_SIZES[pd.paper].0, pd.landscape)?;
        let (job, k) = plot_model(d, area, size, scale, opts);
        self.log(format!("Model space at {} on {}", scale_label(k), PAPER_SIZES[pd.paper].0));
        Some(job)
    }

    /// File > Plot: output file, paper, orientation, scale and plot style in one dialog, with
    /// Preview and Plot.
    fn plot_dialog_window(&mut self, ctx: &egui::Context) {
        let Some(mut pd) = self.plot_dialog.take() else { return };
        let layout = self.mspace.map_or(self.doc.active_space, |m| m.0);
        let layout_name = self.doc.drawing().layouts.iter().find(|l| l.id == layout).map(|l| l.name.clone());
        let mut open = true;
        let mut action = None;
        egui::Window::new("Plot").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("plot-dialog").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("What");
                ui.label(match &layout_name {
                    Some(n) => format!("Layout \"{n}\" at 1:1 on its sheet"),
                    None => "Model space".to_string(),
                });
                ui.end_row();
                ui.label("File (.pdf or .svg)");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut pd.path).desired_width(260.0));
                    #[cfg(feature = "native-dialogs")]
                    if ui.button("Browse…").clicked() {
                        if let Some(p) =
                            rfd::FileDialog::new().add_filter("PDF", &["pdf"]).add_filter("SVG", &["svg"]).save_file()
                        {
                            pd.path = p.display().to_string();
                        }
                    }
                });
                ui.end_row();
                if layout_name.is_none() {
                    use linework_core::layout::PAPER_SIZES;
                    ui.label("Paper");
                    egui::ComboBox::from_id_salt("plot-paper").selected_text(PAPER_SIZES[pd.paper].0).show_ui(
                        ui,
                        |ui| {
                            for (i, (name, w, h)) in PAPER_SIZES.iter().enumerate() {
                                ui.selectable_value(&mut pd.paper, i, format!("{name}  ({w} × {h} mm)"));
                            }
                        },
                    );
                    ui.end_row();
                    ui.label("Orientation");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut pd.landscape, true, "Landscape");
                        ui.radio_value(&mut pd.landscape, false, "Portrait");
                    });
                    ui.end_row();
                    ui.label("Scale");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut pd.scale).desired_width(80.0));
                        for s in ["Fit", "1:1", "1:10", "1:50", "1:100"] {
                            if ui.small_button(s).clicked() {
                                pd.scale = s.into();
                            }
                        }
                    });
                    ui.end_row();
                }
                ui.label("Plot style");
                use linework_core::plot::PlotStyles as S;
                egui::ComboBox::from_id_salt("plot-style").selected_text(format!("{:?}", pd.styles)).show_ui(
                    ui,
                    |ui| {
                        for s in [S::None, S::Monochrome, S::Grayscale, S::Pens] {
                            ui.selectable_value(&mut pd.styles, s, format!("{s:?}"));
                        }
                    },
                );
                ui.end_row();
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Preview").clicked() {
                    action = Some(false);
                }
                if ui.button("Plot").clicked() {
                    action = Some(true);
                }
            });
        });
        if !open {
            return;
        }
        let mut path = PathBuf::from(pd.path.trim().trim_matches('"'));
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        match action {
            Some(write) => {
                if let Some(job) = self.plot_job(&pd) {
                    if write {
                        let svg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
                        let bytes = if svg {
                            linework_core::plot::to_svg(&job).into_bytes()
                        } else {
                            linework_core::plot::to_pdf(&job)
                        };
                        let msg = match std::fs::write(&path, bytes) {
                            Ok(()) => format!("Plot written to {}", path.display()),
                            Err(e) => format!("Cannot write {}: {e}", path.display()),
                        };
                        self.log(msg);
                        return; // done: the dialog closes
                    }
                    self.preview = Some((job, path));
                }
                self.plot_dialog = Some(pd);
            }
            None => self.plot_dialog = Some(pd),
        }
    }

    /// Print preview: the plot drawn on its sheet exactly as it will be written (pen widths,
    /// plot styles, viewport clipping), with Plot and Close.
    fn preview_window(&mut self, ctx: &egui::Context) {
        let Some((job, path)) = &self.preview else { return };
        let mut open = true;
        let mut plot = false;
        egui::Window::new("Print Preview").open(&mut open).default_size([900.0, 680.0]).resizable(true).show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    plot = ui.button(format!("Plot to {}", path.display())).clicked();
                    ui.label(format!("Sheet {:.0} × {:.0} mm", job.width, job.height));
                });
                let avail = ui.available_size().max(vec2(200.0, 150.0));
                let (resp, painter) = ui.allocate_painter(avail, Sense::hover());
                let area = resp.rect.shrink(12.0);
                let k = (area.width() / job.width as f32).min(area.height() / job.height as f32);
                let sheet = Rect::from_center_size(area.center(), vec2(job.width as f32 * k, job.height as f32 * k));
                painter.rect_filled(resp.rect, CornerRadius::ZERO, Color32::from_rgb(70, 74, 80));
                painter.rect_filled(sheet.translate(vec2(4.0, 4.0)), CornerRadius::ZERO, Color32::from_black_alpha(90));
                painter.rect_filled(sheet, CornerRadius::ZERO, Color32::WHITE);
                draw_plot_job(&painter.with_clip_rect(sheet), job, sheet, k);
            },
        );
        if plot {
            let svg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
            let bytes =
                if svg { linework_core::plot::to_svg(job).into_bytes() } else { linework_core::plot::to_pdf(job) };
            let msg = match std::fs::write(path, bytes) {
                Ok(()) => format!("Plot written to {}", path.display()),
                Err(e) => format!("Cannot write {}: {e}", path.display()),
            };
            self.log(msg);
            self.preview = None;
        } else if !open {
            self.preview = None;
        }
    }

    /// Write an autosave every few minutes while there are unsaved changes.
    fn autosave(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.autosaved_at == 0.0 {
            self.autosaved_at = now;
        }
        if self.doc.is_dirty()
            && self.doc.revision() != self.autosaved_revision
            && now - self.autosaved_at >= crate::autosave::interval_min() * 60.0
        {
            crate::autosave::save_in_background(self.doc.drawing().clone(), self.doc.settings, self.doc.path.clone());
            self.autosaved_at = now;
            self.autosaved_revision = self.doc.revision();
        }
    }

    /// Drawing recovery: autosaves left behind by a session that didn't end normally.
    fn recovery_window(&mut self, ctx: &egui::Context) {
        if self.recoveries.is_empty() {
            return;
        }
        let mut open = None;
        let mut discard = None;
        let mut close = false;
        egui::Window::new("Drawing Recovery").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label("LineWork did not close normally last time. These autosaved drawings can be recovered:");
            ui.add_space(6.0);
            egui::Grid::new("recoveries").striped(true).show(ui, |ui| {
                for (i, r) in self.recoveries.iter().enumerate() {
                    let name =
                        r.original.as_ref().map_or_else(|| "Unsaved drawing".to_string(), |p| p.display().to_string());
                    let age = r
                        .modified
                        .and_then(|m| m.elapsed().ok())
                        .map(|d| format!("autosaved {} min ago", d.as_secs() / 60))
                        .unwrap_or_default();
                    ui.label(name);
                    ui.label(age);
                    if ui.button("Recover").clicked() {
                        open = Some(i);
                    }
                    if ui.button("Discard").clicked() {
                        discard = Some(i);
                    }
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            if ui.button("Close (keep them for later)").clicked() {
                close = true;
            }
        });
        if let Some(i) = open {
            let r = self.recoveries.remove(i);
            match store::load(&r.file) {
                Ok((d, settings)) => {
                    self.replace_document(d);
                    if let Some(s) = settings {
                        self.doc.settings = s;
                    }
                    // Saving writes back to the drawing's own file (if it had one); until
                    // then the recovered drawing counts as unsaved.
                    self.doc.path = r.original.clone();
                    self.doc.mark_modified();
                    self.log(format!(
                        "Recovered {} — save it to keep the changes",
                        r.original.as_ref().map_or("drawing".into(), |p| p.display().to_string())
                    ));
                    self.zoom_extents();
                    crate::autosave::remove(&r);
                }
                Err(e) => self.log(format!("Cannot recover {}: {e}", r.file.display())),
            }
        }
        if let Some(i) = discard {
            crate::autosave::remove(&self.recoveries.remove(i));
        }
        if close {
            self.recoveries.clear();
        }
    }

    /// A DWG conversion running in the background: open its drawing when it is done.
    fn poll_background_open(&mut self, ctx: &egui::Context) {
        let Some((path, rx)) = &self.converting else { return };
        match rx.try_recv() {
            Ok(result) => {
                let path = path.clone();
                self.converting = None;
                let r = result.map(|(d, rep)| {
                    self.proc.log.push(rep.summary());
                    for w in rep.warnings.iter().take(5) {
                        self.proc.log.push(format!("  warning: {w}"));
                    }
                    d
                });
                self.finish_open(&path, r, None);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100))
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let path = path.clone();
                self.converting = None;
                self.log(format!("Cannot open {}: the converter thread stopped", path.display()));
            }
        }
    }

    fn replace_document(&mut self, d: Drawing) {
        self.proc.cancel(&mut self.doc);
        let settings = self.doc.settings; // drafting aids carry over to drawings that don't store them
        self.doc = Document::new(d);
        self.doc.settings = settings;
        self.tess = TessCache::default();
        self.vp_tess.clear();
        self.views.clear();
        self.shown_space = 0;
        self.layer_names.clear();
        self.window_start = None;
    }

    /// Save in the format implied by the extension (.dxf → DXF R2000, .dwg → DWG R2000
    /// through LibreDWG, otherwise native).
    fn save_to(&mut self, path: &Path, make_current: bool) -> bool {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        let result = if ext.as_deref() == Some("dxf") {
            std::fs::write(path, dxf::write_dxf(self.doc.drawing())).map_err(|e| e.to_string())
        } else if ext.as_deref() == Some("dwg") {
            dwg::Converter::find().write(self.doc.drawing(), path).map_err(|e| e.to_string())
        } else {
            store::save(self.doc.drawing(), &self.doc.settings, path).map_err(|e| e.to_string())
        };
        match result {
            Ok(()) => {
                if make_current {
                    // The drawing is safe on disk: its autosave is no longer needed.
                    crate::autosave::discard(self.doc.path.as_deref());
                    self.doc.path = Some(path.to_path_buf());
                    self.doc.mark_saved();
                    self.autosaved_revision = self.doc.revision();
                }
                self.log(format!("Saved {}", path.display()));
                true
            }
            Err(e) => {
                self.log(format!("Cannot save {}: {e}", path.display()));
                false
            }
        }
    }

    fn with_ext(path: PathBuf, ext: &str) -> PathBuf {
        if path.extension().is_none() {
            path.with_extension(ext)
        } else {
            path
        }
    }

    fn handle_requests(&mut self, ctx: &egui::Context) {
        for req in std::mem::take(&mut self.proc.requests) {
            match req {
                Request::ZoomExtents => self.zoom_extents(),
                Request::ZoomWindow(r) => self.view.fit(r, self.canvas_rect),
                Request::RestoreView(r) => {
                    self.sync_space();
                    let c = self.canvas_rect;
                    let s = (c.width() as f64 / r.size().x.max(1e-12)).min(c.height() as f64 / r.size().y.max(1e-12));
                    self.view = View { center: r.center(), scale: s };
                }
                Request::ShowLayers => self.show_layers = true,
                Request::ShowDraftSettings => self.show_settings = true,
                Request::ShowProperties => self.show_props = true,
                Request::New => self.guard(PendingAction::New, ctx),
                Request::Open(p) => self.guard(PendingAction::Open(p), ctx),
                Request::Save => match self.doc.path.clone() {
                    // LibreDWG's DWG writer is still experimental: never overwrite the
                    // original DWG on a plain Save; DWGOUT writes a copy on request.
                    Some(p) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dwg")) => {
                        self.log("This drawing came from a DWG file: save it as .lwk (or use DWGOUT for a DWG copy)");
                        self.save_as_dialog();
                    }
                    Some(p) => {
                        self.save_to(&p, true);
                    }
                    None => self.save_as_dialog(),
                },
                Request::SaveAs(p) => {
                    self.save_to(&Self::with_ext(p, store::EXTENSION), true);
                }
                Request::ExportDxf(p) => {
                    self.save_to(&Self::with_ext(p, "dxf"), false);
                }
                Request::PlotPreview { job, path } => self.preview = Some((job, path)),
                Request::ExportDwg(p) => {
                    self.save_to(&Self::with_ext(p, "dwg"), false);
                }
            }
        }
    }

    /// Run `action` now, or ask first if there are unsaved changes.
    fn guard(&mut self, action: PendingAction, ctx: &egui::Context) {
        if self.doc.is_dirty() {
            self.confirm = Some(action);
        } else {
            self.perform(action, ctx);
        }
    }

    fn perform(&mut self, action: PendingAction, ctx: &egui::Context) {
        match action {
            PendingAction::New => {
                self.replace_document(Drawing::new());
                self.view = View::default();
                self.log("New drawing");
            }
            PendingAction::Open(p) => self.open_file(&p),
            PendingAction::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn zoom_extents(&mut self) {
        let space = self.doc.active_space;
        let paper = self
            .doc
            .drawing()
            .layouts
            .iter()
            .find(|l| l.id == space)
            .map(|l| Aabb::from_points(linework_core::v2(0., 0.), linework_core::v2(l.width, l.height)));
        let ext = self.doc.drawing().extents_in(space);
        let target = match (paper, ext) {
            (Some(p), Some(e)) => Some(p.union(e)),
            (p, e) => p.or(e),
        };
        if let Some(t) = target {
            self.view.fit(t, self.canvas_rect);
        }
    }

    /// Keep one view per space; switching spaces restores (or fits) that space's view.
    fn sync_space(&mut self) {
        if let Some((layout, vp)) = self.mspace {
            // Leave MSPACE if its viewport or layout went away (erase, undo, delete layout).
            let alive = self.doc.drawing().entities.get(&vp).is_some_and(|e| e.space == layout);
            if alive && self.doc.active_space == 0 {
                return;
            }
            self.mspace = None;
            if alive {
                return;
            }
            self.doc.set_active_space(if self.doc.drawing().layouts.iter().any(|l| l.id == layout) {
                layout
            } else {
                0
            });
        }
        let space = self.doc.active_space;
        if space == self.shown_space {
            return;
        }
        self.views.insert(self.shown_space, self.view);
        self.shown_space = space;
        self.window_start = None;
        match self.views.get(&space) {
            Some(v) => self.view = *v,
            None => self.zoom_extents(),
        }
    }

    /// A layout: grey surround, the white sheet, model space through each viewport (clipped),
    /// then the layout's own objects (viewport borders included).
    fn draw_layout(&mut self, painter: &egui::Painter, rect: Rect, space: u32, hovered: Option<Handle>) {
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(70, 74, 80));
        let Some(l) = self.doc.drawing().layouts.iter().find(|l| l.id == space).cloned() else { return };
        let (a, b) = (
            self.view.to_screen(linework_core::v2(0., 0.), rect),
            self.view.to_screen(linework_core::v2(l.width, l.height), rect),
        );
        let sheet = Rect::from_two_pos(a, b);
        painter.rect_filled(sheet.translate(vec2(4.0, 4.0)), CornerRadius::ZERO, Color32::from_black_alpha(90));
        painter.rect_filled(sheet, CornerRadius::ZERO, Color32::WHITE);
        let vps: Vec<(Handle, Shape)> = self
            .doc
            .drawing()
            .entities
            .iter()
            .filter(|(_, e)| {
                e.space == space && matches!(e.shape, Shape::Viewport { .. }) && self.doc.drawing().is_visible(e)
            })
            .map(|(h, e)| (*h, e.shape.clone()))
            .collect();
        for (h, s) in vps {
            let Shape::Viewport { center, width, height, view_center, scale, .. } = s else { continue };
            let r = linework_core::layout::viewport_rect(center, width, height);
            let vr = Rect::from_two_pos(self.view.to_screen(r.min, rect), self.view.to_screen(r.max, rect));
            let clip = vr.intersect(rect);
            if !clip.is_positive() {
                continue;
            }
            let vp_view = View { center: view_center, scale: self.view.scale * scale };
            let clipped = painter.with_clip_rect(clip);
            self.draw_entities(&clipped, vp_view, vr, 0, None, true, Some(h));
        }
        self.draw_entities(painter, self.view, rect, space, hovered, true, None);
    }

    fn tabs_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let mut tabs = vec![(0u32, "Model".to_string())];
            tabs.extend(self.doc.drawing().layouts.iter().map(|l| (l.id, l.name.clone())));
            let mut switch = None;
            let mut delete = None;
            for (id, name) in tabs {
                let shown = self.mspace.map_or(self.doc.active_space, |m| m.0);
                let r = ui.add(egui::Button::selectable(shown == id, &name));
                if r.clicked() {
                    switch = Some(id);
                }
                if id != 0 {
                    r.context_menu(|ui| {
                        if ui.button("Rename…").clicked() {
                            self.rename_layout = Some((id, name.clone()));
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            delete = Some(id);
                            ui.close();
                        }
                    });
                }
            }
            if ui.small_button("+").on_hover_text("New layout").clicked() {
                let n = (self.doc.drawing().layouts.len() + 1..)
                    .map(|i| format!("Layout{i}"))
                    .find(|n| self.doc.layout_by_name(n).is_none())
                    .unwrap();
                switch = Some(self.doc.add_layout(&n));
            }
            if let Some(id) = switch {
                self.proc.cancel(&mut self.doc);
                if let Some((layout, _)) = self.mspace.take() {
                    // Leaving MSPACE: the canvas shows the layout's paper view again.
                    self.shown_space = layout;
                    self.doc.active_space = layout;
                }
                self.doc.set_active_space(id);
            }
            if let Some(id) = delete {
                self.proc.cancel(&mut self.doc);
                if let Err(e) = self.doc.delete_layout(id) {
                    self.log(e);
                }
            }
        });
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut name)) = self.rename_layout.clone() else { return };
        let mut done = None;
        egui::Window::new("Rename layout").collapsible(false).resizable(false).show(ctx, |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut name));
            r.request_focus();
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        });
        match done {
            Some(true) => {
                let n = name.trim().to_string();
                if n.is_empty()
                    || n.eq_ignore_ascii_case("Model")
                    || self.doc.layout_by_name(&n).is_some_and(|x| x != id)
                {
                    self.log("Invalid or duplicate layout name.");
                } else {
                    self.doc.update_layout(id, |l| l.name = n);
                }
                self.rename_layout = None;
            }
            Some(false) => self.rename_layout = None,
            None => self.rename_layout = Some((id, name)),
        }
    }

    #[cfg(feature = "native-dialogs")]
    fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("Drawings", &[store::EXTENSION, "dxf", "dwg"])
            .add_filter("LineWork drawing", &[store::EXTENSION])
            .add_filter("DXF", &["dxf"])
            .add_filter("DWG (needs LibreDWG)", &["dwg"])
            .pick_file()
        {
            self.proc.requests.push(Request::Open(p));
        }
    }
    #[cfg(not(feature = "native-dialogs"))]
    fn open_dialog(&mut self) {
        self.proc.run("OPEN", &mut self.doc);
    }

    #[cfg(feature = "native-dialogs")]
    fn save_as_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("LineWork drawing", &[store::EXTENSION])
            .set_file_name("Drawing1.lwk")
            .save_file()
        {
            self.proc.requests.push(Request::SaveAs(p));
        }
    }
    #[cfg(not(feature = "native-dialogs"))]
    fn save_as_dialog(&mut self) {
        self.proc.run("SAVEAS", &mut self.doc);
    }

    #[cfg(feature = "native-dialogs")]
    fn export_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("DXF R2000", &["dxf"]).save_file() {
            self.proc.requests.push(Request::ExportDxf(p));
        }
    }
    #[cfg(not(feature = "native-dialogs"))]
    fn export_dialog(&mut self) {
        self.proc.run("DXFOUT", &mut self.doc);
    }

    #[cfg(feature = "native-dialogs")]
    fn export_dwg_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("DWG R2000", &["dwg"]).save_file() {
            self.proc.requests.push(Request::ExportDwg(p));
        }
    }
    #[cfg(not(feature = "native-dialogs"))]
    fn export_dwg_dialog(&mut self) {
        self.proc.run("DWGOUT", &mut self.doc);
    }

    // ------------------------------------------------------------- keyboard

    fn command(&mut self, name: &str) {
        self.window_start = None;
        self.proc.run(name, &mut self.doc);
    }

    fn handle_global_keys(&mut self, ctx: &egui::Context) {
        let other_focus = ctx.memory(|m| m.focused().is_some_and(|f| f != cmd_line_id()));
        let mut run: Vec<&str> = vec![];
        let point_prompt = self.proc.prompt().is_some_and(|p| p.kind == PromptKind::Point);
        ctx.input_mut(|i| {
            if !other_focus && point_prompt && i.consume_key(Modifiers::NONE, Key::Tab) {
                self.snap_cycle += 1;
                self.cycle_anchor = i.pointer.hover_pos();
            }
            if i.consume_key(Modifiers::COMMAND, Key::Z) {
                run.push("U");
            }
            if i.consume_key(Modifiers::COMMAND, Key::Y) {
                run.push("REDO");
            }
            if i.consume_key(Modifiers::COMMAND, Key::S) {
                run.push("SAVE");
            }
            if i.consume_key(Modifiers::COMMAND, Key::P) {
                run.push("PLOTDIALOG");
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num1) {
                run.push("PROPERTIES");
            }
            if i.consume_key(Modifiers::COMMAND, Key::O) {
                run.push("OPEN_DIALOG");
            }
            let s = &mut self.doc.settings;
            if i.consume_key(Modifiers::NONE, Key::F3) {
                s.osnap = !s.osnap;
            }
            if i.consume_key(Modifiers::NONE, Key::F7) {
                s.grid = !s.grid;
            }
            if i.consume_key(Modifiers::NONE, Key::F8) {
                s.set_ortho(!s.ortho);
            }
            if i.consume_key(Modifiers::NONE, Key::F9) {
                s.grid_snap = !s.grid_snap;
            }
            if i.consume_key(Modifiers::NONE, Key::F10) {
                s.set_polar(!s.polar);
            }
            if i.consume_key(Modifiers::NONE, Key::F11) {
                s.otrack = !s.otrack;
            }
            if i.consume_key(Modifiers::NONE, Key::F12) {
                s.dyn_input = !s.dyn_input;
            }
            if !other_focus && i.consume_key(Modifiers::NONE, Key::Escape) {
                run.push("ESC");
            }
            if !other_focus
                && self.cmd_text.is_empty()
                && !self.doc.selection.is_empty()
                && i.consume_key(Modifiers::NONE, Key::Delete)
            {
                run.push("ERASE");
            }
        });
        for r in run {
            match r {
                "PLOTDIALOG" => self.open_plot_dialog(),
                "ESC" => {
                    self.cmd_text.clear();
                    self.window_start = None;
                    if self.proc.is_active() {
                        self.proc.cancel(&mut self.doc);
                    } else {
                        self.doc.selection.clear();
                    }
                }
                "OPEN_DIALOG" => self.open_dialog(),
                "U" | "REDO" if self.proc.is_active() => {}
                cmd => self.command(cmd),
            }
        }
    }

    fn submit_command_line(&mut self) {
        let text = std::mem::take(&mut self.cmd_text);
        if !text.trim().is_empty() && self.typed_history.last() != Some(&text) {
            self.typed_history.push(text.clone());
        }
        self.history_cursor = None;
        self.window_start = None;
        self.proc.submit_text(&text, &mut self.doc, self.cursor_point);
    }

    // ------------------------------------------------------------ panels

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New").clicked() {
                    self.command("NEW");
                }
                if ui.button("Open…   Ctrl+O").clicked() {
                    self.open_dialog();
                }
                if ui.button("Save     Ctrl+S").clicked() {
                    self.command("SAVE");
                }
                if ui.button("Plot…   Ctrl+P").clicked() {
                    self.open_plot_dialog();
                }
                if ui.button("Save As…").clicked() {
                    self.save_as_dialog();
                }
                ui.separator();
                if ui.button("Import DXF/DWG…").clicked() {
                    self.open_dialog();
                }
                if ui.button("Export DXF…").clicked() {
                    self.export_dialog();
                }
                if ui.button("Export DWG…").clicked() {
                    self.export_dwg_dialog();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.add_enabled(self.doc.can_undo(), egui::Button::new("Undo   Ctrl+Z")).clicked() {
                    self.command("U");
                }
                if ui.add_enabled(self.doc.can_redo(), egui::Button::new("Redo   Ctrl+Y")).clicked() {
                    self.command("REDO");
                }
                ui.separator();
                if ui.button("Erase   Del").clicked() {
                    self.command("ERASE");
                }
            });
            ui.menu_button("Draw", |ui| {
                if ui.button("Line").clicked() {
                    self.command("LINE");
                }
                for (label, cmd) in [
                    ("Circle", "CIRCLE"),
                    ("Arc", "ARC"),
                    ("Polyline", "PLINE"),
                    ("Rectangle", "RECTANG"),
                    ("Polygon", "POLYGON"),
                    ("Donut", "DONUT"),
                    ("Revision Cloud", "REVCLOUD"),
                    ("Ellipse", "ELLIPSE"),
                    ("Spline", "SPLINE"),
                    ("Point", "POINT"),
                    ("Divide", "DIVIDE"),
                    ("Measure", "MEASURE"),
                    ("Text", "TEXT"),
                    ("Multiline Text", "MTEXT"),
                    ("Table", "TABLE"),
                    ("Hatch", "HATCH"),
                ] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
            });
            ui.menu_button("View", |ui| {
                if ui.button("Zoom Extents").clicked() {
                    self.zoom_extents();
                }
                if ui.button("Named Views (VIEW)").clicked() {
                    self.command("VIEW");
                }
                if ui.button("Zoom Window").clicked() {
                    self.command("ZOOM");
                }
            });
            ui.menu_button("Modify", |ui| {
                for (label, cmd) in [
                    ("Move", "MOVE"),
                    ("Copy", "COPY"),
                    ("Rotate", "ROTATE"),
                    ("Scale", "SCALE"),
                    ("Stretch", "STRETCH"),
                    ("Lengthen", "LENGTHEN"),
                    ("Mirror", "MIRROR"),
                    ("Array", "ARRAY"),
                    ("Path Array", "ARRAYPATH"),
                    ("Offset", "OFFSET"),
                    ("Trim", "TRIM"),
                    ("Extend", "EXTEND"),
                    ("Fillet", "FILLET"),
                    ("Chamfer", "CHAMFER"),
                    ("Break", "BREAK"),
                    ("Join", "JOIN"),
                    ("Edit Polyline", "PEDIT"),
                    ("Match Properties", "MATCHPROP"),
                    ("Erase", "ERASE"),
                ] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
            });
            ui.menu_button("Dimension", |ui| {
                for (label, cmd) in [
                    ("Linear", "DIMLINEAR"),
                    ("Aligned", "DIMALIGNED"),
                    ("Angular", "DIMANGULAR"),
                    ("Radius", "DIMRADIUS"),
                    ("Diameter", "DIMDIAMETER"),
                    ("Leader", "QLEADER"),
                    ("Multileader", "MLEADER"),
                    ("Add Leader to Multileader", "MLEADERADD"),
                    ("Ordinate", "DIMORDINATE"),
                    ("Baseline", "DIMBASELINE"),
                    ("Continue", "DIMCONTINUE"),
                ] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
                ui.separator();
                if ui.button("Dimension Style…").clicked() {
                    self.open_dimstyle_dialog();
                }
            });
            ui.menu_button("Layout", |ui| {
                for (label, cmd) in [
                    ("New / Rename / Delete…", "LAYOUT"),
                    ("Viewport", "MVIEW"),
                    ("Viewport Scale", "VPSCALE"),
                    ("Recenter Viewport", "VPCENTER"),
                ] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
            });
            ui.menu_button("Insert", |ui| {
                for (label, cmd) in [
                    ("Block…", "INSERT"),
                    ("Create Block", "BLOCK"),
                    ("Attribute Definition", "ATTDEF"),
                    ("Explode", "EXPLODE"),
                ] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
                ui.separator();
                // File-based inserts: pick the file, then the command asks for placement.
                let picks: [(&str, &str, &str, &[&str]); 2] = [
                    ("External Reference…", "XATTACH", "Drawing", &["lwk", "dxf"]),
                    ("Raster Image…", "IMAGEATTACH", "Image", &["png", "jpg", "jpeg"]),
                ];
                for (label, cmd, kind, exts) in picks {
                    if ui.button(label).clicked() {
                        ui.close();
                        if let Some(p) = rfd::FileDialog::new().add_filter(kind, exts).pick_file() {
                            self.command(cmd);
                            self.proc.submit_text(&p.display().to_string(), &mut self.doc, None);
                        }
                    }
                }
                if ui.button("Reload External References").clicked() {
                    self.command("XRELOAD");
                }
            });
            ui.menu_button("Format", |ui| {
                if ui.button("Layers…").clicked() {
                    self.show_layers = true;
                }
                if ui.button("Properties   Ctrl+1").clicked() {
                    self.show_props = true;
                }
                if ui.button("Text Style…").clicked() {
                    self.open_text_style_dialog();
                }
                if ui.button("Dimension Style…").clicked() {
                    self.open_dimstyle_dialog();
                }
                if ui.button("Drafting Settings…").clicked() {
                    self.show_settings = true;
                }
            });
            ui.menu_button("Tools", |ui| {
                ui.label("Inquiry");
                for (label, cmd) in [("ID Point", "ID"), ("Distance", "DIST"), ("Area", "AREA"), ("List", "LIST")] {
                    if ui.button(label).clicked() {
                        self.command(cmd);
                    }
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Commands").clicked() {
                    self.command("HELP");
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (label, cmd, tip) in [
                ("╱ Line", "LINE", "LINE (L)"),
                ("◯ Circle", "CIRCLE", "CIRCLE (C)"),
                ("◠ Arc", "ARC", "ARC (A)"),
                ("⌇ Pline", "PLINE", "PLINE (PL)"),
                ("⬭ Ellipse", "ELLIPSE", "ELLIPSE (EL)"),
                ("∿ Spline", "SPLINE", "SPLINE (SPL)"),
                ("· Point", "POINT", "POINT (PO)"),
                ("A Text", "TEXT", "TEXT (DT)"),
                ("¶ MText", "MTEXT", "MTEXT (T)"),
            ] {
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.command(cmd);
                }
            }
            ui.separator();
            if ui.add_enabled(self.doc.can_undo(), egui::Button::new("↶")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.command("U");
            }
            if ui.add_enabled(self.doc.can_redo(), egui::Button::new("↷")).on_hover_text("Redo (Ctrl+Y)").clicked() {
                self.command("REDO");
            }
            if ui.button("⛶").on_hover_text("Zoom Extents (double-click middle button)").clicked() {
                self.zoom_extents();
            }
            ui.separator();
            ui.label("Layer:");
            self.layer_combo(ui);
            if ui.button("Layers…").on_hover_text("Layer manager (LA)").clicked() {
                self.show_layers = true;
            }
            ui.separator();
            ui.label("Text style:");
            self.text_style_combo(ui);
        });
        ui.horizontal(|ui| {
            for (label, cmd, tip) in [
                ("✥ Move", "MOVE", "MOVE (M)"),
                ("⧉ Copy", "COPY", "COPY (CO)"),
                ("⟳ Rotate", "ROTATE", "ROTATE (RO)"),
                ("⤢ Scale", "SCALE", "SCALE (SC)"),
                ("⇋ Mirror", "MIRROR", "MIRROR (MI)"),
                ("↔ Stretch", "STRETCH", "STRETCH (S): crossing window"),
                ("🖌 Match", "MATCHPROP", "MATCHPROP (MA): copy properties"),
                ("▦ Array", "ARRAY", "ARRAY (AR)"),
                ("⫽ Offset", "OFFSET", "OFFSET (O)"),
                ("✂ Trim", "TRIM", "TRIM (TR)"),
                ("⇥ Extend", "EXTEND", "EXTEND (EX)"),
                ("◜ Fillet", "FILLET", "FILLET (F)"),
                ("◺ Chamfer", "CHAMFER", "CHAMFER (CHA)"),
                ("✸ Explode", "EXPLODE", "EXPLODE (X)"),
                ("✖ Erase", "ERASE", "ERASE (E)"),
            ] {
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.command(cmd);
                }
            }
        });
        ui.horizontal(|ui| {
            for (label, cmd, tip) in [
                ("↔ Linear", "DIMLINEAR", "DIMLINEAR (DLI)"),
                ("⤡ Aligned", "DIMALIGNED", "DIMALIGNED (DAL)"),
                ("∠ Angular", "DIMANGULAR", "DIMANGULAR (DAN)"),
                ("R Radius", "DIMRADIUS", "DIMRADIUS (DRA)"),
                ("⌀ Diameter", "DIMDIAMETER", "DIMDIAMETER (DDI)"),
                ("↖ Leader", "QLEADER", "QLEADER (LE): arrow, points, note"),
                ("▨ Hatch", "HATCH", "HATCH (H)"),
                ("⧈ Block", "BLOCK", "BLOCK (B)"),
                ("⊕ Insert", "INSERT", "INSERT (I)"),
            ] {
                if ui.button(label).on_hover_text(tip).clicked() {
                    self.command(cmd);
                }
            }
        });
    }

    /// TEXTSTYLE: the style new text uses; the hover text names the font behind it.
    fn text_style_combo(&mut self, ui: &mut egui::Ui) {
        let d = self.doc.drawing();
        let current = d.current_style().name.clone();
        let names: Vec<String> = d.text_styles.values().map(|s| s.name.clone()).collect();
        let font = d.current_style().font.clone();
        let label = linework_core::font::font_of_style(&current).label.clone();
        let mut chosen = current.clone();
        egui::ComboBox::from_id_salt("current-text-style")
            .width(110.0)
            .selected_text(&current)
            .show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut chosen, n.clone(), n);
                }
            })
            .response
            .on_hover_text(format!("Font: {font} → {label}\nSTYLE (ST) creates or changes styles"));
        if chosen != current {
            self.doc.set_current_text_style(&chosen);
        }
    }

    fn layer_combo(&mut self, ui: &mut egui::Ui) {
        let d = self.doc.drawing();
        let cur = d.current_layer;
        let cur_layer = d.layers.get(&cur).cloned().unwrap_or_else(|| Layer::new("?"));
        let mut layers: Vec<(Handle, Layer)> = d.layers.iter().map(|(h, l)| (*h, l.clone())).collect();
        layers.sort_by_key(|a| a.1.name.to_lowercase());
        let mut chosen = None;
        egui::ComboBox::from_id_salt("current-layer").width(160.0).selected_text(layer_label(&cur_layer)).show_ui(
            ui,
            |ui| {
                for (h, l) in &layers {
                    let resp = ui.add_enabled(!l.frozen, egui::Button::selectable(*h == cur, layer_label(l)));
                    if resp.clicked() {
                        chosen = Some(*h);
                    }
                }
            },
        );
        if let Some(h) = chosen {
            self.doc.set_current_layer(h);
        }
    }

    fn command_line(&mut self, ui: &mut egui::Ui) {
        // History (most recent at the bottom).
        egui::ScrollArea::vertical().max_height(78.0).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
            let n = self.proc.log.len();
            for line in &self.proc.log[n.saturating_sub(200)..] {
                ui.label(egui::RichText::new(line).monospace().color(Color32::from_gray(170)));
            }
        });
        ui.separator();

        // Space acts as Enter, except at free-text prompts (file names, layer names).
        let text_prompt = self.proc.prompt().is_some_and(|p| p.kind == PromptKind::Text);
        let other_focus = ui.ctx().memory(|m| m.focused().is_some_and(|f| f != cmd_line_id()));
        let mut submit = false;
        if !text_prompt && !other_focus {
            ui.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| !matches!(e, Event::Text(t) if t == " "));
                if i.events.len() != before || i.consume_key(Modifiers::NONE, Key::Space) {
                    submit = true;
                }
            });
        }
        if !other_focus {
            self.recall_history(ui);
        }

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(self.proc.prompt_text()).monospace().strong());
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.cmd_text)
                    .id(cmd_line_id())
                    .font(egui::TextStyle::Monospace)
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
            // Type-anywhere: keep keyboard focus on the command line unless a dialog field has it.
            if !other_focus {
                resp.request_focus();
            }
        });
        if submit {
            self.submit_command_line();
        }
    }

    fn recall_history(&mut self, ui: &mut egui::Ui) {
        let (up, down) = ui.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown))
        });
        if self.typed_history.is_empty() || !(up || down) {
            return;
        }
        let n = self.typed_history.len();
        let idx = match (self.history_cursor, up) {
            (None, true) => Some(n - 1),
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < n => Some(i + 1),
            _ => None,
        };
        self.history_cursor = idx;
        self.cmd_text = idx.map(|i| self.typed_history[i].clone()).unwrap_or_default();
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let coords = self.cursor_world.map_or("—".into(), |p| format!("{:.4}, {:.4}", p.x, p.y));
            ui.add_sized([210.0, 18.0], egui::Label::new(egui::RichText::new(coords).monospace()));
            ui.separator();
            let space_label = if self.doc.active_space == 0 { "MODEL".to_string() } else { "PAPER".to_string() };
            ui.label(egui::RichText::new(space_label).monospace().small().strong());
            ui.separator();
            let s = &mut self.doc.settings;
            toggle(ui, &mut s.grid, "GRID", "Grid display (F7)");
            toggle(ui, &mut s.grid_snap, "SNAP", "Grid snap (F9) — spacing in Drafting Settings or SNAP");
            let mut ortho = s.ortho;
            if toggle(ui, &mut ortho, "ORTHO", "Ortho mode (F8)") {
                s.set_ortho(ortho);
            }
            let mut polar = s.polar;
            if toggle(ui, &mut polar, "POLAR", "Polar tracking (F10)") {
                s.set_polar(polar);
            }
            toggle(ui, &mut s.osnap, "OSNAP", "Object snap (F3)");
            toggle(ui, &mut s.otrack, "OTRACK", "Object snap tracking (F11): hover a snap point to acquire it");
            toggle(ui, &mut self.quick_props, "QP", "Quick Properties beside the selection");
            toggle(ui, &mut s.dyn_input, "DYN", "Dynamic input (F12): prompt, typing and distance/angle at the cursor");
            toggle(ui, &mut s.lwdisplay, "LWT", "Show lineweights");
            ui.menu_button("▾", |ui| snap_mode_checkboxes(ui, &mut s.modes))
                .response
                .on_hover_text("Object snap modes");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some((p, _)) = &self.converting {
                    ui.spinner();
                    ui.label(format!(
                        "Converting {}…",
                        p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                    ));
                    ui.separator();
                }
                let d = self.doc.drawing();
                ui.label(format!("{} objects", d.entities.len()));
                ui.separator();
                if !self.doc.selection.is_empty() {
                    ui.label(format!("{} selected", self.doc.selection.len()));
                    ui.separator();
                }
            });
        });
    }

    // ------------------------------------------------------------- canvas

    /// The viewport's model ↔ screen mapping as a View over the canvas (MSPACE): screen =
    /// viewport center + (model − view center) · paper scale · viewport scale.
    fn viewport_view(&self, paper: View, rect: Rect, vp: Handle) -> Option<(View, Rect)> {
        let Shape::Viewport { center, width, height, view_center, scale, .. } =
            self.doc.drawing().entities.get(&vp)?.shape
        else {
            return None;
        };
        let r = linework_core::layout::viewport_rect(center, width, height);
        let vr = Rect::from_two_pos(paper.to_screen(r.min, rect), paper.to_screen(r.max, rect));
        let s = paper.scale * scale;
        let c = rect.center();
        let model_center =
            view_center + linework_core::v2(-((vr.center().x - c.x) as f64) / s, ((vr.center().y - c.y) as f64) / s);
        Some((View { center: model_center, scale: s }, vr))
    }

    /// Write a zoomed/panned MSPACE view back to the viewport (its view center and scale).
    fn store_viewport_view(&mut self, paper: View, rect: Rect, vp: Handle, mv: View) {
        let Some(e) = self.doc.drawing().entities.get(&vp).cloned() else { return };
        let Shape::Viewport { center, width, height, frozen, .. } = e.shape.clone() else { return };
        let r = linework_core::layout::viewport_rect(center, width, height);
        let vr = Rect::from_two_pos(paper.to_screen(r.min, rect), paper.to_screen(r.max, rect));
        let c = rect.center();
        let view_center = mv.center
            + linework_core::v2(((vr.center().x - c.x) as f64) / mv.scale, -((vr.center().y - c.y) as f64) / mv.scale);
        let shape = Shape::Viewport { center, width, height, view_center, scale: mv.scale / paper.scale, frozen };
        self.doc.replace_entity(vp, Entity { shape, ..e });
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, BG);

        // MSPACE: interact in model coordinates through the active viewport; the sheet is
        // still drawn with the paper view, restored at the end.
        let paper_view = self.view;
        let mut active_vp = None;
        if let Some((_, vp)) = self.mspace {
            if let Some((mv, vr)) = self.viewport_view(paper_view, rect, vp) {
                self.view = mv;
                active_vp = Some((vp, vr));
            }
        }
        let view_before = self.view;
        self.canvas_inner(ui, rect, &resp, &painter, paper_view, active_vp);
        if let Some((vp, _)) = active_vp {
            let mv = self.view;
            self.view = paper_view;
            // Only a zoom/pan while still in MSPACE changes the viewport (leaving it doesn't).
            if self.mspace.is_some() && mv != view_before {
                self.store_viewport_view(paper_view, rect, vp, mv);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn canvas_inner(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        resp: &egui::Response,
        painter: &egui::Painter,
        paper_view: View,
        active_vp: Option<(Handle, Rect)>,
    ) {
        let resp = resp.clone();
        let painter = painter.clone();

        // --- navigation: wheel zoom about the cursor, middle-drag pan, middle double-click = extents
        if let Some(hover) = resp.hover_pos() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let factor = zoom as f64 * (scroll as f64 * 0.004).exp();
            if factor != 1.0 {
                self.view.zoom_at(hover, factor, rect);
            }
        }
        if resp.dragged_by(PointerButton::Middle) {
            let d = resp.drag_delta();
            self.view.pan_pixels(d.x, d.y);
        }
        if resp.double_clicked_by(PointerButton::Middle) {
            self.zoom_extents();
        }
        // MSPACE/PSPACE: double-click inside a layout viewport to work in model space through
        // it; double-click outside the active viewport to return to the sheet.
        if resp.double_clicked_by(PointerButton::Primary) && !self.proc.is_active() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some((_, vr)) = active_vp {
                    if !vr.contains(pos) {
                        let layout = self.mspace.take().map(|m| m.0).unwrap_or(0);
                        self.view = paper_view;
                        self.doc.set_active_space(layout);
                        self.shown_space = layout;
                        self.log("Paper space");
                        return;
                    }
                } else if self.doc.active_space != 0 {
                    let w = paper_view.to_world(pos, rect);
                    let on_text = self.doc.pick(w, paper_view.px(PICKBOX_PX)).is_some_and(|h| {
                        matches!(self.doc.drawing().entities[&h].shape, Shape::Text { .. } | Shape::MText { .. })
                    });
                    let layout = self.doc.active_space;
                    let hit = self.doc.drawing().entities.iter().find(|(_, e)| {
                        e.space == layout
                            && matches!(e.shape, Shape::Viewport { center, width, height, .. }
                                if linework_core::layout::viewport_rect(center, width, height).contains_point(w))
                    });
                    if let (false, Some((&vp, _))) = (on_text, hit) {
                        self.views.insert(layout, paper_view);
                        self.mspace = Some((layout, vp));
                        self.doc.set_active_space(0);
                        self.doc.active_viewport = Some(vp);
                        self.log("Model space through the viewport (double-click outside it to return)");
                        return;
                    }
                }
            }
        }
        // Double-click a text object to edit it.
        if resp.double_clicked_by(PointerButton::Primary) && !self.proc.is_active() {
            if let Some(w) = resp.interact_pointer_pos().map(|p| self.view.to_world(p, rect)) {
                if let Some(h) = self.doc.pick(w, self.view.px(PICKBOX_PX)) {
                    let editable = match &self.doc.drawing().entities[&h].shape {
                        Shape::Text { .. } | Shape::MText { .. } => true,
                        Shape::Insert { attribs, .. } => !attribs.is_empty(),
                        _ => false,
                    };
                    if editable {
                        self.window_start = None;
                        self.doc.selection.clear();
                        self.proc.run_with("TEXTEDIT", Box::new(TextEditCmd::new(Some(h))), &mut self.doc);
                    }
                }
            }
        }

        // --- cursor resolution
        let prompt = self.proc.prompt().cloned();
        let wants_point = prompt
            .as_ref()
            .is_some_and(|p| matches!(p.kind, PromptKind::Point | PromptKind::Distance | PromptKind::Angle));
        let selecting = prompt.as_ref().is_none_or(|p| p.kind == PromptKind::Selection);
        let picking = prompt.as_ref().is_some_and(|p| p.kind == PromptKind::Entity);
        // Grips show on selected objects while no command runs (capped like GRIPOBJLIMIT).
        let grips: Vec<(Vec2, Handle, usize)> = if !self.proc.is_active() && self.doc.selection.len() <= GRIP_OBJ_LIMIT
        {
            let d = self.doc.drawing();
            self.doc
                .selection
                .iter()
                .filter_map(|h| d.entities.get(h).map(|e| (*h, e)))
                .flat_map(|(h, e)| e.shape.grips().into_iter().enumerate().map(move |(i, p)| (p, h, i)))
                .collect()
        } else {
            vec![]
        };
        let hover = resp.hover_pos();
        self.cursor_world = hover.map(|h| self.view.to_world(h, rect)).or(self.cursor_world);
        let mut resolved: Option<Resolved> = None;
        if let (Some(h), true) = (hover, wants_point) {
            let raw = self.view.to_world(h, rect);
            let over = self.proc.snap_override().map(SnapModes::only);
            let settings = self.doc.settings;
            resolved = Some(resolve_cursor(
                &self.doc,
                raw,
                prompt.as_ref().and_then(|p| p.base),
                self.view.px(APERTURE_PX),
                &settings,
                over,
                &self.acquired,
                self.snap_cycle,
            ));
            if self.cycle_anchor.is_none_or(|a| a.distance(h) > 3.0) {
                self.snap_cycle = 0;
                self.cycle_anchor = None;
            }
        }
        self.acquire_tracking_points(ui, resolved, wants_point);
        let point = resolved.map(|r| r.point);
        let hot_grip = hover.and_then(|h| {
            grips
                .iter()
                .map(|g| (g.0, self.view.to_screen(g.0, rect).distance(h)))
                .filter(|(_, d)| *d <= GRIP_PX)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(p, _)| p)
        });
        if hover.is_some() {
            self.cursor_point = point.or(self.cursor_world);
        }

        // --- clicks
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.clicked_by(PointerButton::Primary) {
            if let (true, Some(p)) = (wants_point, point) {
                self.proc.submit_point(p, &mut self.doc);
            } else if let (true, Some(w)) = (picking, self.cursor_world) {
                match self.doc.pick(w, self.view.px(PICKBOX_PX)) {
                    Some(h) => self.proc.submit_entity(h, w, &mut self.doc),
                    None => self.log("No object found there."),
                }
            } else if let (Some(g), None) = (hot_grip, self.window_start) {
                // Every selected object with a grip on this spot moves together (shared corners).
                let tol = self.view.px(0.5);
                let targets = grips.iter().filter(|x| x.0.dist(g) <= tol).map(|x| (x.1, x.2)).collect();
                self.proc.run_with("GRIP", Box::new(GripCmd::new(targets, g)), &mut self.doc);
            } else if let (true, Some(w)) = (selecting, self.cursor_world) {
                match self.window_start.take() {
                    Some(start) => self.finish_window(start, w, shift),
                    None => match self.doc.pick(w, self.view.px(PICKBOX_PX)) {
                        Some(h) if shift => {
                            self.doc.selection.remove(&h);
                        }
                        Some(h) => {
                            // A grouped object brings its whole group.
                            for m in self.doc.with_group(h) {
                                self.doc.selection.insert(m);
                            }
                        }
                        None => self.window_start = Some(w),
                    },
                }
            }
        }
        if selecting && hot_grip.is_none() && resp.drag_started_by(PointerButton::Primary) {
            self.window_start = resp.interact_pointer_pos().map(|p| self.view.to_world(p - resp.drag_delta(), rect));
        }
        if selecting && resp.drag_stopped_by(PointerButton::Primary) {
            if let (Some(start), Some(end)) = (self.window_start.take(), self.cursor_world) {
                self.finish_window(start, end, shift);
            }
        }

        // --- draw
        let hovered = match (selecting || picking, self.window_start, self.cursor_world, hover) {
            (true, None, Some(w), Some(_)) => self.doc.pick(w, self.view.px(PICKBOX_PX)),
            _ => None,
        };
        let space = self.mspace.map_or(self.doc.active_space, |m| m.0);
        if space == 0 {
            if self.doc.settings.grid {
                self.draw_grid(&painter, rect);
            }
            self.draw_entities(&painter, self.view, rect, 0, hovered, false, None);
        } else if let Some((_, vr)) = active_vp {
            // The sheet with the paper view, then the active viewport's border in bold.
            let mv = self.view;
            self.view = paper_view;
            self.draw_layout(&painter, rect, space, None);
            self.view = mv;
            painter.rect_stroke(
                vr,
                CornerRadius::ZERO,
                Stroke::new(2.5, Color32::from_rgb(30, 120, 255)),
                StrokeKind::Middle,
            );
            if let Some(h) = hovered {
                // Highlight the hovered model object through the viewport.
                if let Some(e) = self.doc.drawing().entities.get(&h) {
                    let clipped = painter.with_clip_rect(vr);
                    draw_shape(
                        &clipped,
                        &self.view,
                        rect,
                        &e.shape,
                        Stroke::new(2.5, Color32::from_rgb(30, 120, 255)),
                        false,
                    );
                }
            }
        } else {
            self.draw_layout(&painter, rect, space, hovered);
        }

        if let Some(p) = point {
            let color = rgb(aci_rgb(layer_color(self.doc.drawing())));
            for s in self.proc.preview(p, &self.doc) {
                draw_shape(&painter, &self.view, rect, &s, Stroke::new(1.0, color.gamma_multiply(0.85)), false);
            }
        }
        for (p, ..) in &grips {
            let c = self.view.to_screen(*p, rect);
            let color =
                if Some(*p) == hot_grip { Color32::from_rgb(255, 80, 160) } else { Color32::from_rgb(30, 120, 255) };
            let r = Rect::from_center_size(c, vec2(9.0, 9.0));
            painter.rect_filled(r, CornerRadius::ZERO, color);
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, Color32::from_gray(20)), StrokeKind::Outside);
        }
        if let Some(track) = resolved.and_then(|r| r.polar) {
            draw_polar_track(&painter, &self.view, rect, &track);
        }
        draw_tracking(&painter, &self.view, rect, &self.acquired, resolved.and_then(|r| r.track));
        if let (Some(start), Some(end)) = (self.window_start, self.cursor_world) {
            draw_selection_window(&painter, self.view.to_screen(start, rect), self.view.to_screen(end, rect));
        }
        if let Some(h) = hover {
            ui.ctx().set_cursor_icon(CursorIcon::None);
            let at = point.map_or(h, |p| self.view.to_screen(p, rect));
            draw_crosshair(&painter, h, !wants_point);
            if let Some(s) = resolved.and_then(|r| r.snap) {
                draw_snap_marker(&painter, at, s.kind);
            }
            if self.doc.settings.dyn_input {
                if let Some(p) = &prompt {
                    let rel =
                        p.base.zip(point).map(|(b, q)| (b.dist(q), (q - b).angle().to_degrees().rem_euclid(360.0)));
                    draw_dynamic_input(&painter, h, &p.display(), &self.cmd_text, point.filter(|_| wants_point), rel);
                }
            }
        }
    }

    /// Object snap tracking: resting on a snap point for half a second acquires it (or
    /// releases it if already acquired). Up to 7 points; they are dropped when the command ends.
    fn acquire_tracking_points(&mut self, ui: &egui::Ui, resolved: Option<Resolved>, wants_point: bool) {
        if !self.proc.is_active() {
            self.acquired.clear();
        }
        let hit = resolved.and_then(|r| r.snap).filter(|_| wants_point && self.doc.settings.otrack);
        let Some(hit) = hit else {
            self.snap_hover = None;
            return;
        };
        let now = ui.input(|i| i.time);
        match self.snap_hover {
            Some((p, since, done)) if p == hit.point => {
                if !done && now - since >= 0.5 {
                    if let Some(i) = self.acquired.iter().position(|q| *q == p) {
                        self.acquired.remove(i);
                    } else {
                        if self.acquired.len() == 7 {
                            self.acquired.remove(0);
                        }
                        self.acquired.push(p);
                    }
                    self.snap_hover = Some((p, since, true));
                } else if !done {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            _ => {
                self.snap_hover = Some((hit.point, now, false));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
    }

    fn finish_window(&mut self, a: Vec2, b: Vec2, remove: bool) {
        let crossing = b.x < a.x; // right-to-left drag = crossing
        self.doc.last_crossing = (crossing && !remove).then(|| Aabb::from_points(a, b));
        let found: Vec<Handle> = self
            .doc
            .select_rect(Aabb::from_points(a, b), crossing)
            .into_iter()
            .flat_map(|h| self.doc.with_group(h))
            .collect();
        for h in found {
            if remove {
                self.doc.selection.remove(&h);
            } else {
                self.doc.selection.insert(h);
            }
        }
    }

    fn draw_grid(&self, painter: &egui::Painter, rect: Rect) {
        // Pick a power-of-ten spacing that is at least 10 px on screen; every 10th line is major.
        let s = &self.doc.settings;
        let mut step = 10f64.powf((self.view.px(10.0)).log10().ceil());
        if step * self.view.scale < 10.0 {
            step *= 10.0;
        }
        // With grid snap on, show the snap grid itself whenever it is legible.
        if s.grid_snap && s.snap_spacing * self.view.scale >= 6.0 {
            step = s.snap_spacing;
        }
        let vis = self.view.visible(rect);
        let minor = Color32::from_rgb(38, 44, 52);
        let major = Color32::from_rgb(50, 58, 68);
        let (x0, x1) = ((vis.min.x / step).floor() as i64, (vis.max.x / step).ceil() as i64);
        let (y0, y1) = ((vis.min.y / step).floor() as i64, (vis.max.y / step).ceil() as i64);
        if (x1 - x0) > 1000 || (y1 - y0) > 1000 {
            return;
        }
        for i in x0..=x1 {
            let x = self.view.to_screen(linework_core::v2(i as f64 * step, 0.0), rect).x;
            let c = if i == 0 {
                Color32::from_rgb(110, 50, 50)
            } else if i % 10 == 0 {
                major
            } else {
                minor
            };
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, c));
        }
        for j in y0..=y1 {
            let y = self.view.to_screen(linework_core::v2(0.0, j as f64 * step), rect).y;
            let c = if j == 0 {
                Color32::from_rgb(50, 100, 50)
            } else if j % 10 == 0 {
                major
            } else {
                minor
            };
            painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, c));
        }
    }

    /// Draw one space's entities through `view`. `vp` selects a per-viewport tessellation
    /// cache (viewports draw model space at their own scale); `light` = white paper.
    #[allow(clippy::too_many_arguments)]
    fn draw_entities(
        &mut self,
        painter: &egui::Painter,
        view: View,
        rect: Rect,
        space: u32,
        hovered: Option<Handle>,
        light: bool,
        vp: Option<Handle>,
    ) {
        let tess = match vp {
            None => &mut self.tess,
            Some(v) => self.vp_tess.entry(v).or_default(),
        };
        let d = self.doc.drawing();
        // Through a viewport, layers frozen in it (VPLAYER) are skipped.
        let vp_frozen: Vec<Handle> = vp
            .and_then(|v| match &d.entities.get(&v)?.shape {
                Shape::Viewport { frozen, .. } => Some(frozen.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let vis = view.visible(rect);
        let mut handles: Vec<Handle> = self.doc.index().query(vis).collect();
        handles.sort_unstable(); // creation order = draw order
                                 // Images go underneath everything, then hatches.
        handles.sort_by_key(|h| match d.entities.get(h).map(|e| &e.shape) {
            Some(Shape::Image { .. }) => 0,
            Some(Shape::Hatch { .. }) => 1,
            _ => 2,
        });
        for h in handles {
            let Some(e) = d.entities.get(&h) else { continue };
            if e.space != space || !d.is_visible(e) || vp_frozen.contains(&e.layer) || !e.shape.touches_rect(&vis) {
                continue; // e.g. a huge circle that surrounds the whole view
            }
            let color = ink(d.effective_color(e), light);
            let selected = self.doc.selection.contains(&h);
            // Lineweights at true size (mm → px at 96 dpi) when LWT is on; thin lines stay 1 px.
            let lw = if self.doc.settings.lwdisplay {
                (d.effective_lineweight(e) as f32 / 100.0 * 96.0 / 25.4).max(1.0)
            } else {
                1.0
            };
            let width = if hovered == Some(h) { lw.max(2.5) } else { lw };
            let stroke = Stroke::new(width, color);
            if let Shape::Hatch { solid, lines, .. } = &e.shape {
                let version = self.doc.version_of(h);
                // Pattern lines closer than 2 px on screen read as a tint, so draw one.
                let min_gap = lines
                    .iter()
                    .map(|l| l.offset.dot(Vec2::from_polar(1.0, l.angle).perp()).abs())
                    .fold(f64::MAX, f64::min);
                let tint = !*solid && min_gap * view.scale < 2.0;
                if *solid || tint {
                    let tris = tess.get_with((h, 1), version, || triangulate(&e.shape.hatch_polygons()));
                    let fill = if tint { color.gamma_multiply(0.35) } else { color };
                    painter.add(mesh_of(tris, &view, rect, fill));
                }
                if !*solid && !tint {
                    let segs = tess.get_with((h, 0), version, || {
                        linework_core::hatch::pattern_segments(&e.shape.hatch_polygons(), lines, 200_000)
                            .unwrap_or_default()
                    });
                    draw_paths(painter, &view, rect, segs, stroke, false);
                }
                if selected {
                    for path in e.shape.flatten(view.px(0.3)) {
                        let pts: Vec<Pos2> = path.iter().map(|p| view.to_screen(*p, rect)).collect();
                        painter.extend(EShape::dashed_line(&pts, Stroke::new(1.5, color), 6.0, 4.0));
                    }
                }
            } else if let Shape::Dimension { cache, .. } = &e.shape {
                let version = self.doc.version_of(h);
                for (i, child) in cache.iter().enumerate() {
                    match child {
                        Shape::Hatch { .. } => {
                            let tris =
                                tess.get_with((h, i as u32 + 1), version, || triangulate(&child.hatch_polygons()));
                            painter.add(mesh_of(tris, &view, rect, color));
                        }
                        Shape::Text { .. } => {
                            let lines = tess.text((h, i as u32 + 1), version, child);
                            draw_text_cached(painter, &view, rect, &lines, stroke, false);
                        }
                        _ => {
                            let paths = tess.get((h, i as u32 + 1), version, child, &(vec![], 1.0), &view);
                            draw_paths(painter, &view, rect, paths, stroke, selected);
                        }
                    }
                }
            } else if let Shape::Insert { cache, attribs, .. } = &e.shape {
                let version = self.doc.version_of(h);
                for (i, child) in cache.iter().enumerate() {
                    let Some(color) = d.child_color(e, child) else { continue };
                    let st = Stroke::new(width, ink(color, light));
                    if matches!(child.shape, Shape::Text { .. } | Shape::MText { .. }) {
                        let lines = tess.text((h, i as u32 + 1), version, &child.shape);
                        draw_text_cached(painter, &view, rect, &lines, st, selected);
                    } else if matches!(child.shape, Shape::Point { .. }) {
                        draw_shape(painter, &view, rect, &child.shape, st, selected);
                    } else {
                        let pattern = match child.linetype.as_deref() {
                            Some(n) if n.eq_ignore_ascii_case("ByBlock") => d.effective_pattern(e),
                            _ => d.effective_pattern(child),
                        };
                        let paths = tess.get((h, i as u32 + 1), version, &child.shape, &pattern, &view);
                        draw_paths(painter, &view, rect, paths, st, selected);
                    }
                }
                for (j, a) in attribs.iter().enumerate().filter(|(_, a)| !a.invisible) {
                    let lines = tess.text((h, 1_000_000 + j as u32), version, &a.text);
                    draw_text_cached(painter, &view, rect, &lines, stroke, selected);
                }
            } else if matches!(e.shape, Shape::Text { .. } | Shape::MText { .. } | Shape::AttDef { .. }) {
                let lines = tess.text((h, 0), self.doc.version_of(h), &e.shape);
                // MTEXT lines show the paragraph's box when selected, not each line's.
                let line_sel = selected && !matches!(e.shape, Shape::MText { .. });
                draw_text_cached(painter, &view, rect, &lines, stroke, line_sel);
                if let (true, Shape::MText { .. }, Some(f)) = (selected, &e.shape, e.shape.box_frame()) {
                    let mut ring: Vec<Pos2> = f.corners().iter().map(|p| view.to_screen(*p, rect)).collect();
                    ring.push(ring[0]);
                    painter.extend(EShape::dashed_line(&ring, stroke, 4.0, 3.0));
                }
            } else if matches!(e.shape, Shape::Point { .. }) {
                draw_shape(painter, &view, rect, &e.shape, stroke, selected);
            } else if let Shape::Image { path, pos, u, v } = &e.shape {
                let c = [*pos, *pos + *u, *pos + *u + *v, *pos + *v].map(|p| view.to_screen(p, rect));
                draw_image(painter, path, c);
                let paths = tess.get((h, 0), self.doc.version_of(h), &e.shape, &(vec![], 1.0), &view);
                draw_paths(painter, &view, rect, paths, stroke, selected);
            } else if matches!(e.shape, Shape::Polyline { width, .. } if width * view.scale >= 1.0) {
                // Wide polylines: filled band (zoom-independent, cached); selected also shows
                // the dashed centerline.
                let version = self.doc.version_of(h);
                let pieces = tess.get_with((h, 2), version, || e.shape.width_band().unwrap_or_default());
                let mut mesh = egui::epaint::Mesh::default();
                for piece in pieces {
                    let base = mesh.vertices.len() as u32;
                    for p in piece {
                        mesh.colored_vertex(view.to_screen(*p, rect), color);
                    }
                    for k in 1..piece.len().saturating_sub(1) as u32 {
                        mesh.add_triangle(base, base + k, base + k + 1);
                    }
                }
                painter.add(EShape::mesh(mesh));
                if selected {
                    let paths = tess.get((h, 0), version, &e.shape, &(vec![], 1.0), &view);
                    draw_paths(painter, &view, rect, paths, Stroke::new(1.0, Color32::from_gray(40)), true);
                }
            } else {
                let pattern = d.effective_pattern(e);
                let paths = tess.get((h, 0), self.doc.version_of(h), &e.shape, &pattern, &view);
                draw_paths(painter, &view, rect, paths, stroke, selected);
            }
        }
    }

    fn layer_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_layers;
        egui::Window::new("Layer Properties").open(&mut open).default_width(620.0).show(ctx, |ui| {
            ui.add_enabled_ui(!self.proc.is_active(), |ui| self.layer_table(ui));
            if self.proc.is_active() {
                ui.label("Finish or cancel the current command to edit layers.");
            }
        });
        self.show_layers = open;
    }

    fn layer_table(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("➕ New layer").clicked() {
                let d = self.doc.drawing();
                let name = (1..).map(|i| format!("Layer{i}")).find(|n| d.layer_by_name(n).is_none()).unwrap();
                self.doc.add_layer(Layer::new(name));
            }
        });
        ui.separator();
        let d = self.doc.drawing();
        let current = d.current_layer;
        let mut rows: Vec<(Handle, Layer)> = d.layers.iter().map(|(h, l)| (*h, l.clone())).collect();
        rows.sort_by_key(|a| a.1.name.to_lowercase());
        let mut make_current = None;
        let mut delete = None;
        let mut renames = vec![];
        let mut updates = vec![];
        // In MSPACE, a "VP Freeze" column freezes layers in the active viewport only.
        let vp_frozen: Option<(Handle, Vec<Handle>)> =
            self.mspace.and_then(|(_, vp)| match &self.doc.drawing().entities.get(&vp)?.shape {
                Shape::Viewport { frozen, .. } => Some((vp, frozen.clone())),
                _ => None,
            });
        let mut vp_toggle: Option<Handle> = None;

        egui::Grid::new("layers").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for h in ["Cur", "Name", "On", "Freeze", "Lock", "Plot", "Color", "Linetype", "Lineweight", ""] {
                ui.strong(h);
                if h == "Freeze" && vp_frozen.is_some() {
                    ui.strong("VP Freeze");
                }
            }
            ui.end_row();
            for (h, layer) in rows {
                let mut l = layer.clone();
                if ui.radio(h == current, "").on_hover_text("Set current").clicked() && !l.frozen {
                    make_current = Some(h);
                }
                if l.name == "0" {
                    ui.label("0");
                } else {
                    let buf = self.layer_names.entry(h).or_insert_with(|| l.name.clone());
                    let r = ui.add(egui::TextEdit::singleline(buf).desired_width(120.0));
                    if r.lost_focus() && *buf != l.name {
                        renames.push((h, buf.clone()));
                    }
                }
                ui.checkbox(&mut l.on, "");
                ui.add_enabled(h != current, egui::Checkbox::without_text(&mut l.frozen))
                    .on_disabled_hover_text("The current layer cannot be frozen");
                if let Some((_, frozen)) = &vp_frozen {
                    let mut f = frozen.contains(&h);
                    if ui.checkbox(&mut f, "").on_hover_text("Frozen in this viewport only").changed() {
                        vp_toggle = Some(h);
                    }
                }
                ui.checkbox(&mut l.locked, "");
                ui.checkbox(&mut l.plot, "");
                ui.horizontal(|ui| {
                    let (r, p) = ui.allocate_painter(vec2(14.0, 14.0), Sense::hover());
                    p.rect_filled(r.rect, CornerRadius::same(2), rgb(aci_rgb(l.color)));
                    ui.add(egui::DragValue::new(&mut l.color).range(1..=255).speed(0.2));
                });
                let ltnames: Vec<String> = self.doc.drawing().linetypes.values().map(|lt| lt.name.clone()).collect();
                egui::ComboBox::from_id_salt(("lt", h)).width(100.0).selected_text(&l.linetype).show_ui(ui, |ui| {
                    for n in ltnames {
                        ui.selectable_value(&mut l.linetype, n.clone(), n);
                    }
                });
                egui::ComboBox::from_id_salt(("lw", h))
                    .width(80.0)
                    .selected_text(lineweight_label(l.lineweight))
                    .show_ui(ui, |ui| {
                        for &w in LINEWEIGHTS {
                            ui.selectable_value(&mut l.lineweight, w, lineweight_label(w));
                        }
                    });
                if ui.small_button("🗑").on_hover_text("Delete layer").clicked() {
                    delete = Some(h);
                }
                ui.end_row();
                if l != layer {
                    updates.push((h, l));
                }
            }
        });

        for (h, l) in updates {
            self.doc.set_layer(h, l);
        }
        if let (Some(layer), Some((vp, _))) = (vp_toggle, &vp_frozen) {
            if let Some(mut e) = self.doc.drawing().entities.get(vp).cloned() {
                if let Shape::Viewport { frozen, .. } = &mut e.shape {
                    match frozen.iter().position(|f| *f == layer) {
                        Some(i) => {
                            frozen.remove(i);
                        }
                        None => frozen.push(layer),
                    }
                }
                self.doc.replace_entity(*vp, e);
            }
        }
        for (h, name) in renames {
            let name = name.trim().to_string();
            let clash = self.doc.drawing().layer_by_name(&name).is_some_and(|o| o != h);
            if name.is_empty() || clash || name.contains(['<', '>', '/', '\\', '"', ':', ';', '?', '*', '|', '=', '`'])
            {
                self.log(format!("Invalid or duplicate layer name \"{name}\""));
                self.layer_names.remove(&h);
            } else if let Some(mut l) = self.doc.drawing().layers.get(&h).cloned() {
                l.name = name;
                self.doc.set_layer(h, l);
            }
        }
        if let Some(h) = make_current {
            self.doc.set_current_layer(h);
        }
        if let Some(h) = delete {
            if let Err(e) = self.doc.delete_layer(h) {
                self.log(e);
            }
            self.layer_names.remove(&h);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("Drafting Settings").open(&mut open).resizable(false).show(ctx, |ui| {
            let s = &mut self.doc.settings;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.checkbox(&mut s.osnap, egui::RichText::new("Object snap on (F3)").strong());
                    ui.add_space(4.0);
                    snap_mode_checkboxes(ui, &mut s.modes);
                    ui.label(
                        egui::RichText::new("Tip: type END, MID, TAN… at a point prompt\nfor a one-shot override.")
                            .small(),
                    );
                });
                ui.separator();
                ui.vertical(|ui| {
                    let mut polar = s.polar;
                    if ui.checkbox(&mut polar, egui::RichText::new("Polar tracking on (F10)").strong()).changed() {
                        s.set_polar(polar);
                    }
                    egui::ComboBox::from_label("Increment angle")
                        .selected_text(format!("{}°", s.polar_increment))
                        .show_ui(ui, |ui| {
                            for a in [90.0, 60.0, 45.0, 30.0, 22.5, 18.0, 15.0, 10.0, 5.0] {
                                ui.selectable_value(&mut s.polar_increment, a, format!("{a}°"));
                            }
                        });
                    ui.add_space(8.0);
                    ui.checkbox(&mut s.grid_snap, egui::RichText::new("Grid snap on (F9)").strong());
                    ui.horizontal(|ui| {
                        ui.label("Snap spacing");
                        ui.add(egui::DragValue::new(&mut s.snap_spacing).range(1e-6..=1e9).speed(0.1));
                    });
                    ui.checkbox(&mut s.grid, "Display grid (F7)");
                    let mut ortho = s.ortho;
                    if ui.checkbox(&mut ortho, "Ortho (F8)").changed() {
                        s.set_ortho(ortho);
                    }
                });
            });
        });
        self.show_settings = open;
    }

    /// Properties palette: edits the selection, or the properties for new objects when
    /// nothing is selected. Each change is one undoable step.
    /// Quick Properties: a small panel beside the selection (while no command runs and the
    /// full palette is closed) with the layer, color and the main geometry values.
    fn quick_properties(&mut self, ctx: &egui::Context) {
        if !self.quick_props || self.show_props || self.proc.is_active() || self.doc.selection.is_empty() {
            return;
        }
        let d = self.doc.drawing();
        let sel: Vec<Handle> = self.doc.selection.iter().copied().filter(|h| d.entities.contains_key(h)).collect();
        let Some(bb) = sel.iter().filter_map(|h| self.doc.index().box_of(*h)).reduce(Aabb::union) else { return };
        // Beside the selection's top-right corner, kept on the canvas.
        let r = self.canvas_rect;
        let corner = self.view.to_screen(linework_core::v2(bb.max.x, bb.max.y), r);
        let at =
            pos2(corner.x.clamp(r.min.x + 8.0, r.max.x - 260.0) + 12.0, corner.y.clamp(r.min.y + 8.0, r.max.y - 160.0));
        let ents: Vec<Entity> = sel.iter().map(|h| d.entities[h].clone()).collect();
        let layers: Vec<(Handle, String)> = d.layers.iter().map(|(h, l)| (*h, l.name.clone())).collect();
        let title =
            if ents.len() == 1 { ents[0].shape.kind_name().to_string() } else { format!("{} objects", ents.len()) };
        let mut new_layer = None;
        let mut new_color = None;
        let mut new_shape = None;
        egui::Area::new(egui::Id::unique("quick-props")).fixed_pos(at).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(240.0);
                ui.strong(title);
                egui::Grid::new("qp").num_columns(2).show(ui, |ui| {
                    let mut layer = Some(ents[0].layer).filter(|l| ents.iter().all(|e| e.layer == *l));
                    let text =
                        layer.and_then(|h| layers.iter().find(|l| l.0 == h)).map_or("*VARIES*".into(), |l| l.1.clone());
                    ui.label("Layer");
                    egui::ComboBox::from_id_salt("qp-layer").width(140.0).selected_text(text).show_ui(ui, |ui| {
                        for (h, n) in &layers {
                            if ui.selectable_value(&mut layer, Some(*h), n).clicked() {
                                new_layer = Some(*h);
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Color");
                    let mut color = Some(ents[0].color).filter(|c| ents.iter().all(|e| e.color == *c));
                    new_color = color_combo(ui, "qp-color", &mut color);
                    ui.end_row();
                });
                if ents.len() == 1 {
                    new_shape = edit_geometry(ui, "qp", &ents[0].shape);
                }
            });
        });
        if new_layer.is_some() || new_color.is_some() || new_shape.is_some() {
            self.doc.begin("QUICKPROPERTIES");
            for (h, mut e) in sel.into_iter().zip(ents) {
                if let Some(l) = new_layer {
                    e.layer = l;
                }
                if let Some(c) = new_color {
                    e.color = c;
                }
                if let Some(s) = &new_shape {
                    e.shape = s.clone();
                }
                self.doc.replace_entity(h, e);
            }
            self.doc.commit();
        }
    }

    fn properties_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_props;
        egui::Window::new("Properties").open(&mut open).default_width(280.0).default_pos([16.0, 120.0]).show(
            ctx,
            |ui| {
                ui.add_enabled_ui(!self.proc.is_active(), |ui| self.properties_ui(ui));
            },
        );
        self.show_props = open;
    }

    fn properties_ui(&mut self, ui: &mut egui::Ui) {
        let d = self.doc.drawing();
        let ltnames: Vec<String> = d.linetypes.values().map(|lt| lt.name.clone()).collect();
        let sel: Vec<Handle> = self.doc.selection.iter().copied().filter(|h| d.entities.contains_key(h)).collect();
        if sel.is_empty() {
            ui.label(egui::RichText::new("No selection — properties for new objects").italics());
            let (mut color, mut lt, mut lw) = (d.cecolor, d.celtype.clone(), d.celweight);
            let mut ltscale = d.ltscale;
            let changed = egui::Grid::new("cur-props").num_columns(2).show(ui, |ui| {
                ui.label("Color");
                let a = color_combo(ui, "cur-color", &mut Some(color)).inspect(|c| color = *c).is_some();
                ui.end_row();
                ui.label("Linetype");
                let b =
                    linetype_combo(ui, "cur-lt", &mut Some(lt.clone()), &ltnames).inspect(|v| lt = v.clone()).is_some();
                ui.end_row();
                ui.label("Lineweight");
                let c = lineweight_combo(ui, "cur-lw", &mut Some(lw)).inspect(|v| lw = *v).is_some();
                ui.end_row();
                ui.label("Global LT scale");
                let e = ui.add(egui::DragValue::new(&mut ltscale).range(1e-6..=1e6).speed(0.05)).changed();
                ui.end_row();
                (a || b || c, e)
            });
            let (props, scale) = changed.inner;
            if props {
                self.doc.set_current_properties(color, lt, lw);
            }
            if scale {
                self.doc.set_ltscale(ltscale);
            }
            return;
        }
        let ents: Vec<Entity> = sel.iter().map(|h| d.entities[h].clone()).collect();
        let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
        for e in &ents {
            *kinds.entry(e.shape.kind_name()).or_default() += 1;
        }
        ui.strong(kinds.iter().map(|(k, n)| format!("{k} ×{n}")).collect::<Vec<_>>().join(", "));
        // A field shows its common value, or blank ("*VARIES*") when the selection differs.
        fn common<T: PartialEq + Clone>(v: impl Iterator<Item = T>) -> Option<T> {
            let mut it = v;
            let first = it.next()?;
            it.all(|x| x == first).then_some(first)
        }
        let mut layer = common(ents.iter().map(|e| e.layer));
        let mut color = common(ents.iter().map(|e| e.color));
        let mut lt = common(ents.iter().map(|e| e.linetype.clone()));
        let mut lw = common(ents.iter().map(|e| e.lineweight));
        let mut lts = common(ents.iter().map(|e| e.ltscale.to_bits())).map(f64::from_bits);
        let layers: Vec<(Handle, String)> = d.layers.iter().map(|(h, l)| (*h, l.name.clone())).collect();
        let mut edit: Option<EntityEdit> = None;
        egui::Grid::new("sel-props").num_columns(2).show(ui, |ui| {
            ui.label("Layer");
            let text =
                layer.and_then(|h| layers.iter().find(|l| l.0 == h)).map_or("*VARIES*".to_string(), |l| l.1.clone());
            egui::ComboBox::from_id_salt("sel-layer").selected_text(text).show_ui(ui, |ui| {
                for (h, n) in &layers {
                    if ui.selectable_value(&mut layer, Some(*h), n).clicked() {
                        let h = *h;
                        edit = Some(Box::new(move |e: &mut Entity| e.layer = h));
                    }
                }
            });
            ui.end_row();
            ui.label("Color");
            if let Some(c) = color_combo(ui, "sel-color", &mut color) {
                edit = Some(Box::new(move |e: &mut Entity| e.color = c));
            }
            ui.end_row();
            ui.label("Linetype");
            if let Some(v) = linetype_combo(ui, "sel-lt", &mut lt, &ltnames) {
                edit = Some(Box::new(move |e: &mut Entity| e.linetype = v.clone()));
            }
            ui.end_row();
            ui.label("Lineweight");
            if let Some(v) = lineweight_combo(ui, "sel-lw", &mut lw) {
                edit = Some(Box::new(move |e: &mut Entity| e.lineweight = v));
            }
            ui.end_row();
            ui.label("Linetype scale");
            let mut v = lts.unwrap_or(1.0);
            if ui.add(egui::DragValue::new(&mut v).range(1e-6..=1e6).speed(0.05)).changed() {
                lts = Some(v);
                edit = Some(Box::new(move |e: &mut Entity| e.ltscale = v));
            }
            ui.end_row();
        });
        let mut new_shape = None;
        if ents.len() == 1 {
            ui.separator();
            new_shape = edit_geometry(ui, "pal", &ents[0].shape);
            for (k, v) in geometry_info(&ents[0].shape) {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(k).weak());
                    ui.label(egui::RichText::new(v).monospace());
                });
            }
        }
        if let (Some(s), Some(&h)) = (new_shape, sel.first()) {
            let e = Entity { shape: s, ..ents[0].clone() };
            self.doc.replace_entity(h, e);
            return;
        }
        if let Some(f) = edit {
            self.doc.begin("PROPERTIES");
            for (h, mut e) in sel.into_iter().zip(ents) {
                f(&mut e);
                self.doc.replace_entity(h, e);
            }
            self.doc.commit();
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(action) = self.confirm.clone() else { return };
        let mut choice = None;
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label("Save changes to the current drawing?");
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Don't save").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(2);
                    }
                });
            });
        match choice {
            Some(0) => {
                self.confirm = None;
                let saved = match self.doc.path.clone() {
                    Some(p) => self.save_to(&p, true),
                    None => {
                        self.save_as_dialog();
                        self.handle_requests(ctx);
                        !self.doc.is_dirty()
                    }
                };
                if saved {
                    self.perform(action, ctx);
                }
            }
            Some(1) => {
                self.confirm = None;
                self.perform(action, ctx);
            }
            Some(_) => self.confirm = None,
            None => {}
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let name = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or("Drawing1".into(), |n| n.to_string_lossy().to_string());
        let title = format!("LineWork — {name}{}", if self.doc.is_dirty() { " *" } else { "" });
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

impl Drop for LineWorkApp {
    /// A clean exit: this session's autosaves aren't needed for recovery.
    fn drop(&mut self) {
        crate::autosave::discard_all_of_this_process();
    }
}

impl eframe::App for LineWorkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.doc.is_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(PendingAction::Quit);
        }
        self.poll_background_open(&ctx);
        self.autosave(&ctx);
        self.recovery_window(&ctx);
        self.preview_window(&ctx);
        self.plot_dialog_window(&ctx);
        self.text_style_window(&ctx);
        self.dimstyle_window(&ctx);
        self.handle_global_keys(&ctx);

        egui::Panel::top("menu").show(ui, |ui| {
            self.menu_bar(ui);
            self.toolbar(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("cmdline").resizable(false).show(ui, |ui| self.command_line(ui));
        egui::Panel::bottom("tabs").resizable(false).show(ui, |ui| self.tabs_bar(ui));
        self.sync_space();
        self.doc.active_viewport = self.mspace.map(|m| m.1);
        self.doc.view_area = Some(self.view.visible(self.canvas_rect));
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.canvas(ui));

        self.layer_window(&ctx);
        self.settings_window(&ctx);
        self.rename_window(&ctx);
        self.properties_window(&ctx);
        self.quick_properties(&ctx);
        self.confirm_dialog(&ctx);
        self.handle_requests(&ctx);
        self.update_title(&ctx);
    }
}

// ------------------------------------------------------------------ helpers

fn cmd_line_id() -> egui::Id {
    egui::Id::unique("command-line")
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn layer_color(d: &Drawing) -> u8 {
    d.layers.get(&d.current_layer).map_or(7, |l| l.color)
}

fn layer_label(l: &Layer) -> String {
    let mut s = l.name.clone();
    if !l.on {
        s += "  (off)";
    }
    if l.frozen {
        s += "  (frozen)";
    }
    if l.locked {
        s += "  🔒";
    }
    s
}

const LINEWEIGHTS: &[i16] =
    &[LW_DEFAULT, 0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140, 158, 200, 211];

fn lineweight_label(w: i16) -> String {
    if w < 0 {
        "Default".into()
    } else {
        format!("{:.2} mm", w as f32 / 100.0)
    }
}

fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str) -> bool {
    if ui
        .add(egui::Button::selectable(*on, egui::RichText::new(label).monospace().small()))
        .on_hover_text(tip)
        .clicked()
    {
        *on = !*on;
        return true;
    }
    false
}

fn snap_mode_checkboxes(ui: &mut egui::Ui, modes: &mut SnapModes) {
    for k in SnapKind::ALL {
        let mut on = modes.has(k);
        if ui.checkbox(&mut on, format!("{}  ({})", k.label(), k.abbrev())).changed() {
            modes.set(k, on);
        }
    }
    ui.horizontal(|ui| {
        if ui.small_button("Select all").clicked() {
            *modes = SnapModes(u16::MAX);
        }
        if ui.small_button("Clear all").clicked() {
            *modes = SnapModes::NONE;
        }
    });
}

/// Cache of flattened geometry. Tolerances are quantised to powers of two of ~0.3 px, so
/// zooming re-flattens only when the zoom level crosses a factor of two.
#[derive(Default)]
struct TessCache {
    bucket: i32,
    /// (handle, child index) → (entity version, linetype key, dashed paths). Child 0 is the
    /// entity itself; block references cache each nested entity as child 1, 2, …
    map: HashMap<(Handle, u32), CachedPaths>,
    /// Zoom-independent entries (see `get_with`).
    fixed: HashMap<(Handle, u32), (u64, Paths)>,
    /// Text lines with their glyph geometry (built on first readable draw).
    text: HashMap<(Handle, u32), (u64, std::rc::Rc<TextLines>)>,
}

/// Plot dialog settings.
struct PlotDialog {
    path: String,
    /// Index into `PAPER_SIZES`.
    paper: usize,
    landscape: bool,
    scale: String,
    styles: linework_core::plot::PlotStyles,
}

/// What a background import delivers.
type ImportResult = Result<(Drawing, dxf::DxfReport), String>;

/// One displayed line of text: the single-line shape, its box, and its glyphs in world
/// coordinates (zoom-independent, so built once per edit).
/// Underlines, overlines and strike-throughs of formatted MTEXT come along as `rules`.
#[derive(Default)]
struct TextLines {
    lines: Vec<(Shape, TextFrame, std::cell::OnceCell<linework_core::font::TextGeometry>)>,
    rules: Vec<Vec<Vec2>>,
}

/// The single-line texts a text-like shape displays.
fn text_lines(s: &Shape) -> TextLines {
    let shapes = match s {
        Shape::Text { .. } => vec![s.clone()],
        Shape::MText { .. } => linework_core::mtext::layout(s),
        Shape::AttDef { .. } => s.attdef_display().into_iter().collect(),
        _ => vec![],
    };
    let mut out = TextLines::default();
    for l in shapes {
        match l {
            Shape::Line { a, b } => out.rules.push(vec![a, b]),
            _ => {
                if let Some(f) = l.text_frame() {
                    out.lines.push((l, f, std::cell::OnceCell::new()));
                }
            }
        }
    }
    out
}

type Paths = Vec<Vec<Vec2>>;
/// (entity version, linetype key, paths)
type CachedPaths = (u64, u64, Paths);

impl TessCache {
    fn text(&mut self, h: (Handle, u32), version: u64, s: &Shape) -> std::rc::Rc<TextLines> {
        let entry = self.text.entry(h).or_insert_with(|| (u64::MAX, Default::default()));
        if entry.0 != version {
            *entry = (version, std::rc::Rc::new(text_lines(s)));
        }
        entry.1.clone()
    }

    /// Cached zoom-independent geometry (hatch patterns, fills), rebuilt when the entity changes.
    fn get_with(&mut self, h: (Handle, u32), version: u64, build: impl FnOnce() -> Vec<Vec<Vec2>>) -> &Vec<Vec<Vec2>> {
        // Stored under a key no zoom bucket can produce, so zooming never discards it.
        let entry = self.fixed.entry(h).or_insert_with(|| (u64::MAX, vec![]));
        if entry.0 != version {
            *entry = (version, build());
        }
        &entry.1
    }

    /// Flattened (and dashed) paths for an entity. Linetype patterns whose repeat would be
    /// under 4 px on screen are drawn continuous, as CAD programs do.
    fn get(
        &mut self,
        h: (Handle, u32),
        version: u64,
        shape: &Shape,
        pattern: &(Vec<f64>, f64),
        view: &View,
    ) -> &Vec<Vec<Vec2>> {
        let bucket = view.px(0.3).log2().floor() as i32;
        if bucket != self.bucket {
            self.map.clear();
            self.bucket = bucket;
        }
        let (pat, scale) = pattern;
        let period = pat.iter().map(|x| x.abs()).sum::<f64>() * scale;
        let dashed = !pat.is_empty() && period * view.scale >= 4.0;
        let key = if dashed {
            use std::hash::{Hash, Hasher};
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            pat.iter().for_each(|x| x.to_bits().hash(&mut hs));
            scale.to_bits().hash(&mut hs);
            hs.finish() | 1
        } else {
            0
        };
        let entry = self.map.entry(h).or_insert_with(|| (u64::MAX, 0, vec![]));
        if entry.0 != version || entry.1 != key {
            let paths = shape.flatten(2f64.powi(bucket));
            let paths = if dashed {
                paths.iter().flat_map(|p| linework_core::linetype::apply_pattern(p, pat, *scale)).collect()
            } else {
                paths
            };
            *entry = (version, key, paths);
        }
        &entry.2
    }
}

fn draw_paths(painter: &egui::Painter, view: &View, rect: Rect, paths: &[Vec<Vec2>], stroke: Stroke, dashed: bool) {
    for path in paths {
        let pts: Vec<Pos2> = path.iter().map(|p| view.to_screen(*p, rect)).collect();
        if pts.len() == 1 {
            painter.circle_filled(pts[0], (stroke.width * 0.5).max(1.0), stroke.color); // linetype dot
            continue;
        }
        if dashed {
            painter.extend(EShape::dashed_line(&pts, stroke, 6.0, 4.0));
        } else {
            painter.add(EShape::line(pts, stroke));
        }
    }
}

/// Draw any shape: curves are flattened at ~0.3 px chord error; text and points are special.
fn draw_shape(painter: &egui::Painter, view: &View, rect: Rect, s: &Shape, stroke: Stroke, dashed: bool) {
    match s {
        Shape::Point { p } => {
            let c = view.to_screen(*p, rect);
            painter.circle_filled(c, 1.5 * stroke.width.max(1.0), stroke.color);
            if dashed {
                painter.rect_stroke(
                    Rect::from_center_size(c, vec2(8.0, 8.0)),
                    CornerRadius::ZERO,
                    stroke,
                    StrokeKind::Middle,
                );
            }
        }
        Shape::Text { .. } => draw_text(painter, view, rect, s, stroke, dashed),
        // Previews of block references and dimensions: draw what they contain.
        Shape::Insert { .. } | Shape::Dimension { .. } => {
            for c in s.children() {
                draw_shape(painter, view, rect, c, stroke, dashed);
            }
        }
        Shape::Hatch { solid: true, .. } => {
            painter.add(mesh_of(&triangulate(&s.hatch_polygons()), view, rect, stroke.color));
        }
        Shape::AttDef { .. } => {
            if let Some(t) = s.attdef_display() {
                draw_text(painter, view, rect, &t, stroke, dashed);
            }
        }
        Shape::MText { .. } => {
            for line in linework_core::mtext::layout(s) {
                draw_text(painter, view, rect, &line, stroke, false);
            }
            if let (true, Some(f)) = (dashed, s.box_frame()) {
                let mut ring: Vec<Pos2> = f.corners().iter().map(|p| view.to_screen(*p, rect)).collect();
                ring.push(ring[0]);
                painter.extend(EShape::dashed_line(&ring, stroke, 4.0, 3.0));
            }
        }
        _ => draw_paths(painter, view, rect, &s.flatten(view.px(0.3)), stroke, dashed),
    }
}

/// Text is drawn from its font's glyphs (see `linework_core::font`): the same geometry the
/// plotter writes and the same box picking and snapping use.
fn draw_text(painter: &egui::Painter, view: &View, rect: Rect, s: &Shape, stroke: Stroke, selected: bool) {
    draw_text_cached(painter, view, rect, &text_lines(s), stroke, selected);
}

/// Draw cached text lines; a selected MTEXT also shows its whole box.
fn draw_text_cached(
    painter: &egui::Painter,
    view: &View,
    rect: Rect,
    lines: &TextLines,
    stroke: Stroke,
    selected: bool,
) {
    for (line, frame, geom) in &lines.lines {
        draw_text_line(painter, view, rect, line, frame, geom, stroke, selected);
    }
    if !lines.rules.is_empty() {
        draw_paths(painter, view, rect, &lines.rules, stroke, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_line(
    painter: &egui::Painter,
    view: &View,
    rect: Rect,
    s: &Shape,
    frame: &TextFrame,
    geom: &std::cell::OnceCell<linework_core::font::TextGeometry>,
    stroke: Stroke,
    selected: bool,
) {
    if !view.visible(rect).intersects(&frame_box(frame)) {
        return;
    }
    let c = frame.corners().map(|p| view.to_screen(p, rect));
    let screen_h = frame.height * view.scale;
    if selected || screen_h < 2.0 {
        // Too small to read ("greeking"), or selected: show the box.
        let mut ring = c.to_vec();
        ring.push(c[0]);
        if selected {
            painter.extend(EShape::dashed_line(&ring, stroke, 4.0, 3.0));
        } else {
            painter.add(EShape::line(ring, Stroke::new(1.0, stroke.color.gamma_multiply(0.5))));
        }
        if screen_h < 2.0 {
            return;
        }
    }
    let g = geom.get_or_init(|| s.text_geometry().unwrap_or_default());
    // Stroke fonts: polylines in the entity's pen; TrueType fonts: filled glyphs.
    if !g.strokes.is_empty() {
        draw_paths(painter, view, rect, &g.strokes, stroke, false);
    }
    if !g.tri_indices.is_empty() {
        let mut mesh = egui::epaint::Mesh::default();
        mesh.vertices.reserve(g.tri_vertices.len());
        for p in &g.tri_vertices {
            mesh.colored_vertex(view.to_screen(*p, rect), stroke.color);
        }
        mesh.indices = g.tri_indices.clone();
        painter.add(EShape::mesh(mesh));
    }
}

fn frame_box(f: &TextFrame) -> Aabb {
    let c = f.corners();
    c.iter().fold(Aabb::from_points(c[0], c[0]), |b, p| b.union(Aabb::from_points(*p, *p)))
}

/// Acquired tracking points (small crosses) and the alignment path(s) the cursor is on.
fn draw_tracking(painter: &egui::Painter, view: &View, rect: Rect, acquired: &[Vec2], hit: Option<TrackHit>) {
    let green = Color32::from_rgb(110, 200, 120);
    for p in acquired {
        let c = view.to_screen(*p, rect);
        painter.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], Stroke::new(1.5, green));
        painter.line_segment([c - vec2(0.0, 5.0), c + vec2(0.0, 5.0)], Stroke::new(1.5, green));
    }
    let Some(t) = hit else { return };
    let at = view.to_screen(t.point, rect);
    for (origin, angle) in std::iter::once(t.first).chain(t.second) {
        let dir = linework_core::coords::polar_deg(1.0, angle);
        // From the origin to well past the cursor.
        let far = t.point + dir * view.px(rect.size().length());
        let pts = [view.to_screen(origin, rect), view.to_screen(far, rect)];
        painter.extend(EShape::dashed_line(&pts, Stroke::new(1.0, green), 2.0, 4.0));
    }
    if t.second.is_some() {
        painter.line_segment([at - vec2(5.0, 5.0), at + vec2(5.0, 5.0)], Stroke::new(1.5, green));
        painter.line_segment([at - vec2(5.0, -5.0), at + vec2(5.0, -5.0)], Stroke::new(1.5, green));
    }
}

fn draw_polar_track(painter: &egui::Painter, view: &View, rect: Rect, t: &PolarTrack) {
    let a = view.to_screen(t.base, rect);
    let dir = linework_core::coords::polar_deg(1.0, t.angle_deg);
    let far = view.to_screen(t.base + dir * view.px(rect.size().length() * 2.0), rect);
    let stroke = Stroke::new(1.0, Color32::from_rgb(110, 200, 120));
    painter.extend(EShape::dashed_line(&[a, far], stroke, 3.0, 4.0));
    let at = view.to_screen(t.base + dir * t.distance, rect) + vec2(16.0, -26.0);
    let label = format!("Polar: {:.4} < {}°", t.distance, t.angle_deg);
    let galley = painter.layout_no_wrap(label, FontId::proportional(12.0), Color32::BLACK);
    painter.rect_filled(
        Rect::from_min_size(at, galley.size()).expand(3.0),
        CornerRadius::same(2),
        Color32::from_rgb(170, 230, 170),
    );
    painter.galley(at, galley, Color32::BLACK);
}

/// Dynamic input: the prompt and what is being typed beside the cursor, plus the cursor's
/// coordinates, or its distance and angle from the base point, while a point is wanted.
fn draw_dynamic_input(
    painter: &egui::Painter,
    cursor: Pos2,
    prompt: &str,
    typed: &str,
    point: Option<Vec2>,
    rel: Option<(f64, f64)>,
) {
    let mut lines = vec![(prompt.trim_end_matches(':').to_string(), Color32::from_gray(225))];
    let field = match (typed.is_empty(), point, rel) {
        (false, _, _) => format!("{typed}▏"),
        (true, Some(_), Some((d, a))) => format!("{d:.4}  <  {a:.0}°"),
        (true, Some(q), None) => format!("{:.4}, {:.4}", q.x, q.y),
        _ => "▏".into(),
    };
    lines.push((field, Color32::WHITE));
    let font = FontId::proportional(12.0);
    let galleys: Vec<_> = lines.into_iter().map(|(t, c)| painter.layout_no_wrap(t, font.clone(), c)).collect();
    let w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max) + 12.0;
    let h: f32 = galleys.iter().map(|g| g.size().y + 4.0).sum::<f32>() + 6.0;
    // Below-right of the cursor, flipped to stay inside the canvas.
    let clip = painter.clip_rect();
    let mut origin = cursor + vec2(22.0, 22.0);
    if origin.x + w > clip.max.x {
        origin.x = cursor.x - 22.0 - w;
    }
    if origin.y + h > clip.max.y {
        origin.y = cursor.y - 22.0 - h;
    }
    let bg = Rect::from_min_size(origin, vec2(w, h));
    painter.rect_filled(bg, CornerRadius::same(3), Color32::from_rgba_unmultiplied(30, 34, 40, 235));
    painter.rect_stroke(bg, CornerRadius::same(3), Stroke::new(1.0, Color32::from_gray(90)), StrokeKind::Inside);
    let mut y = origin.y + 4.0;
    for (i, g) in galleys.into_iter().enumerate() {
        if i == 1 {
            // The input field.
            let field = Rect::from_min_size(pos2(origin.x + 4.0, y - 1.0), vec2(w - 8.0, g.size().y + 2.0));
            painter.rect_filled(field, CornerRadius::same(2), Color32::from_rgb(52, 58, 68));
        }
        let gh = g.size().y;
        painter.galley(pos2(origin.x + 6.0, y), g, Color32::WHITE);
        y += gh + 4.0;
    }
}

fn draw_crosshair(painter: &egui::Painter, at: Pos2, pickbox: bool) {
    let s = Stroke::new(1.0, Color32::from_gray(230));
    let arm = 40.0;
    painter.line_segment([at - vec2(arm, 0.0), at + vec2(arm, 0.0)], s);
    painter.line_segment([at - vec2(0.0, arm), at + vec2(0.0, arm)], s);
    if pickbox {
        let r = Rect::from_center_size(at, vec2(PICKBOX_PX * 2.0, PICKBOX_PX * 2.0));
        painter.rect_stroke(r, CornerRadius::ZERO, s, StrokeKind::Middle);
    }
}

fn draw_snap_marker(painter: &egui::Painter, at: Pos2, kind: SnapKind) {
    let s = Stroke::new(2.0, SNAP_COLOR);
    let r = 6.0;
    let sq = Rect::from_center_size(at, vec2(2.0 * r, 2.0 * r));
    let x = |painter: &egui::Painter| {
        painter.line_segment([at + vec2(-r, -r), at + vec2(r, r)], s);
        painter.line_segment([at + vec2(-r, r), at + vec2(r, -r)], s);
    };
    match kind {
        SnapKind::Endpoint => {
            painter.rect_stroke(sq, CornerRadius::ZERO, s, StrokeKind::Middle);
        }
        SnapKind::Midpoint => {
            painter
                .add(EShape::closed_line(vec![at + vec2(0.0, -r), at + vec2(r, r * 0.8), at + vec2(-r, r * 0.8)], s));
        }
        SnapKind::Center => {
            painter.circle_stroke(at, r, s);
        }
        SnapKind::Node => {
            painter.circle_stroke(at, r, s);
            x(painter);
        }
        SnapKind::Quadrant => {
            painter.add(EShape::closed_line(
                vec![at + vec2(0.0, -r), at + vec2(r, 0.0), at + vec2(0.0, r), at + vec2(-r, 0.0)],
                s,
            ));
        }
        SnapKind::Intersection => x(painter),
        SnapKind::Insertion => {
            painter.add(EShape::closed_line(
                vec![
                    at + vec2(-r, -r),
                    at + vec2(0.0, -r),
                    at + vec2(0.0, 0.0),
                    at + vec2(r, 0.0),
                    at + vec2(r, r),
                    at + vec2(-r, r),
                ],
                s,
            ));
        }
        SnapKind::Perpendicular => {
            painter.add(EShape::line(vec![at + vec2(-r, -r), at + vec2(-r, r), at + vec2(r, r)], s));
            painter.add(EShape::line(vec![at + vec2(-r, 0.0), at + vec2(0.0, 0.0), at + vec2(0.0, r)], s));
        }
        SnapKind::Tangent => {
            painter.circle_stroke(at + vec2(0.0, 2.0), r * 0.75, s);
            let top = 2.0 - r * 0.75;
            painter.line_segment([at + vec2(-r, top), at + vec2(r, top)], s);
        }
        SnapKind::Nearest => {
            painter.add(EShape::closed_line(
                vec![at + vec2(-r, -r), at + vec2(r, -r), at + vec2(-r, r), at + vec2(r, r)],
                s,
            ));
        }
    }
    let label_pos = at + vec2(14.0, 14.0);
    let galley = painter.layout_no_wrap(kind.label().into(), FontId::proportional(12.0), Color32::BLACK);
    let bg = Rect::from_min_size(label_pos, galley.size()).expand(3.0);
    painter.rect_filled(bg, CornerRadius::same(2), SNAP_COLOR);
    painter.galley(label_pos, galley, Color32::BLACK);
}

fn draw_selection_window(painter: &egui::Painter, a: Pos2, b: Pos2) {
    let r = Rect::from_two_pos(a, b);
    let crossing = b.x < a.x;
    let (fill, edge) = if crossing {
        (Color32::from_rgba_unmultiplied(60, 160, 80, 40), Color32::from_rgb(90, 200, 110))
    } else {
        (Color32::from_rgba_unmultiplied(60, 110, 200, 40), Color32::from_rgb(100, 150, 240))
    };
    painter.rect_filled(r, CornerRadius::ZERO, fill);
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    if crossing {
        painter.extend(EShape::dashed_line(&corners, Stroke::new(1.0, edge), 5.0, 3.0));
    } else {
        painter.add(EShape::line(corners.to_vec(), Stroke::new(1.0, edge)));
    }
}

fn color_label(c: Color) -> String {
    const NAMES: [&str; 8] = ["", "Red", "Yellow", "Green", "Cyan", "Blue", "Magenta", "White"];
    match c {
        Color::ByLayer => "ByLayer".into(),
        Color::ByBlock => "ByBlock".into(),
        Color::Aci(i @ 1..=7) => NAMES[i as usize].into(),
        Color::Aci(i) => format!("Color {i}"),
    }
}

/// Returns the new value when the user picks one.
fn color_combo(ui: &mut egui::Ui, id: &str, cur: &mut Option<Color>) -> Option<Color> {
    let mut picked = None;
    ui.horizontal(|ui| {
        if let Some(Color::Aci(i)) = cur {
            let (r, p) = ui.allocate_painter(vec2(14.0, 14.0), Sense::hover());
            p.rect_filled(r.rect, CornerRadius::same(2), rgb(aci_rgb(*i)));
        }
        let text = cur.map_or("*VARIES*".into(), color_label);
        egui::ComboBox::from_id_salt(id).selected_text(text).show_ui(ui, |ui| {
            let mut opts = vec![Color::ByLayer, Color::ByBlock];
            opts.extend((1..=9).map(Color::Aci));
            for c in opts {
                if ui.selectable_label(*cur == Some(c), color_label(c)).clicked() {
                    picked = Some(c);
                }
            }
        });
        if let Some(Color::Aci(i)) = cur {
            let mut v = *i;
            if ui.add(egui::DragValue::new(&mut v).range(1..=255).speed(0.2)).changed() {
                picked = Some(Color::Aci(v));
            }
        }
    });
    if picked.is_some() {
        *cur = picked;
    }
    picked
}

fn linetype_combo(
    ui: &mut egui::Ui,
    id: &str,
    cur: &mut Option<Option<String>>,
    names: &[String],
) -> Option<Option<String>> {
    let mut picked = None;
    let label = |v: &Option<String>| v.clone().unwrap_or_else(|| "ByLayer".into());
    let text = cur.as_ref().map_or("*VARIES*".into(), label);
    egui::ComboBox::from_id_salt(id).selected_text(text).show_ui(ui, |ui| {
        let opts = std::iter::once(None)
            .chain(std::iter::once(Some("ByBlock".to_string())))
            .chain(names.iter().cloned().map(Some));
        for v in opts {
            if ui.selectable_label(cur.as_ref() == Some(&v), label(&v)).clicked() {
                picked = Some(v);
            }
        }
    });
    if let Some(v) = &picked {
        *cur = Some(v.clone());
    }
    picked
}

fn lineweight_combo(ui: &mut egui::Ui, id: &str, cur: &mut Option<i16>) -> Option<i16> {
    let mut picked = None;
    let label = |w: i16| match w {
        LW_BYLAYER => "ByLayer".to_string(),
        LW_BYBLOCK => "ByBlock".to_string(),
        w => lineweight_label(w),
    };
    egui::ComboBox::from_id_salt(id).selected_text(cur.map_or("*VARIES*".into(), label)).show_ui(ui, |ui| {
        for &w in [LW_BYLAYER, LW_BYBLOCK].iter().chain(LINEWEIGHTS) {
            if ui.selectable_label(*cur == Some(w), label(w)).clicked() {
                picked = Some(w);
            }
        }
    });
    if picked.is_some() {
        *cur = picked;
    }
    picked
}

/// Read-only geometry figures for the Properties palette.
fn geometry_info(s: &Shape) -> Vec<(&'static str, String)> {
    let f = |v: f64| format!("{v:.4}");
    let len: f64 = s
        .flatten(1e-6 * s.bbox().size().len().max(1e-9))
        .iter()
        .map(|p| p.windows(2).map(|w| w[0].dist(w[1])).sum::<f64>())
        .sum();
    match s {
        Shape::Line { a, b } => vec![
            ("Start", format!("{}, {}", f(a.x), f(a.y))),
            ("End", format!("{}, {}", f(b.x), f(b.y))),
            ("Length", f(a.dist(*b))),
            ("Angle", format!("{:.4}°", (*b - *a).angle().to_degrees().rem_euclid(360.0))),
        ],
        Shape::Circle { center, radius } => vec![
            ("Center", format!("{}, {}", f(center.x), f(center.y))),
            ("Radius", f(*radius)),
            ("Circumference", f(std::f64::consts::TAU * radius)),
            ("Area", f(std::f64::consts::PI * radius * radius)),
        ],
        Shape::Arc { center, radius, start, end } => vec![
            ("Center", format!("{}, {}", f(center.x), f(center.y))),
            ("Radius", f(*radius)),
            ("Start angle", format!("{:.4}°", start.to_degrees())),
            ("End angle", format!("{:.4}°", end.to_degrees())),
            ("Arc length", f(len)),
        ],
        Shape::Polyline { vertices, closed, .. } => {
            let mut v = vec![("Vertices", vertices.len().to_string()), ("Length", f(len))];
            if *closed {
                // Shoelace on the flattened outline (arcs included).
                let pts = &s.flatten(1e-6 * s.bbox().size().len().max(1e-9))[0];
                let a: f64 = pts.windows(2).map(|w| w[0].cross(w[1])).sum::<f64>() / 2.0;
                v.push(("Area", f(a.abs())));
            }
            v
        }
        Shape::Text { value, height, .. } => vec![("Contents", value.clone()), ("Height", f(*height))],
        Shape::MText { contents, height, width, .. } => vec![
            ("Contents", linework_core::mtext::plain_paragraphs(contents).join(" ¶ ")),
            ("Height", f(*height)),
            ("Width", f(*width)),
        ],
        Shape::Point { p } => vec![("Position", format!("{}, {}", f(p.x), f(p.y)))],
        _ => vec![("Length", f(len))],
    }
}

/// A property change applied to every selected entity.
type EntityEdit = Box<dyn Fn(&mut Entity)>;

/// Editable geometry values of one object (radius, length, text, heights, width, block
/// scale/rotation, dimension text). Returns the changed shape when a value was edited.
fn edit_geometry(ui: &mut egui::Ui, id: &str, s: &Shape) -> Option<Shape> {
    let mut out = None;
    let num = |ui: &mut egui::Ui, label: &str, v: &mut f64, min: f64| -> bool {
        ui.label(label);
        let r = ui.add(egui::DragValue::new(v).range(min..=1e9).speed(0.05).max_decimals(4));
        ui.end_row();
        r.changed()
    };
    egui::Grid::new(("geom", id)).num_columns(2).show(ui, |ui| match s {
        Shape::Circle { center, radius } => {
            let mut r = *radius;
            if num(ui, "Radius", &mut r, 1e-9) {
                out = Some(Shape::Circle { center: *center, radius: r });
            }
            let mut dia = radius * 2.0;
            if num(ui, "Diameter", &mut dia, 2e-9) {
                out = Some(Shape::Circle { center: *center, radius: dia / 2.0 });
            }
        }
        Shape::Arc { center, radius, start, end } => {
            let mut r = *radius;
            if num(ui, "Radius", &mut r, 1e-9) {
                out = Some(Shape::Arc { center: *center, radius: r, start: *start, end: *end });
            }
        }
        Shape::Line { a, b } => {
            // Length from the start point; angle about it (degrees).
            let mut len = a.dist(*b);
            let mut ang = (*b - *a).angle().to_degrees();
            if num(ui, "Length", &mut len, 1e-9) || num(ui, "Angle", &mut ang, -360.0) {
                out = Some(Shape::Line { a: *a, b: *a + Vec2::from_polar(len, ang.to_radians()) });
            }
        }
        Shape::Polyline { vertices, closed, width } => {
            let mut w = *width;
            if num(ui, "Width", &mut w, 0.0) {
                out = Some(Shape::Polyline { vertices: vertices.clone(), closed: *closed, width: w });
            }
        }
        Shape::Text { pos, height, rotation, value, style, width_factor, halign, valign } => {
            let mut v = value.clone();
            ui.label("Contents");
            let changed_text = ui.text_edit_singleline(&mut v).changed();
            ui.end_row();
            let (mut h, mut r, mut wf) = (*height, rotation.to_degrees(), *width_factor);
            let changed = num(ui, "Height", &mut h, 1e-9)
                | num(ui, "Rotation", &mut r, -360.0)
                | num(ui, "Width factor", &mut wf, 0.01);
            if changed_text || changed {
                out = Some(Shape::Text {
                    pos: *pos,
                    height: h,
                    rotation: r.to_radians(),
                    value: v,
                    style: style.clone(),
                    width_factor: wf,
                    halign: *halign,
                    valign: *valign,
                });
            }
        }
        Shape::MText { pos, height, width, rotation, attach, contents, style, line_spacing } => {
            let (mut h, mut w) = (*height, *width);
            if num(ui, "Text height", &mut h, 1e-9) | num(ui, "Box width", &mut w, 0.0) {
                out = Some(Shape::MText {
                    pos: *pos,
                    height: h,
                    width: w,
                    rotation: *rotation,
                    attach: *attach,
                    contents: contents.clone(),
                    style: style.clone(),
                    line_spacing: *line_spacing,
                });
            }
        }
        Shape::Insert { block, pos, scale, rotation, attribs, .. } => {
            let (mut sx, mut sy, mut r) = (scale.x, scale.y, rotation.to_degrees());
            // Every field is drawn (no short-circuit); a zero scale is refused.
            let changed = num(ui, "Scale X", &mut sx, -1e9)
                | num(ui, "Scale Y", &mut sy, -1e9)
                | num(ui, "Rotation", &mut r, -360.0);
            if changed && sx != 0.0 && sy != 0.0 {
                out = Some(Shape::Insert {
                    block: block.clone(),
                    pos: *pos,
                    scale: linework_core::v2(sx, sy),
                    rotation: r.to_radians(),
                    attribs: attribs.clone(),
                    cache: vec![],
                });
            }
        }
        Shape::Dimension { kind, text, text_pos, style, .. } => {
            let mut t = text.clone().unwrap_or_default();
            ui.label("Text override");
            if ui
                .text_edit_singleline(&mut t)
                .on_hover_text("<> stands for the measurement; empty = measured value")
                .changed()
            {
                out = Some(Shape::Dimension {
                    kind: kind.clone(),
                    text: (!t.is_empty()).then_some(t),
                    text_pos: *text_pos,
                    style: style.clone(),
                    cache: vec![],
                });
            }
            ui.end_row();
        }
        _ => {}
    });
    // Only valid results (e.g. no zero radius) are applied.
    out.filter(|s| s.is_valid())
}

/// Triangulate even-odd polygons (outer loop + holes) into triangles (3-point paths).
/// Each loop that lies inside an odd number of others is a hole of its container.
/// Draw plot items (paper mm, y up) into `sheet` at `k` pixels per mm.
fn draw_plot_job(painter: &egui::Painter, job: &linework_core::plot::PlotJob, sheet: Rect, k: f32) {
    use linework_core::plot::Item;
    let to = |p: Vec2| pos2(sheet.min.x + p.x as f32 * k, sheet.max.y - p.y as f32 * k);
    let color = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    let mut stack: Vec<egui::Painter> = vec![painter.clone()];
    for item in &job.items {
        let p = stack.last().unwrap().clone();
        match item {
            Item::Path { pts, width, rgb } => {
                let stroke = Stroke::new((*width as f32 * k).max(0.6), color(*rgb));
                p.add(EShape::line(pts.iter().map(|q| to(*q)).collect(), stroke));
            }
            Item::Dot { p: q, width, rgb } => {
                p.circle_filled(to(*q), (*width as f32 * k / 2.0).max(0.8), color(*rgb));
            }
            Item::Fill { loops, rgb, even_odd } => {
                // Even-odd: nested loops are holes; nonzero pieces are each filled whole.
                let tris = if *even_odd {
                    triangulate(loops)
                } else {
                    loops.iter().flat_map(|l| triangulate(std::slice::from_ref(l))).collect()
                };
                let mut mesh = egui::epaint::Mesh::default();
                for t in tris {
                    let base = mesh.vertices.len() as u32;
                    for q in t {
                        mesh.colored_vertex(to(q), color(*rgb));
                    }
                    mesh.add_triangle(base, base + 1, base + 2);
                }
                p.add(EShape::mesh(mesh));
            }
            Item::ClipBegin(r) => {
                let clip = Rect::from_two_pos(to(r.min), to(r.max)).intersect(p.clip_rect());
                stack.push(p.with_clip_rect(clip));
            }
            Item::ClipEnd => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            Item::Text { .. } => {} // the invisible search layer
            Item::Image { path, pos, u, v } => {
                draw_image(&p, path, [to(*pos), to(*pos + *u), to(*pos + *u + *v), to(*pos + *v)]);
            }
        }
    }
}

/// A loaded image texture with its file's modification time (`None`: unreadable file).
type CachedTexture = (Option<std::time::SystemTime>, Option<egui::TextureHandle>);

thread_local! {
    /// Loaded image textures by file path; an edited file is reloaded.
    static TEXTURES: std::cell::RefCell<HashMap<String, CachedTexture>> = Default::default();
}

/// Draw an image file stretched over a quad (screen corners: bottom-left, bottom-right,
/// top-right, top-left). A file that cannot be read shows as a crossed frame.
fn draw_image(painter: &egui::Painter, path: &str, q: [Pos2; 4]) {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let tex = TEXTURES.with_borrow_mut(|cache| {
        if let Some((t, tex)) = cache.get(path) {
            if *t == mtime {
                return tex.clone();
            }
        }
        let tex = linework_core::raster::load_rgba(path, 4096).map(|(w, h, px)| {
            let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px);
            painter.ctx().load_texture(format!("image:{path}"), img, egui::TextureOptions::LINEAR)
        });
        cache.insert(path.to_string(), (mtime, tex.clone()));
        tex
    });
    match tex {
        Some(tex) => {
            let mut mesh = egui::epaint::Mesh::with_texture(tex.id());
            for (p, uv) in q.iter().zip([pos2(0., 1.), pos2(1., 1.), pos2(1., 0.), pos2(0., 0.)]) {
                mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv, color: Color32::WHITE });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(EShape::mesh(mesh));
        }
        None => {
            let s = Stroke::new(1.0, Color32::from_rgb(200, 60, 60));
            painter.line_segment([q[0], q[2]], s);
            painter.line_segment([q[1], q[3]], s);
        }
    }
}

fn triangulate(polys: &[Vec<Vec2>]) -> Vec<Vec<Vec2>> {
    let (v, idx) = linework_core::font::triangulate(polys);
    idx.as_chunks::<3>().0.iter().map(|t| t.iter().map(|&i| v[i as usize]).collect()).collect()
}

fn mesh_of(tris: &[Vec<Vec2>], view: &View, rect: Rect, color: Color32) -> EShape {
    let mut mesh = egui::epaint::Mesh::default();
    for t in tris {
        let base = mesh.vertices.len() as u32;
        for p in t {
            mesh.colored_vertex(view.to_screen(*p, rect), color);
        }
        mesh.add_triangle(base, base + 1, base + 2);
    }
    EShape::mesh(mesh)
}

/// Screen color for a palette index; on white paper, index 7 ("white") draws black.
fn ink(index: u8, light: bool) -> Color32 {
    if light && index == 7 {
        Color32::BLACK
    } else {
        rgb(aci_rgb(index))
    }
}
