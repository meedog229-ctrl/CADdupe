//! Application shell: menus, toolbar, canvas, command line, status bar, layer manager.

use crate::view::View;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Event, FontId, Key, Modifiers, PointerButton, Pos2,
    Rect, Sense, Shape as EShape, Stroke, StrokeKind,
};
use linework_core::command::{Processor, PromptKind, Request};
use linework_core::model::{aci_rgb, Drawing, Handle, Layer, Shape, SnapKind, LW_DEFAULT};
use linework_core::snap::{resolve_cursor, SnapHit, SnapSettings};
use linework_core::{dxf, store, Aabb, Document, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const BG: Color32 = Color32::from_rgb(30, 34, 40);
const SNAP_COLOR: Color32 = Color32::from_rgb(255, 196, 0);
const APERTURE_PX: f32 = 10.0;
const PICKBOX_PX: f32 = 5.0;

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
    snaps: SnapSettings,
    ortho: bool,
    grid: bool,

    cmd_text: String,
    typed_history: Vec<String>,
    history_cursor: Option<usize>,

    canvas_rect: Rect,
    cursor_world: Option<Vec2>,
    /// First corner of a click-click selection window.
    window_start: Option<Vec2>,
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
            snaps: SnapSettings::default(),
            ortho: false,
            grid: true,
            cmd_text: String::new(),
            typed_history: vec![],
            history_cursor: None,
            canvas_rect: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)),
            cursor_world: None,
            window_start: None,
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
        let is_dxf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dxf"));
        let result = if is_dxf {
            std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| {
                dxf::read_dxf(&bytes).map_err(|e| e.to_string()).map(|(d, rep)| {
                    self.proc.log.push(rep.summary());
                    for w in rep.warnings.iter().take(5) {
                        self.proc.log.push(format!("  warning: {w}"));
                    }
                    d
                })
            })
        } else {
            store::load(path).map_err(|e| e.to_string())
        };
        match result {
            Ok(d) => {
                self.replace_document(d);
                self.doc.path = Some(path.to_path_buf());
                self.log(format!("Opened {}", path.display()));
                self.zoom_extents();
            }
            Err(e) => self.log(format!("Cannot open {}: {e}", path.display())),
        }
    }

    fn replace_document(&mut self, d: Drawing) {
        self.proc.cancel(&mut self.doc);
        self.doc = Document::new(d);
        self.layer_names.clear();
        self.window_start = None;
    }

    /// Save in the format implied by the extension (.dxf → DXF R12, otherwise native).
    fn save_to(&mut self, path: &Path, make_current: bool) -> bool {
        let is_dxf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dxf"));
        let result = if is_dxf {
            std::fs::write(path, dxf::write_dxf(self.doc.drawing())).map_err(|e| e.to_string())
        } else {
            store::save(self.doc.drawing(), path).map_err(|e| e.to_string())
        };
        match result {
            Ok(()) => {
                if make_current {
                    self.doc.path = Some(path.to_path_buf());
                    self.doc.mark_saved();
                }
                self.log(format!("Saved {}", path.display()));
                if is_dxf {
                    self.log("  note: DXF R12 does not store lineweights; use .lwk to keep everything.");
                }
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
                Request::ShowLayers => self.show_layers = true,
                Request::New => self.guard(PendingAction::New, ctx),
                Request::Open(p) => self.guard(PendingAction::Open(p), ctx),
                Request::Save => match self.doc.path.clone() {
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
        if let Some(ext) = self.doc.drawing().extents() {
            self.view.fit(ext, self.canvas_rect);
        }
    }

    #[cfg(feature = "native-dialogs")]
    fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("Drawings", &[store::EXTENSION, "dxf"])
            .add_filter("LineWork drawing", &[store::EXTENSION])
            .add_filter("DXF", &["dxf"])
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
        if let Some(p) = rfd::FileDialog::new().add_filter("DXF R12", &["dxf"]).save_file() {
            self.proc.requests.push(Request::ExportDxf(p));
        }
    }
    #[cfg(not(feature = "native-dialogs"))]
    fn export_dialog(&mut self) {
        self.proc.run("DXFOUT", &mut self.doc);
    }

    // ------------------------------------------------------------- keyboard

    fn command(&mut self, name: &str) {
        self.window_start = None;
        self.proc.run(name, &mut self.doc);
    }

    fn handle_global_keys(&mut self, ctx: &egui::Context) {
        let other_focus = ctx.memory(|m| m.focused().is_some_and(|f| f != cmd_line_id()));
        let mut run: Vec<&str> = vec![];
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::Z) {
                run.push("U");
            }
            if i.consume_key(Modifiers::COMMAND, Key::Y) {
                run.push("REDO");
            }
            if i.consume_key(Modifiers::COMMAND, Key::S) {
                run.push("SAVE");
            }
            if i.consume_key(Modifiers::COMMAND, Key::O) {
                run.push("OPEN_DIALOG");
            }
            if i.consume_key(Modifiers::NONE, Key::F3) {
                self.snaps.enabled = !self.snaps.enabled;
            }
            if i.consume_key(Modifiers::NONE, Key::F7) {
                self.grid = !self.grid;
            }
            if i.consume_key(Modifiers::NONE, Key::F8) {
                self.ortho = !self.ortho;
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
        self.proc.submit_text(&text, &mut self.doc, self.cursor_world, self.ortho);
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
                if ui.button("Save As…").clicked() {
                    self.save_as_dialog();
                }
                ui.separator();
                if ui.button("Import DXF…").clicked() {
                    self.open_dialog();
                }
                if ui.button("Export DXF…").clicked() {
                    self.export_dialog();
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
                if ui.button("Circle").clicked() {
                    self.command("CIRCLE");
                }
            });
            ui.menu_button("View", |ui| {
                if ui.button("Zoom Extents").clicked() {
                    self.zoom_extents();
                }
                if ui.button("Zoom Window").clicked() {
                    self.command("ZOOM");
                }
            });
            ui.menu_button("Format", |ui| {
                if ui.button("Layers…").clicked() {
                    self.show_layers = true;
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
                ("✖ Erase", "ERASE", "ERASE (E)"),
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
        });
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
            toggle(ui, &mut self.grid, "GRID", "Grid display (F7)");
            toggle(ui, &mut self.ortho, "ORTHO", "Ortho mode (F8)");
            toggle(ui, &mut self.snaps.enabled, "OSNAP", "Object snap (F3)");
            ui.menu_button("▾", |ui| {
                ui.checkbox(&mut self.snaps.endpoint, "Endpoint");
                ui.checkbox(&mut self.snaps.midpoint, "Midpoint");
                ui.checkbox(&mut self.snaps.center, "Center");
            })
            .response
            .on_hover_text("Object snap modes");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, BG);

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

        // --- cursor resolution
        let prompt = self.proc.prompt().cloned();
        let wants_point = prompt.as_ref().is_some_and(|p| matches!(p.kind, PromptKind::Point | PromptKind::Distance));
        let selecting = prompt.as_ref().is_none_or(|p| p.kind == PromptKind::Selection);
        let hover = resp.hover_pos();
        self.cursor_world = hover.map(|h| self.view.to_world(h, rect)).or(self.cursor_world);
        let mut snap: Option<SnapHit> = None;
        let mut point = None;
        if let (Some(h), true) = (hover, wants_point) {
            let raw = self.view.to_world(h, rect);
            let (p, s) = resolve_cursor(
                &self.doc,
                raw,
                prompt.as_ref().and_then(|p| p.base),
                self.view.px(APERTURE_PX),
                &self.snaps,
                self.ortho,
            );
            point = Some(p);
            snap = s;
        }

        // --- clicks
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.clicked_by(PointerButton::Primary) {
            if let (true, Some(p)) = (wants_point, point) {
                self.proc.submit_point(p, &mut self.doc);
            } else if let (true, Some(w)) = (selecting, self.cursor_world) {
                match self.window_start.take() {
                    Some(start) => self.finish_window(start, w, shift),
                    None => match self.doc.pick(w, self.view.px(PICKBOX_PX)) {
                        Some(h) if shift => {
                            self.doc.selection.remove(&h);
                        }
                        Some(h) => {
                            self.doc.selection.insert(h);
                        }
                        None => self.window_start = Some(w),
                    },
                }
            }
        }
        if selecting && resp.drag_started_by(PointerButton::Primary) {
            self.window_start = resp.interact_pointer_pos().map(|p| self.view.to_world(p - resp.drag_delta(), rect));
        }
        if selecting && resp.drag_stopped_by(PointerButton::Primary) {
            if let (Some(start), Some(end)) = (self.window_start.take(), self.cursor_world) {
                self.finish_window(start, end, shift);
            }
        }

        // --- draw
        if self.grid {
            self.draw_grid(&painter, rect);
        }
        let hovered = match (selecting, self.window_start, self.cursor_world, hover) {
            (true, None, Some(w), Some(_)) => self.doc.pick(w, self.view.px(PICKBOX_PX)),
            _ => None,
        };
        self.draw_entities(&painter, rect, hovered);

        if let Some(p) = point {
            let color = rgb(aci_rgb(layer_color(self.doc.drawing())));
            for s in self.proc.preview(p, &self.doc) {
                draw_shape(&painter, &self.view, rect, &s, Stroke::new(1.0, color.gamma_multiply(0.85)), false);
            }
        }
        if let (Some(start), Some(end)) = (self.window_start, self.cursor_world) {
            draw_selection_window(&painter, self.view.to_screen(start, rect), self.view.to_screen(end, rect));
        }
        if let Some(h) = hover {
            ui.ctx().set_cursor_icon(CursorIcon::None);
            let at = point.map_or(h, |p| self.view.to_screen(p, rect));
            draw_crosshair(&painter, h, !wants_point);
            if let Some(s) = snap {
                draw_snap_marker(&painter, at, s.kind);
            }
        }
    }

    fn finish_window(&mut self, a: Vec2, b: Vec2, remove: bool) {
        let crossing = b.x < a.x; // right-to-left drag = crossing
        let found = self.doc.select_rect(Aabb::from_points(a, b), crossing);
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
        let mut step = 10f64.powf((self.view.px(10.0)).log10().ceil());
        if step * self.view.scale < 10.0 {
            step *= 10.0;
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

    fn draw_entities(&self, painter: &egui::Painter, rect: Rect, hovered: Option<Handle>) {
        let d = self.doc.drawing();
        let vis = self.view.visible(rect);
        let mut handles: Vec<Handle> = self.doc.index().query(vis).collect();
        handles.sort_unstable(); // creation order = draw order
        for h in handles {
            let Some(e) = d.entities.get(&h) else { continue };
            if !d.is_visible(e) || !e.shape.touches_rect(&vis) {
                continue; // e.g. a huge circle that surrounds the whole view
            }
            let color = rgb(aci_rgb(d.effective_color(e)));
            let selected = self.doc.selection.contains(&h);
            let width = if hovered == Some(h) { 2.5 } else { 1.0 };
            draw_shape(painter, &self.view, rect, &e.shape, Stroke::new(width, color), selected);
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

        egui::Grid::new("layers").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for h in ["Cur", "Name", "On", "Freeze", "Lock", "Plot", "Color", "Linetype", "Lineweight", ""] {
                ui.strong(h);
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
                ui.checkbox(&mut l.locked, "");
                ui.checkbox(&mut l.plot, "");
                ui.horizontal(|ui| {
                    let (r, p) = ui.allocate_painter(vec2(14.0, 14.0), Sense::hover());
                    p.rect_filled(r.rect, CornerRadius::same(2), rgb(aci_rgb(l.color)));
                    ui.add(egui::DragValue::new(&mut l.color).range(1..=255).speed(0.2));
                });
                ui.label(&l.linetype);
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

impl eframe::App for LineWorkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.doc.is_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(PendingAction::Quit);
        }
        self.handle_global_keys(&ctx);

        egui::Panel::top("menu").show(ui, |ui| {
            self.menu_bar(ui);
            self.toolbar(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("cmdline").resizable(false).show(ui, |ui| self.command_line(ui));
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.canvas(ui));

        self.layer_window(&ctx);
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

fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str) {
    if ui
        .add(egui::Button::selectable(*on, egui::RichText::new(label).monospace().small()))
        .on_hover_text(tip)
        .clicked()
    {
        *on = !*on;
    }
}

fn draw_shape(painter: &egui::Painter, view: &View, rect: Rect, s: &Shape, stroke: Stroke, dashed: bool) {
    match *s {
        Shape::Line { a, b } => {
            let pts = [view.to_screen(a, rect), view.to_screen(b, rect)];
            if dashed {
                painter.extend(EShape::dashed_line(&pts, stroke, 6.0, 4.0));
            } else {
                painter.line_segment(pts, stroke);
            }
        }
        Shape::Circle { center, radius } => {
            let c = view.to_screen(center, rect);
            let r = (radius * view.scale) as f32;
            if dashed {
                // Tessellate with ~4 px chords so the dash pattern follows the curve.
                let n = ((std::f32::consts::TAU * r / 4.0).ceil() as usize).clamp(16, 4096);
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32 * std::f32::consts::TAU;
                        c + vec2(t.cos(), t.sin()) * r
                    })
                    .collect();
                painter.extend(EShape::dashed_line(&pts, stroke, 6.0, 4.0));
            } else {
                painter.circle_stroke(c, r, stroke);
            }
        }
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
    match kind {
        SnapKind::Endpoint => {
            painter.rect_stroke(
                Rect::from_center_size(at, vec2(2.0 * r, 2.0 * r)),
                CornerRadius::ZERO,
                s,
                StrokeKind::Middle,
            );
        }
        SnapKind::Midpoint => {
            let pts = vec![at + vec2(0.0, -r), at + vec2(r, r * 0.8), at + vec2(-r, r * 0.8)];
            painter.add(EShape::closed_line(pts, s));
        }
        SnapKind::Center => {
            painter.circle_stroke(at, r, s);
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
