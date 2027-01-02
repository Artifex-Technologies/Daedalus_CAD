mod boxsel;
mod camera;
mod cursors;
mod edgepick;
mod filedlg;
mod frame;
mod icons;
mod layersui;
mod pieces;
#[cfg(target_os = "linux")]
mod portal;
mod printui;
mod render;
mod sections;
mod settings;
mod sheetui;
mod slicer;
mod stressui;
mod text3d;
mod theme;
mod tools;
mod ui;

use camera::Camera;
use daedalus_core::inspect;
use daedalus_core::scene::{Scene, Section};
use daedalus_core::{HalfEdgeMesh, Mesh, Model, Plane};
use daedalus_io::formats::{count, SaveTo};
use daedalus_io::io_reason;
use filedlg::{FileDialog, Outcome, Purpose};
use glam::DVec3;
use render::{FaceStyle, LineVertex, Renderer, Style, UiFrame};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tools::{on_text, Cursor, Guide, Hit, Pointer, Snap, TextAt, TextRef, Tool, Tools, AXIS_COLORS, LABEL_FONT, SCREEN_TEXT_FONT};
use ui::{UiAction, UiView};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

/// How close (in pixels) the cursor must be to a point to snap onto it.
const SNAP_RADIUS: f32 = 12.0;
/// How close (points, so the same reach on a high-density screen) the Select tool must be to an edge to take it rather than
/// the face behind.
const EDGE_PICK_RADIUS: f32 = 6.0;
/// How far across a section plane's outline is drawn, as a share of the camera's distance.
const SECTION_SIZE: f64 = 0.6;

/// Position Camera: eye height above the point clicked (SketchUp's 5' 6").
const EYE_HEIGHT: f64 = 1.676;

/// How many earlier views Camera > Previous can go back through.
const VIEW_HISTORY: usize = 50;

const GUIDE_COLOR: [f32; 4] = [0.35, 0.35, 0.4, 1.0];

struct State {
    window: Arc<Window>,
    gpu: Renderer,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    camera: Camera,
    /// Cursor in physical pixels.
    cursor: (f32, f32),
    over_ui: bool,
    left_down: bool,
    middle_down: bool,
    right_down: bool,
    /// Where the right button went down (a release near it opens the right-click menu; a drag pans).
    right_press_at: (f32, f32),
    /// The right-click menu, open at this point (physical pixels).
    context_at: Option<(f32, f32)>,
    /// Each tool's own mouse cursor (cursors.rs), and which tool's is showing now (None: the system's).
    tool_cursors: std::collections::HashMap<Tool, winit::window::CustomCursor>,
    cursor_shown: Option<Tool>,
    /// The menu opened since the last frame (the click that opened it must not close it).
    context_fresh: bool,
    /// The Entity Info panel is open.
    info_open: bool,
    /// View > Hidden Geometry: hidden faces, edges, groups and components are drawn faded, and can be picked (to unhide them).
    show_hidden: bool,
    /// View > Colour by Layer: each face drawn in its layer's colour (one on Layer0 in a group, in the group's layer's).
    color_by_layer: bool,
    /// Edit > Mirror > "across a face": the next click on a face picks the plane (whether to leave a copy).
    mirror_pick: Option<bool>,
    /// The Dynamic Components panels are open; what they hand back (a whole new attribute list).
    attributes_open: bool,
    options_open: bool,
    dc_out: std::cell::RefCell<Option<(Vec<daedalus_core::dynamic::Attribute>, bool)>>,
    /// The texture files on the GPU (in the model's order), and each one's average colour (what Shaded shows).
    loaded_textures: Vec<String>,
    texture_colors: Vec<[u8; 3]>,
    /// The Sheet Metal panel is open, its tab, and what the Flange tool adds (height mm, angle degrees, position).
    sheet_open: bool,
    sheet_tab: usize,
    flange_defaults: (f64, f64, usize, bool, bool),
    /// What the Fold tool adds (a jog, angle degrees, a jog's step mm, a fold's position, down).
    fold_defaults: (bool, f64, f64, usize, bool),
    /// What the Hole tool cuts (round, size mm), and whether the Flange tool makes path flanges (with these legs).
    hole_defaults: (bool, [f64; 2]),
    path_defaults: (bool, Vec<[f64; 2]>),
    /// The fabricator's bend table (`~/.config/daedalus/bend-table.csv`), and what in it did not read.
    bend_table: Vec<daedalus_sheet::table::TableRow>,
    bend_table_note: Vec<String>,
    /// The selected part as the panel shows it, for the model state and selection it was made for.
    sheet_cache: Option<(u64, Option<ui::SheetView>)>,
    /// The flat pattern DXF being saved is in inches.
    dxf_inches: bool,
    /// The Stress Test panel is open, and the test under way (its part, picks, settings and last result).
    stress_open: bool,
    stress: Option<stressui::Stress>,
    /// The 3D Print panel is open, and its settings and last check.
    print_open: bool,
    print: printui::Print,
    /// The Outliner is open; its rows, for the model state they were read at.
    outliner_open: bool,
    /// The Layers and Scenes panels are open; the name typed in them, the scene last gone to.
    layers_open: bool,
    scenes_open: bool,
    text_out: std::cell::RefCell<String>,
    scene_now: Option<usize>,
    outline_cache: Option<(u64, Vec<OutlineRow>)>,
    /// What it shows, for the model state and selection it was worked out for.
    info_cache: Option<(u64, Option<ui::Info>)>,
    press_at: (f32, f32),
    modifiers: ModifiersState,
    model: Model,
    /// Set when an import has non-manifold topology: shown, but not editable.
    readonly: Option<Mesh>,
    /// What is on screen: the geometry being edited (or a preview of it, or the read-only import), then the open
    /// context's groups and components, then everything outside the open context (faded).
    display: Mesh,
    /// Faces of `display` below this are the geometry being edited; up to `faded_from`, faces of instances (`owners`
    /// names whose, one per face); from `faded_from` on, outside the open context, drawn faded. With View > Hidden Geometry
    /// the faces from `hidden_from` on are what is hidden inside the open context's groups (`hidden_owners` names whose, one
    /// per face: a click there is on that group), then the rest that is hidden.
    active_faces: usize,
    /// Vertices of the display that belong to the geometry being edited (they come first, numbered as in the model).
    active_vertices: u32,
    owners: Vec<usize>,
    faded_from: usize,
    faded_vertex: u32,
    hidden_from: usize,
    hidden_owners: Vec<usize>,
    /// What View > Hidden Geometry draws ([`Model::hidden_parts`]), as of the document and the model's parts revision it was
    /// worked out for.
    hidden_parts: Option<((u64, u64), HiddenParts)>,
    /// The instances and the outside, piece by piece with their triangles and edges, as of the document and the model's
    /// parts revision they were built for (rebuilt when either changes, from `piece_cache`: only the pieces an edit changed
    /// are split again).
    parts: Option<((u64, u64), pieces::Parts)>,
    piece_cache: pieces::PieceCache,
    /// The geometry being edited split into triangles and edges, kept between edits (only the faces an edit changed are split
    /// again), and the document, revision, read-only import and Hidden Geometry setting it was last split for.
    open_split: daedalus_core::split::SplitCache,
    split_key: Option<(u64, u64, bool, bool)>,
    /// `display`'s faces as triangles, and its edges to draw and snap to: worked out in refresh, not on every mouse move.
    tris: Tris,
    edges: Vec<(u32, u32)>,
    tools: Tools,
    /// Sorted face indices flagged by the last inspection, as drawn now, and those faces' identities: an edit renumbers the
    /// faces, and the flagged ones are found again by identity (a read-only import has no edits).
    flagged: Vec<usize>,
    flagged_ids: Vec<daedalus_core::FaceId>,
    /// Text typed into the Measurements box, applied on Enter.
    typed: String,
    message: Option<String>,
    last_cursor: Option<Cursor>,
    /// The pointer is over the window (for the resize edges, which also lie over the chrome).
    pointer_in: bool,
    shown_highlight: Vec<usize>,
    /// Display style (View > Face Style, Back Edges; remembered in settings.conf).
    style: Style,
    /// Earlier views, for Camera > Previous; when the last one was saved (a run of wheel steps counts as one view change).
    views: Vec<Camera>,
    view_saved_at: std::time::Instant,
    /// Clicks in a row at about the same place: 2 is a double-click, 3 a triple-click (Select tool).
    clicks: (u32, std::time::Instant, (f32, f32)),
    /// The document's file (None for a new model or an import, until it is saved; a SketchUp model's own file), how many times
    /// the whole document was replaced (open, new, repair), and the (replacement, model state) it was saved or opened at: it is
    /// unchanged while those match.
    path: Option<PathBuf>,
    doc: u64,
    saved: (u64, u64, u64),
    /// The document's file was not read whole (a STEP file with curved faces): Save asks for a new file rather than write
    /// over it.
    partial: bool,
    /// A note in a small window until it is closed, work going on meanwhile: what a save left out, or what an opened file held
    /// that Daedalus does not read.
    notice: Option<Notice>,
    dialog: Option<FileDialog>,
    /// "Save changes?" while something would throw the changes away, and what to do once they are saved.
    ask: Option<Pending>,
    after_save: Option<Pending>,
    quit: bool,
    shown_title: String,
    /// View > Toolbar: down the left side instead of across the top (remembered in settings.conf).
    toolbar_left: bool,
    /// Which way is up in an OBJ or STL file being opened (they do not say); kept between sessions.
    import_up: daedalus_io::UpAxis,
    /// Which way is up in the document's own file (an OBJ or STL opened Y-up): Save writes it back that way.
    file_up: daedalus_io::UpAxis,
    /// Sends events to the window (the file chooser's answer comes back this way).
    proxy: EventLoopProxy<AppEvent>,
    /// The desktop's file chooser is open; and the name and place it was asked with (for the built-in one, should there be no
    /// portal).
    picking: bool,
    /// The document as it was when a file chooser opened (its [`State::state_key`]): an Open or Import answered after the
    /// model or its Stress Test study was changed in the meantime does not throw that change away unasked.
    chooser_from: (u64, u64, u64),
    pending_name: String,
    pending_at: Option<PathBuf>,
    /// Text being typed into: which one and the words so far.
    label_edit: Option<(TextRef, String)>,
    /// The text box opens this frame (its words get selected).
    label_fresh: bool,
    /// Where the section planes cut the model (black lines), rebuilt with the display.
    cut_lines: Vec<LineVertex>,
    /// View > Section Cuts: the planes cutting cut (else none does); View > Section Fill: the cut is filled, in `fill_color`
    /// (both kept in settings.conf, as View > Section Planes, `Tools::show_section_planes`, is).
    show_section_cuts: bool,
    section_fill: bool,
    fill_color: [u8; 3],
    /// The 3D Text window's fields (kept for next time).
    text3d: Text3dForm,
}

/// What the 3D Text window asks: the words, the letters' height, and whether they are extruded and how far.
#[derive(Debug, Clone)]
struct Text3dForm {
    text: String,
    height: String,
    extruded: bool,
    depth: String,
    /// The font's file (None: the built-in one), remembered between runs.
    font: Option<PathBuf>,
}

/// The notice's window: its title, its lines, and where its "also save a full copy" button saves (None: no button).
#[derive(Debug, Clone)]
struct Notice {
    title: String,
    lines: Vec<String>,
    copy: Option<PathBuf>,
}

/// Something that replaces the document or ends the program, held while the person is asked about unsaved changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    New,
    Open,
    Import,
    Quit,
}

impl State {
    fn new(window: Arc<Window>, scene: &Scene, path: Option<PathBuf>, dark: bool, proxy: EventLoopProxy<AppEvent>) -> State {
        let gpu = pollster::block_on(Renderer::new(window.clone()));
        let egui_ctx = egui::Context::default();
        egui_ctx.set_visuals(theme::visuals(dark));
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let (model, readonly) = load(scene);
        let camera = match scene.flatten().bounds() {
            Some((lo, hi)) => Camera::fit(DVec3::from(lo), DVec3::from(hi)),
            // An empty model: frame a room-sized area around the origin.
            None => Camera::fit(DVec3::new(-1.0, -1.0, 0.0), DVec3::new(6.0, 6.0, 2.0)),
        };
        let mut tools = Tools::default();
        tools.units = settings::load_units();
        tools.show_section_planes = settings::load("section-planes").as_deref() != Some("off");
        let mut s = State {
            window,
            gpu,
            egui_ctx,
            egui_state,
            camera,
            cursor: (0.0, 0.0),
            over_ui: false,
            left_down: false,
            middle_down: false,
            right_down: false,
            right_press_at: (0.0, 0.0),
            context_at: None,
            tool_cursors: std::collections::HashMap::new(),
            cursor_shown: None,
            context_fresh: false,
            info_open: false,
            show_hidden: false,
            color_by_layer: false,
            mirror_pick: None,
            attributes_open: false,
            options_open: false,
            dc_out: std::cell::RefCell::new(None),
            loaded_textures: Vec::new(),
            texture_colors: Vec::new(),
            sheet_open: false,
            stress_open: false,
            stress: None,
            print_open: false,
            print: printui::Print::default(),
            sheet_tab: 0,
            flange_defaults: (20.0, 90.0, 0, false, false),
            fold_defaults: (false, 90.0, 10.0, 0, false),
            hole_defaults: (true, [6.0, 6.0]),
            path_defaults: (false, vec![[20.0, 90.0], [12.0, 90.0]]),
            bend_table: Vec::new(),
            bend_table_note: Vec::new(),
            sheet_cache: None,
            dxf_inches: false,
            outliner_open: false,
            layers_open: false,
            scenes_open: false,
            text_out: std::cell::RefCell::new(String::new()),
            scene_now: None,
            outline_cache: None,
            info_cache: None,
            press_at: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            model,
            readonly,
            display: Mesh::new(),
            active_faces: 0,
            active_vertices: 0,
            owners: Vec::new(),
            faded_from: 0,
            faded_vertex: 0,
            hidden_from: 0,
            hidden_owners: Vec::new(),
            hidden_parts: None,
            parts: None,
            piece_cache: pieces::PieceCache::default(),
            open_split: daedalus_core::split::SplitCache::default(),
            split_key: None,
            tris: Vec::new(),
            edges: Vec::new(),
            tools,
            flagged: Vec::new(),
            flagged_ids: Vec::new(),
            typed: String::new(),
            message: None,
            last_cursor: None,
            pointer_in: false,
            shown_highlight: Vec::new(),
            style: Style {
                faces: settings::load("style").as_deref().and_then(FaceStyle::from_key).unwrap_or(FaceStyle::Shaded),
                back_edges: settings::load("back_edges").as_deref() == Some("on"),
            },
            views: Vec::new(),
            view_saved_at: std::time::Instant::now(),
            clicks: (0, std::time::Instant::now(), (0.0, 0.0)),
            // a file given at start is opened below, as File > Open opens it
            path: None,
            doc: 0,
            saved: (0, 0, 0),
            partial: false,
            notice: None,
            dialog: None,
            ask: None,
            after_save: None,
            quit: false,
            shown_title: String::new(),
            // the Large Tool Set down the left side unless across the top was chosen
            toolbar_left: settings::load("toolbar").as_deref() != Some("top"),
            import_up: match settings::load("import-up").as_deref() {
                Some("y") => daedalus_io::UpAxis::Y,
                Some("z") => daedalus_io::UpAxis::Z,
                _ => daedalus_io::UpAxis::File,
            },
            file_up: daedalus_io::UpAxis::File,
            label_edit: None,
            label_fresh: false,
            proxy,
            picking: false,
            chooser_from: (0, 0, 0),
            pending_name: String::new(),
            pending_at: None,
            cut_lines: Vec::new(),
            show_section_cuts: settings::load("section-cuts").as_deref() != Some("off"),
            section_fill: settings::load("section-fill").as_deref() != Some("off"),
            fill_color: settings::load("section-fill-color").as_deref().and_then(settings::parse_color).unwrap_or(settings::FILL_COLOR),
            text3d: Text3dForm {
                text: "Enter text".into(),
                height: daedalus_core::units::format(0.3, settings::load_units()),
                extruded: true,
                depth: daedalus_core::units::format(0.05, settings::load_units()),
                font: settings::load("text3d-font").map(PathBuf::from).filter(|p| p.is_file()),
            },
        };
        s.load_bend_table();
        s.refresh();
        if let Some(p) = path {
            s.open_file(&p, false);
        }
        s
    }

    fn changed(&self) -> bool {
        self.state_key() != self.saved
    }

    /// What tells a saved document from a changed one (see [`document_key`]); a read-only import's study is not kept with it.
    fn state_key(&self) -> (u64, u64, u64) {
        document_key(self.doc, &self.model, self.stress.as_ref().filter(|_| self.readonly.is_none()))
    }

    /// "name — Daedalus", with a dot while there are unsaved changes.
    fn title(&self) -> String {
        let name =
            self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Untitled".into());
        format!("{}{name} — Daedalus", if self.changed() { "• " } else { "" })
    }

    /// What a save or export writes: the model, or a read-only import as it is.
    fn document(&self) -> Scene {
        match &self.readonly {
            Some(m) => Scene::from_mesh(m.clone()),
            None => self.model.document(),
        }
    }

    /// [`App::document`] with the Stress Test study and its results, for the formats that keep them (a `.ddls`) and for the
    /// note of what the others leave out.
    fn document_with_stress(&self) -> Scene {
        let mut scene = self.document();
        if self.readonly.is_none() {
            scene.notes.stress = self.stress.as_ref().map(|s| s.to_text());
        }
        scene
    }

    /// Replaces the document (a new one, an opened file, or an import).
    fn replace(&mut self, scene: &Scene, path: Option<PathBuf>) {
        let (model, readonly) = load(scene);
        let mesh = scene.flatten();
        self.model = model;
        // the old document's pieces are of no more use (keeping them would be harmless, only memory)
        self.parts = None;
        self.hidden_parts = None;
        self.piece_cache = pieces::PieceCache::default();
        self.open_split = daedalus_core::split::SplitCache::default();
        self.split_key = None;
        self.readonly = readonly;
        self.doc += 1;
        self.path = path;
        self.file_up = daedalus_io::UpAxis::File;
        self.partial = false;
        self.notice = None;
        let (units, planes) = (self.tools.units, self.tools.show_section_planes);
        self.tools = Tools::default();
        self.tools.units = units;
        self.tools.show_section_planes = planes;
        self.flagged.clear();
        self.flagged_ids.clear();
        self.typed.clear();
        // the Stress Test the file was saved with comes back, its result drawn (marked old when the part has changed)
        self.stress = None;
        if let (Some(text), None) = (&scene.notes.stress, &self.readonly) {
            match stressui::Stress::from_text(&self.model, text) {
                Ok(s) => {
                    self.stress_open = true;
                    self.stress = Some(s);
                }
                Err(e) => {
                    // said where it is seen: a save writes the model without the study
                    self.notice = Some(Notice {
                        title: "Couldn't open the Stress Test study".into(),
                        lines: vec![sentence(&e), "If you save the model, the study is removed from the file.".into()],
                        copy: None,
                    });
                }
            }
        }
        // the 3D Print panel checks the new document
        if self.print_open {
            self.check_print();
        }
        // an import is a new, unsaved document; an opened file (with its study) or an empty one is unchanged
        self.saved = if mesh.positions.is_empty() || self.path.is_some() { self.state_key() } else { (u64::MAX, 0, 0) };
        self.camera = match mesh.bounds() {
            Some((lo, hi)) => Camera::fit(DVec3::from(lo), DVec3::from(hi)),
            None => Camera::fit(DVec3::new(-1.0, -1.0, 0.0), DVec3::new(6.0, 6.0, 2.0)),
        };
        self.refresh();
    }

    /// Starts something that would throw away unsaved changes: asks first when there are any.
    fn begin(&mut self, p: Pending) {
        if self.changed() {
            self.ask = Some(p);
        } else {
            self.carry_out(p);
        }
    }

    fn carry_out(&mut self, p: Pending) {
        match p {
            Pending::New => {
                self.replace(&Scene::default(), None);
                self.message = Some("New model.".into());
            }
            Pending::Open => self.choose(Purpose::Open, ""),
            Pending::Import => self.choose(Purpose::Import, ""),
            Pending::Quit => self.quit = true,
        }
    }

    /// File > Save (Ctrl+S): in place, in the format the file was opened in when Daedalus writes it; else the Save dialog
    /// (a new model; a SketchUp model, beside it as STEP; a file read in part), as `formats::save_target` decides. `then`
    /// runs once it is saved.
    fn save(&mut self, then: Option<Pending>) {
        match daedalus_io::formats::save_target(self.path.as_deref(), !self.partial, false) {
            SaveTo::File(p) => {
                if self.save_to(&p) {
                    if let Some(t) = then {
                        self.carry_out(t);
                    }
                }
            }
            SaveTo::Ask { folder, name, format } => self.ask_where(then, folder, &name, format),
        }
    }

    /// File > Save As: the Save dialog, starting at the document's file and in its format (STEP when Daedalus does not write
    /// it).
    fn save_as(&mut self, then: Option<Pending>) {
        if let SaveTo::Ask { folder, name, format } = daedalus_io::formats::save_target(self.path.as_deref(), !self.partial, true) {
            self.ask_where(then, folder, &name, format);
        }
    }

    fn ask_where(&mut self, then: Option<Pending>, folder: Option<PathBuf>, name: &str, format: daedalus_io::formats::Format) {
        self.after_save = then;
        let at = folder.map(|f| f.join(name));
        self.choose_at(Purpose::SaveAs(format), at.as_deref(), name);
    }

    /// Saves the document to `path` in the format its ending names, the lengths of a STEP file in the units shown. What that
    /// format could not hold is shown in a notice, with a button to keep everything in a `.ddls` copy too.
    fn save_to(&mut self, path: &Path) -> bool {
        let opts = daedalus_io::SaveOptions { units: self.tools.units, up: self.file_up };
        match daedalus_io::save_scene_with(&self.document_with_stress(), path, &opts) {
            Ok(left_out) => {
                self.path = Some(path.to_path_buf());
                self.partial = false;
                self.saved = self.state_key();
                self.message = Some(format!("Saved {}.", short(path)));
                self.notice = saved_notice(path, &left_out);
                true
            }
            Err(e) => {
                self.message = Some(format!("Couldn't save the model: {e}."));
                false
            }
        }
    }

    /// The notice's button: a full copy as `.ddls` beside the file just saved; the Save dialog first when a file of that name
    /// is there already, so it is not written over unasked.
    fn full_copy(&mut self, copy: PathBuf) {
        if copy.exists() {
            self.choose_at(Purpose::Copy, Some(&copy), &short(&copy));
        } else {
            self.save_copy(&copy);
        }
    }

    /// Writes the whole document to a `.ddls` file; the document's own file and its saved state stay as they are.
    fn save_copy(&mut self, path: &Path) {
        let doc = self.document_with_stress();
        match daedalus_io::finite_write(&doc).and_then(|()| Ok(daedalus_io::write_file(path, daedalus_io::native::write_scene(&doc))?)) {
            Ok(()) => {
                self.message = Some(format!("Saved a full copy as {}.", short(path)));
                self.notice = None;
            }
            Err(e) => self.message = Some(format!("Couldn't save the full copy: {e}.")),
        }
    }

    fn open_file(&mut self, path: &Path, import: bool) {
        // the document's file, unless it is imported: Save writes it again (a SketchUp model: Save asks, beside it)
        let file = (!import).then(|| path.to_path_buf());
        let verb = if import { "Imported" } else { "Opened" };
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        // a SketchUp model: read through skp-convert (OpenSKP)
        if ext == "skp" || ext == "skb" {
            match from_sketchup(path) {
                Ok(scene) => {
                    self.replace(&scene, file);
                    let kept = if import { "" } else { " Saving creates a STEP file next to it. The .skp file isn't changed." };
                    self.message = Some(format!("{verb} {}.{kept}", short(path)));
                }
                Err(e) => self.message = Some(e),
            }
            return;
        }
        // STEP: what Daedalus reads of it, in the file's own units; what it does not read (curved faces) is named
        if ext == "step" || ext == "stp" {
            match std::fs::read(path).map_err(daedalus_io::IoError::from).and_then(|b| daedalus_io::step::read(&b)) {
                Ok(r) => {
                    if let Some(u) = r.units {
                        self.tools.units = u;
                    }
                    self.replace(&r.scene, file);
                    self.message = Some(format!("{verb} {}. Lengths are in {}.", short(path), self.tools.units.name().to_lowercase()));
                    self.not_all_read(path, &r.skipped, &r.notes, Some("STEP"), import);
                }
                Err(e) => self.message = Some(format!("Couldn't open {}: {e}.", short(path))),
            }
            return;
        }
        // DXF: the drawing units it names; what it holds that Daedalus does not read is named
        if ext == "dxf" {
            match std::fs::read(path).map_err(daedalus_io::IoError::from).and_then(|b| daedalus_io::dxf::read(&b)) {
                Ok(r) => {
                    if let Some(u) = r.units {
                        self.tools.units = u;
                    }
                    self.replace(&r.scene, file);
                    self.message = Some(format!("{verb} {}.", short(path)));
                    self.not_all_read(path, &r.skipped, &r.notes, Some("DXF"), import);
                }
                Err(e) => self.message = Some(format!("Couldn't open {}: {e}.", short(path))),
            }
            return;
        }
        match daedalus_io::open_scene_read(path, self.import_up) {
            Ok(o) => {
                // a .ddls file says the units it was saved in (version 7); an older one keeps the units shown
                if let Some(u) = o.units {
                    self.tools.units = u;
                }
                let opened = file.is_some();
                self.replace(&o.scene, file);
                if opened && daedalus_io::UpAxis::applies_to(path) {
                    self.file_up = self.import_up;
                }
                self.message = Some(format!("{verb} {}.", short(path)));
                // DAE and FBX files say what they hold that Daedalus does not read (FBX has no format: Save asks for STEP)
                let format = daedalus_io::formats::Format::of(path).map(|f| f.extension().to_uppercase());
                self.not_all_read(path, &o.skipped, &o.notes, format.as_deref(), import);
            }
            Err(e) => self.message = Some(format!("Couldn't open {}: {e}.", short(path))),
        }
    }

    /// After opening a file Daedalus read only in part: says what is not in the model (`skipped`) and what was passed over
    /// (`notes`), and, for a file that is opened rather than imported, that Save writes a new `format` file beside it (None: a
    /// format Daedalus does not write, which Save never writes over).
    fn not_all_read(&mut self, path: &Path, skipped: &[String], notes: &[String], format: Option<&str>, import: bool) {
        if skipped.is_empty() && notes.is_empty() {
            return;
        }
        let mut lines = Vec::new();
        if !skipped.is_empty() {
            self.partial = !import;
            lines.push("These aren't supported yet, so they aren't in the model:".to_string());
            lines.extend(skipped.iter().map(|l| format!("•  {l}")));
        }
        lines.extend(notes.iter().map(|l| format!("Note: {l}.")));
        if let Some(format) = format.filter(|_| !skipped.is_empty() && !import) {
            lines.push(format!("Saving creates a new {format} file, so the original keeps everything."));
        }
        let title =
            if skipped.is_empty() { format!("Notes about {}", short(path)) } else { format!("Couldn't open all of {}", short(path)) };
        self.notice = Some(Notice { title, lines, copy: None });
    }

    /// Asks for a file: the desktop's own dialog (Minos on Yggdrasil) through the portal, else the built-in browser; starting
    /// in the document's folder.
    fn choose(&mut self, purpose: Purpose, name: &str) {
        let at = self.path.clone();
        self.choose_at(purpose, at.as_deref(), name);
    }

    /// [`State::choose`], starting in the folder `at` is in.
    fn choose_at(&mut self, purpose: Purpose, at: Option<&Path>, name: &str) {
        self.chooser_from = self.state_key();
        #[cfg(target_os = "linux")]
        {
            if self.picking {
                return; // one is open already
            }
            self.picking = true;
            let proxy = self.proxy.clone();
            portal::ask(purpose, at, name, move |answer| {
                let _ = proxy.send_event(AppEvent::Picked(purpose, answer));
            });
            self.pending_name = name.to_string();
            self.pending_at = at.map(Path::to_path_buf);
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.dialog = Some(FileDialog::new(purpose, at, name));
        }
    }

    /// The portal's answer.
    #[cfg(target_os = "linux")]
    fn picked(&mut self, purpose: Purpose, answer: portal::Answer) {
        self.picking = false;
        match answer {
            portal::Answer::Chosen(mut path) => {
                // a save dialog may hand back a name without its ending (the portal adds the chosen filter's when it says)
                if path.extension().is_none() {
                    match purpose {
                        Purpose::SaveAs(f) => {
                            path.set_extension(f.extension());
                        }
                        Purpose::Copy => {
                            path.set_extension(daedalus_io::formats::Format::Native.extension());
                        }
                        Purpose::Export => {
                            path.set_extension("stl");
                        }
                        Purpose::Step | Purpose::PartStep => {
                            path.set_extension("step");
                        }
                        Purpose::FlatDxf => {
                            path.set_extension("dxf");
                        }
                        Purpose::CalculixDeck => {
                            path.set_extension("inp");
                        }
                        _ => {}
                    }
                }
                self.dialog_done(purpose, path);
            }
            portal::Answer::Cancelled => self.after_save = None,
            portal::Answer::NoPortal => {
                let name = std::mem::take(&mut self.pending_name);
                let at = self.pending_at.take();
                self.dialog = Some(FileDialog::new(purpose, at.as_deref(), &name));
            }
        }
        self.window.request_redraw();
    }

    /// A file chosen in the dialog.
    fn dialog_done(&mut self, purpose: Purpose, path: PathBuf) {
        if stale_choice(purpose, self.saved, self.chooser_from, self.state_key()) {
            // the model or its study was changed while the file was being chosen (the window still takes clicks): not thrown away unasked
            self.message = Some(format!(
                "Couldn't open {} because you changed the model in the meantime. Save the model, or open the file again.",
                short(&path)
            ));
            return;
        }
        match purpose {
            Purpose::Open => self.open_file(&path, false),
            Purpose::Import => self.open_file(&path, true),
            Purpose::SaveAs(_) => {
                if self.save_to(&path) {
                    if let Some(t) = self.after_save.take() {
                        self.carry_out(t);
                    }
                }
            }
            Purpose::Copy => self.save_copy(&path),
            Purpose::Export => match daedalus_io::save_scene(&self.document(), &path) {
                Ok(()) => self.message = Some(format!("Exported {}.", short(&path))),
                Err(e) => self.message = Some(format!("Couldn't export the model: {e}.")),
            },
            Purpose::Texture => self.add_texture_from(&path),
            Purpose::BendTable => self.import_bend_table(&path),
            Purpose::Step => match daedalus_sheet::export::scene_step(&self.document()) {
                Ok(r) => match daedalus_io::write_file(&path, r.text) {
                    Ok(()) => {
                        let parts = count(r.parts, "sheet-metal part", "sheet-metal parts");
                        let solids = count(r.solids, "other solid", "other solids");
                        let mut note = format!("Exported {} with {parts} and {solids}.", short(&path));
                        if !r.skipped.is_empty() {
                            note.push_str(&format!(" Left out because they aren't closed solids: {}.", r.skipped.join(", ")));
                        }
                        self.message = Some(note);
                    }
                    Err(e) => self.message = Some(format!("Couldn't export the model: {}.", io_reason(&e))),
                },
                Err(e) => self.message = Some(format!("Couldn't export the model: {e}.")),
            },
            Purpose::PartStep => {
                let made = self.sheet_part().ok_or_else(|| "select a sheet-metal part first".to_string()).and_then(|(i, _, p)| {
                    let w = self.model.instance_world(i).unwrap_or_default();
                    p.solid_placed(&w).and_then(|b| daedalus_sheet::part::step(&[b])).map_err(|e| e.to_string())
                });
                self.message = Some(match made.and_then(|t| daedalus_io::write_file(&path, t).map_err(|e| io_reason(&e))) {
                    Ok(()) => format!("Exported {}.", short(&path)),
                    Err(e) => format!("Couldn't export the part: {e}."),
                });
            }
            Purpose::FlatDxf => {
                let units = if self.dxf_inches { daedalus_io::dxf2d::Units::Inches } else { daedalus_io::dxf2d::Units::Millimeters };
                let made = self
                    .sheet_part()
                    .ok_or_else(|| "select a sheet-metal part first".to_string())
                    .and_then(|(_, _, p)| p.flat_dxf(units).map_err(|e| e.to_string()));
                self.message = Some(match made.and_then(|t| daedalus_io::write_file(&path, t).map_err(|e| io_reason(&e))) {
                    Ok(()) => format!("Exported the flat pattern to {}.", short(&path)),
                    Err(e) => format!("Couldn't export the flat pattern: {e}."),
                });
            }
            Purpose::CalculixDeck => {
                // written on the stress test's own thread (a fine grid's deck takes seconds); render() says when it is done
                let state = self.model.state();
                let started = match &mut self.stress {
                    Some(s) if s.state == state => s.export_calculix(path),
                    Some(_) => Err("the model has changed. Click the part again first".into()),
                    None => Err("choose a part in the Stress Test panel first".into()),
                };
                self.message = Some(match started {
                    Ok(()) => "Exporting the stress test…".into(),
                    Err(e) => format!("Couldn't export the stress test: {e}."),
                });
                self.window.request_redraw();
            }
        }
    }

    /// A texture from an image file: added to the model (a tile 1 m square to start with; Entity Info changes it) and
    /// taken up by Paint Bucket.
    fn add_texture_from(&mut self, path: &Path) {
        if self.readonly.is_some() {
            return;
        }
        if image::open(path).is_err() {
            self.message = Some(format!("Couldn't open {} as an image. Use a JPEG, PNG, or BMP file.", short(path)));
            return;
        }
        let name = path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Texture".into());
        let i = self.model.add_texture(daedalus_core::scene::Texture { name, path: path.display().to_string(), size: [1.0, 1.0] });
        self.sync_textures();
        self.tools.paint_color = Some(self.texture_paint(i));
        self.set_tool(Tool::PaintBucket);
        self.message = Some("Click the faces to paint with this texture. To see it, use View > Shaded with Textures.".into());
    }

    /// Paint of texture `i`: its average colour (grey before the textures are read) with the texture over it.
    fn texture_paint(&self, i: usize) -> daedalus_core::Paint {
        daedalus_core::Paint { rgb: self.texture_colors.get(i).copied().unwrap_or([200, 200, 200]), texture: Some(i as u16) }
    }

    /// Entity Info on the one selected group or component: `paint` changes its paint (by its number).
    fn paint_group(&mut self, paint: impl FnOnce(&mut Model, usize) -> Result<(), daedalus_core::TopologyError>) {
        if let Some(i) = self.one_instance() {
            if let Err(e) = paint(&mut self.model, i) {
                self.message = Some(format!("Couldn't change the paint: {e}."));
            }
            self.after_edit();
        }
    }

    /// The model's textures onto the GPU, when they changed: each image resized to one layer (a missing file shows as a
    /// grey check), and its average colour kept.
    fn sync_textures(&mut self) {
        let paths: Vec<String> = self.model.textures().iter().map(|t| t.path.clone()).collect();
        if paths == self.loaded_textures {
            return;
        }
        let side = render::TEXTURE_SIZE;
        let mut layers = Vec::new();
        let mut colors = Vec::new();
        for p in &paths {
            let img = match image::open(p) {
                Ok(i) => i.resize_exact(side, side, image::imageops::FilterType::Triangle).to_rgba8(),
                Err(_) => image::RgbaImage::from_fn(side, side, |x, y| {
                    if (x / 32 + y / 32) % 2 == 0 {
                        image::Rgba([170, 170, 175, 255])
                    } else {
                        image::Rgba([210, 210, 215, 255])
                    }
                }),
            };
            let n = (side * side) as u64;
            let sum = img.pixels().fold([0u64; 3], |s, px| [s[0] + px[0] as u64, s[1] + px[1] as u64, s[2] + px[2] as u64]);
            colors.push(sum.map(|c| (c / n) as u8));
            layers.push(img.into_raw());
        }
        self.gpu.set_textures(&layers);
        self.texture_colors = colors;
        self.loaded_textures = paths;
    }

    fn size(&self) -> (f32, f32) {
        (self.gpu.config.width as f32, self.gpu.config.height as f32)
    }

    /// Rebuilds GPU geometry after an edit, a selection change or a preview step.
    fn refresh(&mut self) {
        self.tools.axes = self.model.notes().axes;
        let preview = self.tools.preview_mesh(&self.model);
        self.display = match (&self.readonly, &preview) {
            (Some(m), _) => m.clone(),
            (None, Some(p)) => p.to_mesh(),
            (None, None) => self.model.mesh().to_mesh(),
        };
        // inside a painted group or component, what has no colour of its own shows the paint of the nearest one round it
        if let Some(p) = self.model.open_paint().filter(|_| self.readonly.is_none()) {
            self.display.paint_unpainted(p);
        }
        self.active_faces = self.display.faces.len();
        self.active_vertices = self.display.positions.len() as u32;
        // its triangles and edges: kept while the model is unchanged (a highlight or a hover does not split any face again), and
        // after an edit only the faces it changed are split again
        let key = (self.doc, self.model.revision(), self.readonly.is_some(), self.show_hidden);
        (self.tris, self.edges) = if preview.is_some() {
            (self.display.face_triangles_with(self.show_hidden), self.display.edges_to_draw(self.show_hidden))
        } else {
            if self.split_key != Some(key) {
                self.open_split.update(&self.display, self.show_hidden);
                self.split_key = Some(key);
            }
            (self.open_split.tris().to_vec(), self.open_split.edges().to_vec())
        };
        self.owners.clear();
        // the layer each face shows with Colour by Layer: its own, or for one on Layer0 that of the group round it (none for
        // one that keeps its own colours)
        let around = if self.readonly.is_some() { 0 } else { self.model.open_layer() };
        let mut shown: Vec<Option<u16>> =
            (0..self.display.faces.len()).map(|f| Some(Some(self.display.layer_of(f)).filter(|&l| l != 0).unwrap_or(around))).collect();
        self.hidden_owners.clear();
        let mut highlight = if preview.is_some() { Vec::new() } else { self.tools.highlight() };
        // which group's section plane cuts each piece drawn, from the open context's own geometry on (none without cuts)
        let cuts = self.show_section_cuts;
        let open_cut = if self.readonly.is_none() { self.model.cut_around() } else { None };
        let mut spans = vec![sections::Span { face: 0, vertex: 0, cut: open_cut.filter(|_| cuts) }];
        let mut span = |display: &Mesh, cut: Option<Section>| {
            spans.push(sections::Span { face: display.faces.len(), vertex: display.positions.len() as u32, cut: cut.filter(|_| cuts) })
        };
        if self.readonly.is_none() {
            // the groups and components, rebuilt when they may have changed: only the pieces an edit changed are split again
            let key = (self.doc, self.model.parts_revision());
            if self.parts.as_ref().is_none_or(|p| p.0 != key) {
                let cache = &mut self.piece_cache;
                let parts = self.model.with_part_pieces(|inside, outside| cache.build(inside, outside));
                self.parts = Some((key, parts));
            }
            let lit = self.tools.highlight_instances();
            let moving = self.tools.preview_instances();
            let (_, parts) = self.parts.as_ref().expect("built above");
            let (tris, edges) = (&mut self.tris, &mut self.edges);
            let (state, open) = (self.model.state(), self.model.open_path());
            let mut stress = self.stress.as_mut();
            for (i, placed) in &parts.inside {
                // the part under a stress test: painted with its supports and loads, or drawn as the result
                if let Some(drawn) = stress.as_mut().filter(|s| s.is_part(open, *i) && moving.is_none()).and_then(|s| s.display(state)) {
                    self.owners.extend(std::iter::repeat_n(*i, drawn.0.faces.len()));
                    span(&self.display, placed.first().and_then(|p| p.cut));
                    pieces::append_stress(&mut self.display, tris, edges, &mut shown, drawn);
                    continue;
                }
                let mut place = |xf: Option<&daedalus_core::scene::Xform>, owners: &mut Vec<usize>, display: &mut Mesh, lit_now: bool| {
                    let from = display.faces.len();
                    for p in placed {
                        // a group being moved takes its plane along
                        span(display, p.cut.map(|c| xf.map_or(c, |xf| c.placed(xf))));
                        pieces::append(display, tris, edges, &mut shown, p, xf);
                        owners.extend(std::iter::repeat_n(*i, p.mesh.faces.len()));
                    }
                    if lit_now {
                        highlight.extend(from..display.faces.len());
                    }
                };
                match &moving {
                    Some((ids, xf, copy)) if ids.contains(i) => {
                        if *copy {
                            place(None, &mut self.owners, &mut self.display, false);
                        }
                        place(Some(xf), &mut self.owners, &mut self.display, true);
                    }
                    _ => place(None, &mut self.owners, &mut self.display, lit.contains(i)),
                }
            }
            self.faded_from = self.display.faces.len();
            self.faded_vertex = self.display.positions.len() as u32;
            for p in &parts.outside {
                span(&self.display, p.cut);
                pieces::append(&mut self.display, &mut self.tris, &mut self.edges, &mut shown, p, None);
            }
            // View > Hidden Geometry: what is hidden inside groups (closed ones too; moved with its group), then the hidden
            // groups and components, faded (the open context's own hidden faces are drawn with it above)
            self.hidden_from = self.display.faces.len();
            span(&self.display, None);
            if self.show_hidden {
                let before = self.display.faces.len();
                let key = (self.doc, self.model.parts_revision());
                if self.hidden_parts.as_ref().is_none_or(|h| h.0 != key) {
                    self.hidden_parts = Some((key, self.model.hidden_parts()));
                }
                let (_, hidden) = self.hidden_parts.as_ref().expect("worked out above");
                self.hidden_owners = append_hidden(&mut self.display, &mut self.tris, &mut self.edges, hidden, moving.as_ref());
                shown.extend((before..self.display.faces.len()).map(|f| Some(self.display.layer_of(f))));
            }
        } else {
            self.faded_from = self.display.faces.len();
            self.faded_vertex = self.display.positions.len() as u32;
            self.hidden_from = self.display.faces.len();
        }
        // the section cuts: black lines round them, and the fill (not of hidden geometry shown faded)
        let model_cut = self.model_cut();
        self.cut_lines = sections::cut_lines(&self.display, &spans, self.hidden_from, model_cut)
            .into_iter()
            .flat_map(|(a, b, cut)| [a, b].map(|p| LineVertex { cut: render::plane(cut), ..LineVertex::at(p, [0.0, 0.0, 0.0, 1.0]) }))
            .collect();
        let fills = if self.section_fill { sections::fills(&self.display, &spans, self.hidden_from, model_cut) } else { Vec::new() };
        highlight.sort_unstable();
        // `self.edges` is the display's visible edges, put together piece by piece above (each piece's own vertices follow
        // the ones before, so the lists add up in order: what `self.display.visible_edges()` gives, without sorting it all)
        self.sync_textures();
        let tiles: Vec<[f64; 2]> = self.model.textures().iter().map(|t| t.size).collect();
        // 3D Print: the overhangs and thin walls painted on a copy of what is drawn (Colour by Layer steps aside while
        // they are shown, or it would hide them)
        let painted = if self.print_open { self.print.painted(&self.display, (self.doc, self.model.state())) } else { None };
        // each face's layer colour with Colour by Layer (and no print check painted), None without it (a drawing of
        // lines alone has an empty list)
        let by_layer = (self.color_by_layer && painted.is_none()).then(|| pieces::layer_colours(&shown, self.model.layers()));
        self.gpu.set_scene(
            painted.as_ref().unwrap_or(&self.display),
            &self.tris,
            &self.edges,
            &highlight,
            &self.tools.edges,
            &self.flagged,
            (self.faded_from, self.faded_vertex),
            &tiles,
            by_layer.as_deref(),
            &spans,
            (&fills, self.fill_color),
        );
        self.shown_highlight = highlight;
        self.window.request_redraw();
    }

    /// The model's own section plane that cuts, while View > Section Cuts is on: it cuts everything.
    fn model_cut(&self) -> Option<Section> {
        self.model.notes().cutting().filter(|_| self.show_section_cuts)
    }

    /// What a face of the display is: the geometry being edited (its face number), an instance, or outside.
    fn owner(&self, f: usize) -> (Option<usize>, Option<usize>) {
        if f < self.active_faces {
            (Some(f), None)
        } else if f < self.faded_from {
            (None, self.owners.get(f - self.active_faces).copied())
        } else {
            (None, f.checked_sub(self.hidden_from).and_then(|k| self.hidden_owners.get(k)).copied())
        }
    }

    /// The mouse ray, snapped to nearby endpoints and midpoints, else the face
    /// under it, else the ground plane.
    fn resolve_cursor(&self) -> Cursor {
        let (w, h) = self.size();
        let (origin, dir) = self.camera.ray(self.cursor.0, self.cursor.1, w, h);
        let face_hit = self.display.pick_triangles(&self.tris, origin.into(), dir.into());

        let mut candidates: Vec<(DVec3, Snap)> = Vec::new();
        for &(a, b) in &self.edges {
            let (pa, pb) = (DVec3::from(self.display.positions[a as usize]), DVec3::from(self.display.positions[b as usize]));
            candidates.push((pa, Snap::Endpoint));
            candidates.push((pb, Snap::Endpoint));
            candidates.push(((pa + pb) * 0.5, Snap::Midpoint));
        }
        candidates.extend(self.tools.pending_points().into_iter().map(|p| (DVec3::from(p), Snap::Endpoint)));
        // the origin, and the point of each axis nearest the mouse (as SketchUp snaps onto the axes)
        let axes = self.model.notes().axes;
        let axes_at = DVec3::from(axes.origin);
        candidates.push((axes_at, Snap::Origin));
        for (i, axis) in axes.dirs.into_iter().map(DVec3::from).enumerate() {
            let b = axis.dot(dir);
            let denom = 1.0 - b * b;
            if denom.abs() > 1e-6 {
                let w0 = axes_at - origin;
                let s = (b * dir.dot(w0) - axis.dot(w0)) / denom;
                candidates.push((axes_at + axis * s, Snap::OnAxis(i as u8)));
            }
        }
        // guide points, and the point of each guide line nearest the mouse
        for g in &self.model.notes().guides {
            match *g {
                Guide::Point(p) => candidates.push((DVec3::from(p), Snap::OnGuide)),
                Guide::Line(p, d) => {
                    let (p, d) = (DVec3::from(p), DVec3::from(d));
                    let b = d.dot(dir);
                    let denom = 1.0 - b * b;
                    if denom.abs() > 1e-6 {
                        let w0 = p - origin;
                        let s = (b * dir.dot(w0) - d.dot(w0)) / denom;
                        candidates.push((p + d * s, Snap::OnGuide));
                    }
                }
            }
        }

        let visible = |p: DVec3| match face_hit {
            Some((_, t)) => (p - origin).dot(dir) <= t * 1.001 + 1e-4,
            None => true,
        };
        let mut best: Option<(DVec3, Snap, f32)> = None;
        for (p, snap) in candidates {
            let Some((x, y)) = self.camera.project(p, w, h) else { continue };
            let d = ((x - self.cursor.0).powi(2) + (y - self.cursor.1).powi(2)).sqrt();
            // Endpoints win over midpoints, and both over a guide, at the same distance.
            let rank = d + match snap {
                Snap::Midpoint => 2.0,
                Snap::OnGuide => 3.0,
                Snap::OnAxis(_) => 4.0,
                _ => 0.0,
            };
            if d <= SNAP_RADIUS && best.is_none_or(|b| rank < b.2) && visible(p) {
                best = Some((p, snap, rank));
            }
        }

        let face_plane = |f: usize, at: DVec3| Plane::from_point_normal(at.into(), render::newell(&self.display, &self.display.faces[f]));
        let hit = match (best, face_hit) {
            (Some((p, snap, _)), fh) => {
                let on_face = fh.and_then(|(f, _)| {
                    let plane = face_plane(f, p)?;
                    let off = (p - DVec3::from(plane.origin)).dot(DVec3::from(plane.normal)).abs();
                    let face_point = origin + dir * fh?.1;
                    let off_face = (p - face_point).dot(DVec3::from(plane.normal)).abs();
                    (off < 1e-4 && off_face < 1e-3 * (1.0 + p.length())).then_some((f, plane))
                });
                let ground = self.ground();
                let (face, plane) = match on_face {
                    Some((f, plane)) => (Some(f), plane),
                    None if (p - DVec3::from(ground.origin)).dot(DVec3::from(ground.normal)).abs() < 1e-5 => (None, ground),
                    None => (None, Plane { origin: p.into(), ..ground }),
                };
                let (face, instance) = face.map_or((None, None), |f| self.owner(f));
                Some(Hit { point: p.into(), plane, face, line: None, instance, snap })
            }
            (None, Some((f, t))) => {
                let p = origin + dir * t;
                let (face, instance) = self.owner(f);
                face_plane(f, p).map(|plane| Hit { point: p.into(), plane, face, line: None, instance, snap: Snap::OnFace })
            }
            (None, None) => {
                let ground = self.ground();
                ground.intersect_ray(origin.into(), dir.into()).map(|p| Hit {
                    point: p,
                    plane: ground,
                    face: None,
                    line: None,
                    instance: None,
                    snap: Snap::Ground,
                })
            }
        };
        // the loose line nearest the mouse on screen, for the Eraser (one not drawn, on a layer that is off or hidden, is not
        // there to erase)
        let active_lines = if self.readonly.is_some() { 0 } else { self.model.mesh().lines.len() };
        let line = self.display.lines.iter().take(active_lines).enumerate().filter_map(|(i, &[a, b])| {
            if !self.display.edge_shown(a, b, self.show_hidden) {
                return None;
            }
            let pa = self.camera.project(DVec3::from(self.display.positions[a as usize]), w, h)?;
            let pb = self.camera.project(DVec3::from(self.display.positions[b as usize]), w, h)?;
            let d = edgepick::segment_distance(self.cursor, pa, pb);
            (d <= SNAP_RADIUS * 0.6).then_some((i, d))
        });
        let line = line.min_by(|x, y| x.1.total_cmp(&y.1)).map(|(i, _)| i);
        let hit = hit.map(|h| Hit { line, ..h });
        Cursor { origin: origin.into(), dir: dir.into(), hit }
    }

    /// The ground for drawing: the red-green plane of the drawing axes.
    fn ground(&self) -> Plane {
        let a = self.model.notes().axes;
        Plane { origin: a.origin, u: a.dirs[0], v: a.dirs[1], normal: a.dirs[2] }
    }

    /// The text under the mouse, if any (by where it is drawn on screen); screen text is on top.
    fn label_at(&self) -> Option<TextRef> {
        let (w, h) = self.size();
        let ppp = self.egui_ctx.pixels_per_point();
        let notes = self.model.notes();
        notes
            .screen_texts
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, t)| {
                on_text(&t.text, SCREEN_TEXT_FONT, (t.x as f32 * w, t.y as f32 * h), self.cursor, ppp).then_some(TextRef::Screen(i))
            })
            .or_else(|| {
                notes.labels.iter().enumerate().rev().find_map(|(i, l)| {
                    let at = self.camera.project(DVec3::from(l.at), w, h)?;
                    on_text(&l.text, LABEL_FONT, at, self.cursor, ppp).then_some(TextRef::Model(i))
                })
            })
    }

    /// What a left press where the mouse is would be for.
    fn left_press(&self) -> LeftPress {
        LeftPress::new(self.label_edit.is_some(), self.readonly.is_none(), self.label_at())
    }

    /// The mouse, for moving text: where it is, the view's size, and the camera.
    fn pointer(&self) -> Pointer {
        Pointer { at: self.cursor, view: self.size(), camera: self.camera }
    }

    /// The screen as the edge pick sees it: the display, its triangles and the edges drawn.
    fn screen(&self) -> edgepick::Screen<'_> {
        edgepick::Screen {
            camera: &self.camera,
            size: self.size(),
            mesh: &self.display,
            tris: &self.tris,
            edges: &self.edges,
            active_vertices: self.active_vertices,
        }
    }

    /// How far along the edge `a`-`b` (0 at `a`, 1 at `b`) the mouse is: where the pick ray passes nearest to it.
    fn edge_click_param(&self, a: u32, b: u32) -> f64 {
        self.screen().along(self.cursor, a, b)
    }

    /// The edge or loose line of the geometry being edited nearest the mouse on screen (within a few pixels), if no face
    /// stands in front of it: what a Select click near a line takes, as in SketchUp, rather than the face behind.
    fn edge_at(&self) -> Option<[u32; 2]> {
        self.screen().edge_at(self.cursor, EDGE_PICK_RADIUS * self.window.scale_factor() as f32)
    }

    /// The open context's section plane whose outline is under the mouse, while the outlines are shown.
    fn section_at(&self) -> Option<usize> {
        if self.readonly.is_some() {
            return None;
        }
        let outline = self.tools.section_segments(&self.model, self.camera.distance * SECTION_SIZE);
        let reach = EDGE_PICK_RADIUS * self.window.scale_factor() as f32;
        edgepick::section_at(&self.camera, self.size(), &outline, self.cursor, reach)
    }

    /// What Entity Info shows about the selection (worked out again only when the model or the selection changed).
    fn info(&mut self) -> Option<ui::Info> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            self.doc,
            self.model.state(),
            self.model.open_depth(),
            &self.tools.selected,
            &self.tools.edges,
            &self.tools.instances,
            self.tools.units.key(),
        )
            .hash(&mut h);
        let key = h.finish();
        if let Some((k, info)) = &self.info_cache {
            if *k == key {
                return info.clone();
            }
        }
        let units = self.tools.units;
        // a read-only import's own mesh (the model is empty then; its curves are not worked out)
        let mesh = self.display_active();
        let (faces, edges, inst) = (&self.tools.selected, &self.tools.edges, &self.tools.instances);
        let info = if faces.is_empty() && inst.is_empty() && !edges.is_empty() {
            edge_info(self.readonly.is_none().then_some(&self.model), &mesh, edges, units, key)
        } else if faces.len() == 1 && edges.is_empty() && inst.is_empty() && faces[0] < mesh.faces.len() {
            let f = faces[0];
            let area: f64 = mesh
                .triangulate_face(f)
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|v| DVec3::from(mesh.positions[v as usize]));
                    (b - a).cross(c - a).length() / 2.0
                })
                .sum();
            let texture = mesh.color_of(f).and_then(|p| p.texture).and_then(|t| self.model.textures().get(t as usize)).map(|t| {
                (t.name.clone(), daedalus_core::units::format(t.size[0], units), daedalus_core::units::format(t.size[1], units), key)
            });
            Some(ui::Info::Face { area: daedalus_core::units::format_area(area, units), holes: mesh.holes_of(f).len(), texture })
        } else if inst.len() == 1 && faces.is_empty() && edges.is_empty() {
            group_info(&self.model, inst[0], units)
        } else if self.tools.has_selection() {
            Some(ui::Info::Many(faces.len() + edges.len() + inst.len()))
        } else {
            None
        };
        self.info_cache = Some((key, info.clone()));
        info
    }

    /// The selected sheet-metal part: its instance, its definition and its description.
    fn sheet_part(&self) -> Option<(usize, usize, daedalus_sheet::part::SheetPart)> {
        let i = self.one_instance()?;
        let def = self.model.instances().get(i)?.def;
        let text = self.model.definition(def)?.part.as_deref().filter(|t| daedalus_sheet::part::is_sheet(t))?;
        daedalus_sheet::part::SheetPart::from_text(text).ok().map(|p| (i, def, p))
    }

    /// The part as the Sheet Metal panel shows it (worked out again only when the model or the selection changed).
    fn sheet_view(&mut self) -> Option<ui::SheetView> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.doc, self.model.state(), self.one_instance()).hash(&mut h);
        let key = h.finish();
        if let Some((k, v)) = &self.sheet_cache {
            if *k == key {
                return v.clone();
            }
        }
        let view = self.sheet_part().map(|(_, def, p)| {
            let (flat_loops, bend_lines) = p.flat_drawing().unwrap_or_default();
            let base = p.outline();
            ui::SheetView {
                name: self.model.definition(def).map(|d| d.name.clone()).unwrap_or_default(),
                material: p.material.clone(),
                thickness: p.rule.thickness,
                k_factor: p.rule.k_factor,
                bend_radius: p.rule.bend_radius,
                relief: (relief_index(p.rule.corner_relief_shape), p.rule.corner_relief, p.rule.relief_width, p.rule.relief_depth),
                flat: p.shown_flat,
                flanges: p
                    .flanges
                    .iter()
                    .map(|f| {
                        use daedalus_sheet::part::{FlangePosition, FoldPosition, StepKind};
                        let kind = f.kind();
                        let pos = if kind == StepKind::Fold {
                            FoldPosition::ALL.iter().position(|q| Some(*q) == FoldPosition::from_key(&f.position)).unwrap_or(0)
                        } else {
                            FlangePosition::ALL.iter().position(|q| Some(*q) == FlangePosition::from_key(&f.position)).unwrap_or(0)
                        };
                        let k = match kind {
                            StepKind::Flange => 0,
                            StepKind::Hem => 1,
                            StepKind::Fold => 2,
                            StepKind::Jog => 3,
                            StepKind::Hole => 4,
                            StepKind::Path => 5,
                        };
                        (f.height, f.angle_deg, pos, f.down, k)
                    })
                    .collect(),
                step_text: p.flanges.iter().map(|f| step_text(&p, f)).collect(),
                base,
                flat_loops,
                bend_lines,
                flat_size: p.flat_size().ok(),
                bends: p.bend_table(),
                checks: p.shop_checks(),
                notes: p.notes.clone(),
                key,
            }
        });
        self.sheet_cache = Some((key, view.clone()));
        view
    }

    /// A change to the selected part: `f` changes it; its faces are made again and put in the model as one undo step. `what` is
    /// said when it fails: "Couldn't add the flange: ...".
    fn change_part(
        &mut self,
        what: &str,
        f: impl FnOnce(&mut daedalus_sheet::part::SheetPart) -> Result<(), daedalus_sheet::util::DocError>,
    ) {
        if self.readonly.is_some() {
            return;
        }
        let Some((i, def, mut p)) = self.sheet_part() else {
            self.message = Some("Select a sheet-metal part first.".into());
            return;
        };
        let done = f(&mut p)
            .and_then(|()| p.faces(p.shown_flat))
            .map_err(|e| e.to_string())
            .and_then(|faces| self.model.set_part(def, p.to_text(), faces).map_err(|e| e.to_string()));
        match done {
            Ok(()) => self.message = None,
            Err(e) => self.message = Some(format!("Couldn't {what}: {e}.")),
        }
        self.tools.model_changed();
        // the part stays selected (its instance number does not change), so the panel keeps showing it
        self.tools.selected.clear();
        self.tools.edges.clear();
        self.tools.instances = vec![i];
        self.after_edit();
    }

    /// Make Sheet Metal Part: the selected face becomes a flat part of that material.
    fn make_sheet_part(&mut self, t: f64, k: f64, r: f64, preset: usize) {
        use daedalus_sheet::part::part_from_face;
        use daedalus_sheet::sheet::RuleValues;
        if self.readonly.is_some() {
            return;
        }
        let [f] = self.tools.selected[..] else {
            self.message = Some("Select a single face to make a sheet-metal part.".into());
            return;
        };
        let name = self.material_name(preset, t);
        // square corner reliefs, as cutting shops such as SendCutSend ask for (SolidCraft's own default cuts none)
        let rule = RuleValues {
            k_factor: k,
            bend_radius: r,
            corner_relief_shape: daedalus_sheet::sheet::ReliefShape::Rectangular,
            ..RuleValues::steel(t)
        };
        // the face as the model has it (open context coordinates are model coordinates while editing)
        let mesh = self.model.mesh().to_mesh();
        let made = part_from_face(&mesh, f, &name, rule)
            .and_then(|(p, place)| p.faces(false).map(|faces| (p, place, faces)))
            .map_err(|e| e.to_string())
            .and_then(|(p, place, faces)| {
                self.model.place_part("Sheet Part", p.to_text(), &faces, &place, Some(f)).map_err(|e| e.to_string())
            });
        match made {
            Ok(i) => {
                self.tools.model_changed();
                self.tools.selected.clear();
                self.tools.instances = vec![i];
                self.sheet_tab = 1;
                self.message = Some("Made a sheet-metal part. To add flanges to its edges, use the Flange tool.".into());
            }
            Err(e) => self.message = Some(format!("Couldn't make the sheet-metal part: {e}.")),
        }
        self.after_edit();
    }

    /// The Flange tool's click: a flange on the part's edge nearest the point clicked.
    fn add_flange_at(&mut self, i: usize, point: [f64; 3]) {
        use daedalus_sheet::part::FlangePosition;
        let Some(world) = self.model.instance_world(i) else { return };
        let Some(back) = world.inverse() else { return };
        let def = self.model.instances()[i].def;
        let is_part = self.model.definition(def).and_then(|d| d.part.as_deref()).is_some_and(daedalus_sheet::part::is_sheet);
        if !is_part {
            self.message = Some("Click an edge of a sheet-metal part. To make one, select a face, then use Tools > Sheet Metal.".into());
            return;
        }
        // select it so the panel shows it, then add the flange there
        self.tools.selected.clear();
        self.tools.instances = vec![i];
        let local = back.apply(point);
        let pick = [local[0] * 1000.0, local[1] * 1000.0, local[2] * 1000.0];
        let (h, a, pos, down, hem) = self.flange_defaults;
        let position = FlangePosition::ALL[pos.min(FlangePosition::ALL.len() - 1)];
        let flat = self.sheet_part().is_some_and(|p| p.2.shown_flat);
        if flat {
            self.message = Some("To add a flange, show the part bent first (Sheet Metal panel, 3D tab).".into());
            return;
        }
        if self.path_defaults.0 {
            let legs = self.path_defaults.1.clone();
            self.change_part("add the path flange", |p| p.add_path_flange(pick, &legs));
        } else if hem {
            self.change_part("add the hem", |p| p.add_hem(pick, h, down));
        } else {
            self.change_part("add the flange", |p| p.add_flange(pick, h, a, position, down));
        }
        self.sheet_open = true;
    }

    /// The Fold tool's click: the first point of the line, then the second, which folds (or jogs) the part along it.
    fn fold_at(&mut self, i: usize, point: [f64; 3]) {
        use daedalus_sheet::part::FoldPosition;
        let Some(back) = self.model.instance_world(i).and_then(|w| w.inverse()) else { return };
        let def = self.model.instances()[i].def;
        let is_part = self.model.definition(def).and_then(|d| d.part.as_deref()).is_some_and(daedalus_sheet::part::is_sheet);
        if !is_part {
            self.message = Some("Click a face of a sheet-metal part. To make one, select a face, then use Tools > Sheet Metal.".into());
            self.tools.sheet.fold_first = None;
            return;
        }
        self.tools.selected.clear();
        self.tools.instances = vec![i];
        if self.sheet_part().is_some_and(|p| p.2.shown_flat) {
            self.message = Some("To fold the part, show it bent first (Sheet Metal panel, 3D tab).".into());
            return;
        }
        let local = back.apply(point);
        let pick = [local[0] * 1000.0, local[1] * 1000.0, local[2] * 1000.0];
        match self.tools.sheet.fold_first.take() {
            Some((j, a)) if j == i => {
                if dist3(a, pick) < 0.5 {
                    self.tools.sheet.fold_first = Some((j, a));
                    self.message = Some("Click a second point on the fold line, farther from the first one.".into());
                    return;
                }
                let (jog, angle, step, pos, down) = self.fold_defaults;
                if jog {
                    self.change_part("add the jog", |p| p.add_jog(a, pick, step, angle, down));
                } else {
                    let position = FoldPosition::ALL[pos.min(FoldPosition::ALL.len() - 1)];
                    self.change_part("add the fold", |p| p.add_fold(a, pick, angle, position, down));
                }
            }
            _ => {
                self.tools.sheet.fold_first = Some((i, pick));
                self.message = Some("Now click a second point on the fold line.".into());
            }
        }
        self.sheet_open = true;
    }

    /// The Hole tool's click: a hole (or cut-out) of the panel's size centred where the part was clicked, on that panel.
    fn hole_at(&mut self, i: usize, point: [f64; 3]) {
        let Some(back) = self.model.instance_world(i).and_then(|w| w.inverse()) else { return };
        let def = self.model.instances()[i].def;
        let is_part = self.model.definition(def).and_then(|d| d.part.as_deref()).is_some_and(daedalus_sheet::part::is_sheet);
        if !is_part {
            self.message = Some("Click a face of a sheet-metal part. To make one, select a face, then use Tools > Sheet Metal.".into());
            return;
        }
        self.tools.selected.clear();
        self.tools.instances = vec![i];
        let local = back.apply(point);
        let pick = [local[0] * 1000.0, local[1] * 1000.0, local[2] * 1000.0];
        let Some((_, _, part)) = self.sheet_part() else { return };
        let Some((panel, at)) = part.panel_at(pick, part.shown_flat) else {
            self.message = Some("Click a flat face of the part, not a bend or an edge.".into());
            self.sheet_open = true;
            return;
        };
        let (round, size) = self.hole_defaults;
        self.change_part("add the hole", |p| p.add_hole(panel, at, round, size));
        self.sheet_open = true;
    }

    /// The materials the Sheet Metal panel offers: the built-in presets, then the bend table's rows (name, thickness,
    /// K-factor, inside radius).
    fn materials(&self) -> Vec<(String, f64, f64, f64)> {
        let presets = daedalus_sheet::part::MATERIALS.iter().map(|m| (m.name.to_string(), m.thickness, m.k_factor, m.bend_radius));
        presets.chain(self.bend_table.iter().map(|r| (r.name(), r.thickness, r.k_factor, r.radius))).collect()
    }

    /// The name of material `preset` (into [`materials`](Self::materials)), or one for typed-in values.
    fn material_name(&self, preset: usize, t: f64) -> String {
        self.materials().get(preset).map(|m| m.0.clone()).unwrap_or_else(|| format!("{t} mm sheet"))
    }

    /// The bend table read again from `~/.config/daedalus/bend-table.csv` (none there: no rows).
    fn load_bend_table(&mut self) {
        let text = settings::config_file("bend-table.csv").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        (self.bend_table, self.bend_table_note) = daedalus_sheet::table::read(&text);
    }

    /// A bend table chosen in the dialog: read, and kept as Daedalus's own copy if any row reads.
    fn import_bend_table(&mut self, path: &std::path::Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.message = Some(format!("Couldn't open the bend table: {}.", io_reason(&e)));
                return;
            }
        };
        let (rows, note) = daedalus_sheet::table::read(&text);
        if rows.is_empty() {
            self.message = Some(format!(
                "Couldn't find any materials in {}: {}.",
                short(path),
                note.first().map(String::as_str).unwrap_or("the file is empty")
            ));
            return;
        }
        let kept = settings::config_file("bend-table.csv").ok_or_else(|| "your home folder wasn't found".to_string()).and_then(|to| {
            std::fs::create_dir_all(to.parent().unwrap_or(&to)).map_err(|e| io_reason(&e))?;
            daedalus_io::write_file(&to, &text).map_err(|e| io_reason(&e))
        });
        match kept {
            Ok(()) => {
                self.load_bend_table();
                let skipped = if note.is_empty() { String::new() } else { format!(" Skipped {}.", count(note.len(), "line", "lines")) };
                self.message = Some(format!("Loaded {} from {}.{skipped}", count(rows.len(), "material", "materials"), short(path)));
            }
            Err(e) => self.message = Some(format!("Couldn't save the bend table: {e}.")),
        }
    }

    /// Stress Test: a click on a solid group or component. A new part (another one, or the same after the model changed) is
    /// read; a click on the part being tested marks the face under it as a support or a load.
    fn stress_pick(&mut self, i: usize, point: [f64; 3]) {
        let state = self.model.state();
        if self.stress.as_ref().is_some_and(|s| s.running()) {
            self.message = Some("Wait for the test to finish.".into());
            return;
        }
        let open = self.model.open_path();
        let same = self.stress.as_ref().is_some_and(|s| s.is_part(open, i) && s.state == state);
        if !same {
            match stressui::Stress::new(&self.model, i) {
                Ok(mut s) => {
                    // a part read again after an edit keeps its settings (its face picks may not fit any more)
                    if let Some(old) = &self.stress {
                        if old.is_part(open, i) {
                            s.keep_settings(old);
                        }
                    }
                    self.message =
                        Some(format!("Testing {}. Click the faces that hold it (supports), then switch to Loads in the panel.", s.name()));
                    self.stress = Some(s);
                }
                Err(e) => self.message = Some(format!("Couldn't test this part: {e}.")),
            }
            self.stress_open = true;
            return;
        }
        if let Some(s) = &mut self.stress {
            self.message = Some(s.pick(point));
        }
    }

    /// Convert to Sheet Metal: a click on a solid group or component. The first picks the face that stays put; the next
    /// ones the edges that become bends (each taken onto the nearest edge of the solid).
    fn convert_pick(&mut self, i: usize, point: [f64; 3]) {
        let Some(back) = self.model.instance_world(i).and_then(|w| w.inverse()) else { return };
        let def = self.model.instances()[i].def;
        let Some(d) = self.model.definition(def) else { return };
        if d.part.is_some() {
            self.message = Some("This is already a sheet-metal part.".into());
            return;
        }
        let local = back.apply(point);
        match &mut self.tools.sheet.convert {
            Some((at, Some(_), bends)) if *at == i => {
                let mesh = &d.ctx.mesh;
                let nearest = mesh
                    .face_edges()
                    .map(|(_, a, b)| nearest_on_segment(local, mesh.positions[a as usize], mesh.positions[b as usize]))
                    .min_by(|p, q| dist3(*p, local).total_cmp(&dist3(*q, local)));
                match nearest {
                    Some(p) => {
                        bends.push(p);
                        let edges = count(bends.len(), "bend edge", "bend edges");
                        self.message = Some(format!("{edges} chosen. Click more, or click Convert in the Sheet Metal panel."));
                    }
                    None => self.message = Some("This solid has no edges.".into()),
                }
            }
            _ => {
                self.tools.sheet.convert = Some((i, Some(local), Vec::new()));
                self.tools.selected.clear();
                self.tools.instances = vec![i];
                self.message = Some(format!("This face of {} stays in place. Now click each edge that should bend.", d.name));
            }
        }
        self.sheet_open = true;
    }

    /// Convert to Sheet Metal: the picked solid made a part.
    fn convert_sheet(&mut self, t: f64, k: f64, r: f64, preset: usize) {
        use daedalus_sheet::sheet::RuleValues;
        let Some((i, Some(fixed), bends)) = self.tools.sheet.convert.clone() else {
            self.message = Some("Click the face that stays in place, then each edge that should bend.".into());
            return;
        };
        let Some(def) = self.model.instances().get(i).map(|x| x.def) else { return };
        let Some(mesh) = self.model.definition(def).map(|d| d.ctx.mesh.clone()) else { return };
        let name = self.material_name(preset, t);
        // square corner reliefs, as cutting shops such as SendCutSend ask for (SolidCraft's own default cuts none)
        let rule = RuleValues {
            k_factor: k,
            bend_radius: r,
            corner_relief_shape: daedalus_sheet::sheet::ReliefShape::Rectangular,
            ..RuleValues::steel(t)
        };
        let made = daedalus_sheet::part::part_from_solid(&mesh, fixed, &bends, &name, rule)
            .map(|mut p| {
                // a shelled solid keeps its own walls: named by them when they are not the preset's thickness
                if (p.thickness() - t).abs() > 1e-6 {
                    p.material = format!("{} mm sheet (the solid's walls)", (p.thickness() * 1000.0).round() / 1000.0);
                }
                p
            })
            .and_then(|p| p.faces(false).map(|f| (p, f)))
            .map_err(|e| e.to_string())
            .and_then(|(p, f)| self.model.set_part(def, p.to_text(), f).map_err(|e| e.to_string()).map(|()| p));
        match made {
            Ok(p) => {
                self.tools.model_changed();
                self.tools.instances = vec![i];
                self.sheet_tab = 2;
                self.set_tool(Tool::Select);
                self.message = Some(if p.notes.is_empty() {
                    "Converted to sheet metal.".into()
                } else {
                    format!("Converted to sheet metal. Note: {}.", p.notes.join("; "))
                });
            }
            Err(e) => self.message = Some(format!("Couldn't convert the solid to sheet metal: {e}.")),
        }
        self.after_edit();
    }

    /// The selected component for the Dynamic Components panels: its attributes and what each works out to now.
    fn dc_view(&self) -> Option<ui::DcView> {
        let i = self.one_instance()?;
        let inst = *self.model.instances().get(i)?;
        let d = self.model.definition(inst.def)?;
        let values = self.model.attribute_values(i);
        let attrs = d
            .attributes
            .iter()
            .map(|a| {
                let now = match &values {
                    Ok(v) => v.get(&a.name.to_lowercase()).map(|x| x.text()).unwrap_or_default(),
                    Err(e) => format!("error: {e}"),
                };
                (a.clone(), now)
            })
            .collect();
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.doc, self.model.state(), i, inst.def).hash(&mut h);
        Some(ui::DcView { name: d.name.clone(), attrs, key: h.finish() })
    }

    /// The Outliner's rows (worked out again only when the model changed): depth, name, component, path from the top.
    fn outline(&mut self) -> &[(usize, String, bool, Vec<usize>)] {
        let key = self.doc.wrapping_mul(1_000_003) ^ self.model.state();
        if self.outline_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.outline_cache = Some((key, self.model.outline()));
        }
        &self.outline_cache.as_ref().expect("just filled").1
    }

    /// The rows as the Outliner shows them: depth, name, component, selected, open for editing.
    fn outline_rows(&mut self) -> Vec<(usize, String, bool, bool, bool)> {
        let open = self.model.open_path().to_vec();
        let picked = self.tools.instances.clone();
        self.outline()
            .iter()
            .map(|(depth, name, component, path)| {
                let (parent, last) = path.split_at(path.len() - 1);
                let selected = parent == open.as_slice() && picked.contains(&last[0]);
                let is_open = path.len() <= open.len() && open[..path.len()] == path[..];
                (*depth, name.clone(), *component, selected, is_open)
            })
            .collect()
    }

    /// An Outliner row picked: the groups it is in are opened and it is selected (an open one is gone back into). One on a
    /// layer that is off, or inside one, is not picked: it is not shown.
    fn outliner_pick(&mut self, i: usize) {
        if self.readonly.is_some() {
            return;
        }
        let Some(path) = self.outline().get(i).map(|r| r.3.clone()) else { return };
        let open = self.model.open_path().to_vec();
        let is_open = path.len() <= open.len() && open[..path.len()] == path[..];
        let (into, mut pick) = if is_open { (&path[..], None) } else { (&path[..path.len() - 1], path.last().copied()) };
        if open != into {
            self.model.close_all();
            for &k in into {
                if let Err(e) = self.model.open(k) {
                    self.message = Some(format!("Couldn't open it: {e}."));
                    // what it is in was not reached: its number means nothing here
                    pick = None;
                    break;
                }
            }
            self.tools.model_changed();
        }
        self.tools.instances.clear();
        self.tools.selected.clear();
        self.tools.edges.clear();
        self.tools.section = None;
        match pick.and_then(|k| self.model.instances().get(k).map(|inst| (k, inst.layer))) {
            Some((_, layer)) if self.model.layer_off(layer) => {
                self.message = Some(format!("Couldn't select it: {}.", daedalus_core::TopologyError::LayerOff));
            }
            Some((k, _)) => self.tools.instances.push(k),
            None => {}
        }
        self.after_edit();
    }

    /// Entity Info on the selected arc or circle: new segments and/or radius.
    fn reshape_curve(&mut self, segments: Option<usize>, radius: Option<f64>) {
        let Some(&[a, b]) = self.tools.edges.first() else { return };
        let Some(c) = self.model.curve_at(a, b) else { return };
        match self.model.reshape_curve(a, b, segments.unwrap_or(c.segments()), radius.unwrap_or(c.radius)) {
            Ok(made) => {
                self.tools.model_changed();
                self.tools.select_edges(&made.edges(), false, false);
                self.message = None;
            }
            Err(e) => self.message = Some(sentence(&e)),
        }
        self.after_edit();
    }

    /// Selects what is under the mouse in the open context: an edge or line near it (a whole curve), else the face or group.
    fn select_under_cursor(&mut self) {
        if let Some(e) = self.edge_at() {
            match self.model.curve_at(e[0], e[1]) {
                Some(c) => self.tools.select_edges(&c.edges(), false, false),
                None => self.tools.select_edge(e, false, false),
            }
        } else {
            let c = self.resolve_cursor();
            let (face, instance) = (c.hit.and_then(|h| h.face), c.hit.and_then(|h| h.instance));
            self.tools.select(&self.model, face, instance, false, false, false);
        }
        self.refresh();
    }

    /// Right-click: what is under the mouse is selected first if it is not already (as in SketchUp), then the menu opens.
    fn open_context_menu(&mut self) {
        if self.tools.tool.edits() || self.tools.tool == Tool::Select {
            if let Some(i) = self.section_at() {
                self.tools.select_section(i);
            } else if let Some(e) = self.edge_at() {
                if self.tools.edges.binary_search(&e).is_err() {
                    self.tools.select_edge(e, false, false);
                }
            } else {
                let c = self.resolve_cursor();
                let (face, instance) = (c.hit.and_then(|h| h.face), c.hit.and_then(|h| h.instance));
                let selected = face.is_some_and(|f| self.tools.selected.binary_search(&f).is_ok())
                    || instance.is_some_and(|i| self.tools.instances.binary_search(&i).is_ok());
                if !selected && (face.is_some() || instance.is_some()) {
                    self.tools.select(&self.model, face, instance, false, false, false);
                }
            }
            self.refresh();
        }
        self.context_at = Some(self.cursor);
        self.context_fresh = true;
        self.window.request_redraw();
    }

    /// Starts typing into text `i`. Text still being typed into is finished first, so its words are kept (and when it was
    /// emptied, and so taken out, `i` still means the same text).
    fn edit_label(&mut self, i: TextRef) {
        let gone = self.finish_label();
        let Some(i) = i.after_taking_out(gone) else { return };
        let notes = self.model.notes();
        let text = match i {
            TextRef::Model(i) => notes.labels.get(i).map(|l| l.text.clone()),
            TextRef::Screen(i) => notes.screen_texts.get(i).map(|t| t.text.clone()),
        };
        if let Some(text) = text {
            self.label_edit = Some((i, text));
            self.label_fresh = true;
        }
    }

    /// Typing into text is done: the words go in (no words: the text goes, and which text went comes back).
    fn finish_label(&mut self) -> Option<TextRef> {
        let (i, text) = self.label_edit.take()?;
        let mut gone = None;
        let text = text.trim().to_string();
        let notes = self.model.notes();
        let unchanged = match i {
            TextRef::Model(i) => notes.labels.get(i).is_some_and(|l| l.text == text),
            TextRef::Screen(i) => notes.screen_texts.get(i).is_some_and(|t| t.text == text),
        };
        if !unchanged {
            self.model.edit_notes(|n| match i {
                TextRef::Model(j) if j < n.labels.len() => {
                    if text.is_empty() {
                        n.labels.remove(j);
                        gone = Some(i);
                    } else {
                        n.labels[j].text = text;
                    }
                }
                TextRef::Screen(j) if j < n.screen_texts.len() => {
                    if text.is_empty() {
                        n.screen_texts.remove(j);
                        gone = Some(i);
                    } else {
                        n.screen_texts[j].text = text;
                    }
                }
                _ => {}
            });
        }
        self.window.request_redraw();
        gone
    }

    fn mouse_moved(&mut self) {
        if self.over_ui {
            self.last_cursor = None;
            return;
        }
        let c = self.resolve_cursor();
        self.last_cursor = Some(c);
        // the text a press here would offer the tool: Move lights it, not the face or group behind it
        let text = match self.left_press() {
            LeftPress::Tool(text) => text,
            LeftPress::FinishTyping => None,
        };
        self.tools.hover_text(text);
        // a push just refused shows the model as it is (the last preview would look like it could be made)
        if self.tools.hover_preview(&self.model, &c) || self.highlight_changed() {
            self.refresh();
        }
        self.window.request_redraw();
    }

    fn click(&mut self) {
        let c = self.resolve_cursor();
        if self.readonly.is_some() && self.tools.tool.edits() {
            self.message = Some("This model is read-only. To edit it, use Tools > Repair Solid.".into());
            return;
        }
        self.message = None;
        // Edit > Mirror > across a face, and the Mirror tool: the selection flipped across the face clicked (any face drawn:
        // in what is being edited, in a group, or outside)
        let pick = self.mirror_pick.take();
        match mirror_click(pick, self.tools.tool, self.tools.has_selection(), self.modifiers.control_key()) {
            Some(MirrorClick::Select) => {
                self.select_under_cursor();
                return;
            }
            Some(MirrorClick::Flip { copy }) => {
                match self.tools.mirror_across(&mut self.model, c.hit.as_ref(), copy) {
                    Ok(_) => self.after_edit(),
                    Err(e) => {
                        self.message = Some(e);
                        self.mirror_pick = pick;
                    }
                }
                return;
            }
            None => {}
        }
        // double- and triple-clicks: within half a second, a few pixels apart
        let now = std::time::Instant::now();
        let (n, at, pos) = self.clicks;
        let near = (pos.0 - self.cursor.0).abs() < 5.0 && (pos.1 - self.cursor.1).abs() < 5.0;
        let count = if near && now.duration_since(at).as_millis() < 500 { n + 1 } else { 1 };
        self.clicks = (count, now, self.cursor);
        // Paint Bucket with Alt: pick up the paint that shows there (on a face, or inside a group) instead of painting
        if self.tools.tool == Tool::PaintBucket && self.modifiers.alt_key() {
            self.tools.pick_up_paint(&mut self.model, &c, self.show_hidden);
            return;
        }
        if self.tools.tool == Tool::PositionCamera {
            if let Some(h) = c.hit {
                self.remember_view();
                self.camera.stand_at(DVec3::from(h.point), EYE_HEIGHT);
                self.set_tool(Tool::LookAround);
            }
            return;
        }
        // text: a double-click with Select types into it, the Eraser takes it
        if let Some(i) = self.label_at() {
            match self.tools.tool {
                Tool::Select if count == 2 => {
                    self.edit_label(i);
                    return;
                }
                Tool::Eraser => {
                    self.model.edit_notes(|n| match i {
                        TextRef::Model(i) => {
                            n.labels.remove(i);
                        }
                        TextRef::Screen(i) => {
                            n.screen_texts.remove(i);
                        }
                    });
                    self.window.request_redraw();
                    return;
                }
                _ => {}
            }
        }
        // Text in empty space is screen text: fixed to the view, tied to nothing in the model
        if self.tools.makes_screen_text(&c) {
            let (w, h) = self.size();
            self.tools.add_screen_text(&mut self.model, f64::from(self.cursor.0 / w), f64::from(self.cursor.1 / h));
            if let Some(i) = self.tools.edit_screen_text.take() {
                self.edit_label(TextRef::Screen(i));
            }
            self.after_edit();
            return;
        }
        // a section plane's outline: Select takes the plane (a double-click turns its cut on or off), the Eraser erases it
        if let Some(i) = self.section_at() {
            match self.tools.tool {
                Tool::Select => {
                    self.tools.select_section(i);
                    if count == 2 {
                        self.tools.toggle_cut(&mut self.model);
                    }
                    self.refresh();
                    return;
                }
                Tool::Eraser => {
                    self.tools.select_section(i);
                    self.tools.erase_section(&mut self.model);
                    self.refresh();
                    return;
                }
                _ => {}
            }
        }
        // Select near an edge or loose line takes the line, not the face behind it (a triple-click still takes everything
        // joined)
        if self.tools.tool == Tool::Select && count < 3 {
            if let Some(e) = self.edge_at() {
                if count == 1 {
                    let (add, toggle) = (self.modifiers.control_key(), self.modifiers.shift_key());
                    // an arc or circle is taken whole, as in SketchUp
                    match self.readonly.is_none().then(|| self.model.curve_at(e[0], e[1])).flatten() {
                        Some(c) => self.tools.select_edges(&c.edges(), add, toggle),
                        None => self.tools.select_edge(e, add, toggle),
                    }
                    self.refresh();
                }
                return;
            }
        }
        // Select in an open group: a click outside it, or a double-click on nothing, closes it (as in SketchUp)
        if self.tools.tool == Tool::Select && self.model.open_depth() > 0 {
            let outside = c.hit.is_some_and(|h| h.face.is_none() && h.instance.is_none() && h.snap == Snap::OnFace);
            if outside || (count == 2 && c.hit.is_none_or(|h| h.face.is_none() && h.instance.is_none())) {
                self.close_group();
                return;
            }
        }
        // Select: a double-click on a group or component opens it for editing
        if self.tools.tool == Tool::Select && count == 2 && self.readonly.is_none() {
            // a sheet-metal part is edited in its panel, not as loose geometry (its faces are made from its description)
            if let Some(i) = c.hit.and_then(|h| h.instance).filter(|&i| {
                let def = self.model.instances()[i].def;
                self.model.definition(def).and_then(|d| d.part.as_deref()).is_some_and(daedalus_sheet::part::is_sheet)
            }) {
                self.tools.selected.clear();
                self.tools.edges.clear();
                self.tools.instances = vec![i];
                self.sheet_open = true;
                self.refresh();
                return;
            }
            if let Some(i) = c.hit.and_then(|h| h.instance) {
                self.open_group(i);
                // and what was double-clicked inside it is selected, a line before the face behind it, as in SketchUp
                self.select_under_cursor();
                return;
            }
        }
        // Smoove, Flip Edge and Add Detail work inside the ground: a click on a ground group opens it, as SketchUp lets them
        // work on it without opening it first
        if matches!(self.tools.tool, Tool::Smoove | Tool::FlipEdge) && self.readonly.is_none() {
            if let Some(i) = c.hit.and_then(|h| h.instance).filter(|_| c.hit.is_some_and(|h| h.face.is_none())) {
                self.open_group(i);
                self.message = Some("The ground is open for editing. Click it again.".into());
                return;
            }
        }
        // Chamfer and Fillet: the edge under the mouse goes into the selection (or out again); the distance is typed
        if matches!(self.tools.tool, Tool::Chamfer | Tool::Fillet) {
            if self.readonly.is_some() {
                return;
            }
            match self.edge_at() {
                Some(e) => {
                    self.tools.select_edge(e, true, true);
                    self.message = None;
                }
                None => self.message = Some("Click an edge of a solid.".into()),
            }
            self.refresh();
            return;
        }
        // Trim and Extend: the line or edge under the mouse, and how far along it the click is
        if matches!(self.tools.tool, Tool::Trim | Tool::Extend) {
            if self.readonly.is_some() {
                return;
            }
            let result = match self.edge_at() {
                Some([a, b]) => {
                    let t = self.edge_click_param(a, b);
                    if self.tools.tool == Tool::Trim {
                        self.model.trim_line(a, b, t)
                    } else {
                        self.model.extend_line(a, b, t)
                    }
                }
                None => Err("Click a line or an edge.".into()),
            };
            self.message = result.err();
            self.tools.model_changed();
            self.after_edit();
            return;
        }
        // Flip Edge: the edge under the mouse turned the other way
        if self.tools.tool == Tool::FlipEdge {
            if self.readonly.is_some() {
                return;
            }
            match self.edge_at() {
                Some([a, b]) => {
                    if self.model.flip_edge(a, b).is_err() {
                        self.message = Some("Couldn't flip this edge. It has to be between two triangles with room for it to turn.".into());
                    }
                    self.tools.model_changed();
                    self.after_edit();
                }
                None => self.message = Some("Double-click the ground, then click an edge between two of its triangles.".into()),
            }
            return;
        }
        // Stress Test: the part, then its supports and loads
        if self.tools.tool == Tool::Stress {
            match c.hit.and_then(|h| h.instance.map(|i| (i, h.point))) {
                Some((i, point)) => self.stress_pick(i, point),
                None => {
                    self.message = Some("Click a solid group or component. To make one from loose faces, use Edit > Make Group.".into())
                }
            }
            self.refresh();
            return;
        }
        // Convert to Sheet Metal: the face that stays put, then the bend edges
        if self.tools.tool == Tool::SheetConvert {
            if self.readonly.is_some() {
                return;
            }
            match c.hit.and_then(|h| h.instance.map(|i| (i, h.point))) {
                Some((i, point)) => self.convert_pick(i, point),
                None => {
                    self.message = Some("Click a solid group or component. To make one from loose faces, use Edit > Make Group.".into())
                }
            }
            self.refresh();
            return;
        }
        // Fold: two points on a face of a sheet-metal part, the line to fold (or jog) along
        if self.tools.tool == Tool::Fold {
            if self.readonly.is_some() {
                return;
            }
            match c.hit.and_then(|h| h.instance.map(|i| (i, h.point))) {
                Some((i, point)) => self.fold_at(i, point),
                None => self.message = Some("Click a face of a sheet-metal part.".into()),
            }
            self.refresh();
            return;
        }
        // Hole: a hole or cut-out on the flat face of a sheet-metal part under the mouse
        if self.tools.tool == Tool::Hole {
            if self.readonly.is_some() {
                return;
            }
            match c.hit.and_then(|h| h.instance.map(|i| (i, h.point))) {
                Some((i, point)) => self.hole_at(i, point),
                None => self.message = Some("Click a flat face of a sheet-metal part.".into()),
            }
            return;
        }
        // Flange: a flange on the sheet-metal part's edge under the mouse
        if self.tools.tool == Tool::Flange {
            if self.readonly.is_some() {
                return;
            }
            match c.hit.and_then(|h| h.instance.map(|i| (i, h.point))) {
                Some((i, point)) => self.add_flange_at(i, point),
                None => self.message = Some("Click an edge of a sheet-metal part.".into()),
            }
            return;
        }
        // Interact: the component's onClick actions
        if self.tools.tool == Tool::Interact {
            if self.readonly.is_some() {
                return;
            }
            match c.hit.and_then(|h| h.instance) {
                Some(i) => {
                    match self.model.interact(i) {
                        Ok(true) => self.message = None,
                        Ok(false) => {
                            self.message = Some("This component has no onClick actions. You can add them in Component Attributes.".into())
                        }
                        Err(e) => self.message = Some(format!("Couldn't run the component's actions: {e}.")),
                    }
                    self.tools.model_changed();
                    // it stays selected, so its panels keep showing it
                    self.tools.instances = vec![i];
                    self.after_edit();
                }
                None => self.message = Some("Click a component.".into()),
            }
            return;
        }
        // Stamp and Drape: the object, then the ground
        if matches!(self.tools.tool, Tool::Stamp | Tool::Drape) {
            if self.readonly.is_some() {
                return;
            }
            let Some(inst) = c.hit.and_then(|h| h.instance) else {
                self.message = Some("Click the object, then the ground. Both have to be groups or components.".into());
                return;
            };
            match self.tools.solid_first.take() {
                None => {
                    self.tools.solid_first = Some(inst);
                    self.tools.instances = vec![inst];
                    self.message = None;
                }
                Some(object) => {
                    let drape = self.tools.tool == Tool::Drape;
                    match self.model.sandbox_onto(inst, object, drape, 1.0) {
                        Ok(()) => {
                            self.tools.model_changed();
                            self.message = Some(
                                if drape { "Draped the edges onto the ground." } else { "Flattened the ground under the object." }.into(),
                            );
                        }
                        Err(e) => {
                            self.tools.instances.clear();
                            self.message = Some(format!("Couldn't change the ground: {e}."));
                        }
                    }
                }
            }
            self.after_edit();
            return;
        }
        // Solid Tools: a solid group or component, then another; or a selection of several (`Tools::solid_click`)
        if self.tools.tool.solid().is_some() {
            if self.readonly.is_some() {
                return;
            }
            let Some(inst) = c.hit.and_then(|h| h.instance) else {
                self.message = Some("Click a group or component that's a solid.".into());
                return;
            };
            self.message = self.tools.solid_click(&mut self.model, inst);
            self.after_edit();
            return;
        }
        // Eraser near an edge or loose line: it goes (and the faces on it, or two faces in one plane become one), as in SketchUp
        if self.tools.tool == Tool::Eraser && self.readonly.is_none() {
            if let Some(e) = self.edge_at() {
                match self.model.erase_all(&[], &[e], &[]) {
                    Ok(0) => {}
                    Ok(_) => self.message = Some("Couldn't erase this edge because the faces beside it can't become one face.".into()),
                    Err(e) => self.message = Some(sentence(&e.to_string())),
                }
                self.tools.model_changed();
                self.after_edit();
                return;
            }
        }
        let result = match (&self.readonly, self.tools.tool) {
            // Select: Ctrl adds, Shift toggles, a triple-click takes everything joined (works on a read-only import too)
            (_, Tool::Select) => {
                let (face, instance) = (c.hit.and_then(|h| h.face), c.hit.and_then(|h| h.instance));
                let (add, toggle) = (self.modifiers.control_key(), self.modifiers.shift_key());
                self.tools.select(&self.model, face, instance, add, toggle, count >= 3);
                Ok(())
            }
            (Some(_), _) => Ok(()),
            (None, _) => self.tools.click(&mut self.model, &c),
        };
        if let Err(e) = result {
            self.message = Some(sentence(&e));
        }
        // text just placed: type its words now
        if let Some(i) = self.tools.edit_label.take() {
            self.edit_label(TextRef::Model(i));
        }
        if let Some(i) = self.tools.edit_screen_text.take() {
            self.edit_label(TextRef::Screen(i));
        }
        self.after_edit();
    }

    fn after_edit(&mut self) {
        // face indices change with an edit: the flagged faces are found again by identity
        if self.readonly.is_none() {
            self.flagged = flagged_faces(self.model.mesh(), &self.flagged_ids);
        }
        self.refresh();
        self.mouse_moved();
    }

    fn enter_typed(&mut self) {
        let text = std::mem::take(&mut self.typed);
        if self.readonly.is_some() {
            return;
        }
        self.message = self.tools.type_entry(&mut self.model, &text).err().map(|e| sentence(&e));
        self.after_edit();
    }

    fn set_tool(&mut self, tool: Tool) {
        if matches!(tool, Tool::Flange | Tool::SheetConvert | Tool::Fold | Tool::Hole) {
            self.sheet_open = true;
        }
        if tool == Tool::Stress {
            self.stress_open = true;
        }
        self.tools.set_tool(tool);
        self.typed.clear();
        self.message = None;
        self.refresh();
    }

    fn history(&mut self, undo: bool) {
        if self.readonly.is_some() {
            return;
        }
        // what is selected stays selected through undo and redo while it is still there
        let keep = self.tools.selected_ids(&self.model);
        let changed = if undo { self.model.undo() } else { self.model.redo() };
        if changed {
            // picks by instance or face number may mean other things now
            self.tools.model_changed();
            self.tools.reselect(&self.model, &keep);
            self.after_edit();
        }
    }

    /// The left button has moved far enough from where it went down to be a drag, not a click.
    fn dragged(&self) -> bool {
        let (dx, dy) = (self.cursor.0 - self.press_at.0, self.cursor.1 - self.press_at.1);
        dx * dx + dy * dy >= 16.0
    }

    /// Select tool drag: left to right takes what lies wholly in the box, right to left whatever it touches (SketchUp's
    /// window and crossing selection). Ctrl adds, Shift toggles, Ctrl+Shift takes out.
    fn box_select(&mut self) {
        let (w, h) = self.size();
        let owners = &self.owners[..self.owners.len().min(self.faded_from.saturating_sub(self.active_faces))];
        let d = boxsel::Display {
            mesh: &self.display,
            edges: &self.edges,
            active_faces: self.active_faces,
            active_vertices: self.active_vertices,
            owners,
            show_hidden: self.show_hidden,
        };
        let r = boxsel::Rect::new(self.press_at, self.cursor);
        let picked = boxsel::pick(&d, |p| self.camera.project(DVec3::from(p), w, h), r, boxsel::is_crossing(self.press_at, self.cursor));
        self.tools.select_box(&picked.faces, &picked.edges, &picked.instances, self.modifiers.control_key(), self.modifiers.shift_key());
        self.refresh();
    }

    /// Edit > Mirror across the red, green or blue plane (`axis` 0, 1, 2) through the middle of the selection, and the Mirror
    /// tool's arrow keys: the selection flipped, or copied across it.
    fn mirror_on_axis(&mut self, axis: usize, copy: bool) {
        if self.readonly.is_some() {
            return;
        }
        let Some(at) = self.model.selection_centre(&self.tools.selected, &self.tools.edges, &self.tools.instances) else {
            self.message = Some("Select what to mirror first.".into());
            return;
        };
        let mut normal = [0.0; 3];
        normal[axis] = 1.0;
        if let Err(e) = self.tools.mirror_selection(&mut self.model, at, normal, copy) {
            self.message = Some(e);
        }
        self.after_edit();
    }

    /// The Layers panel's buttons. What is switched off, deleted or moved changes what is shown and what can be picked.
    fn layer_action(&mut self, action: UiAction) {
        if self.readonly.is_some() {
            return;
        }
        let name = self.text_out.borrow().clone();
        let done = match action {
            UiAction::LayerAdd => self.model.add_layer(&name).map(|_| ()),
            UiAction::LayerRename(i) => self.model.rename_layer(i, &name),
            UiAction::LayerDelete(i) => self.model.delete_layer(i),
            UiAction::LayerVisible(i, on) => self.model.set_layer_visible(i, on),
            UiAction::LayerCurrent(i) => {
                self.model.set_current_layer(i);
                Ok(())
            }
            UiAction::LayerAssign(i) => self
                .model
                .assign_layer(&self.tools.selected, &self.tools.edges, &self.tools.instances, i)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            _ => Ok(()),
        };
        self.message = done.err().map(|e| format!("Couldn't change the layers: {e}."));
        self.tools.model_changed();
        self.after_edit();
    }

    /// The Scenes panel's buttons: the camera and style are the viewer's, the layers the model's.
    fn scene_action(&mut self, action: UiAction) {
        let camera = daedalus_core::scene::PageCamera {
            target: self.camera.target.into(),
            distance: self.camera.distance,
            yaw: self.camera.yaw,
            pitch: self.camera.pitch,
            ortho: self.camera.ortho,
        };
        let name = self.text_out.borrow().clone();
        let (style, back) = (self.style.faces.key(), self.style.back_edges);
        let done = match action {
            UiAction::SceneAdd => self.model.add_page(&name, camera, style, back).map(|i| self.scene_now = Some(i)),
            UiAction::SceneUpdate(i) => self.model.update_page(i, camera, style, back),
            UiAction::SceneRename(i) => self.model.rename_page(i, &name),
            UiAction::SceneDelete(i) => {
                self.scene_now = None;
                self.model.delete_page(i)
            }
            UiAction::SceneGo(i) => {
                if let Some(page) = self.model.show_page(i) {
                    self.remember_view();
                    let c = page.camera;
                    self.camera =
                        Camera { target: DVec3::from(c.target), distance: c.distance, yaw: c.yaw, pitch: c.pitch, ortho: c.ortho };
                    if let Some(f) = FaceStyle::from_key(&page.style) {
                        self.style.faces = f;
                    }
                    self.style.back_edges = page.back_edges;
                    self.scene_now = Some(i);
                }
                Ok(())
            }
            _ => Ok(()),
        };
        self.message = done.err().map(|e| format!("Couldn't change the scenes: {e}."));
        self.tools.model_changed();
        self.after_edit();
    }

    /// Hide on the selection (right-click, Edit > Hide, the toolbar, Shift+H), or, with `show`, Unhide on it.
    fn hide_selected(&mut self, show: bool) {
        if self.readonly.is_some() || !self.tools.has_selection() {
            return;
        }
        let done = if show {
            self.model.unhide(&self.tools.selected, &self.tools.edges, &self.tools.instances)
        } else {
            self.model.hide(&self.tools.selected, &self.tools.edges, &self.tools.instances)
        };
        match done {
            Ok(_) => {}
            Err(e) => self.message = Some(sentence(&e.to_string())),
        }
        self.tools.model_changed();
        self.after_edit();
    }

    fn erase_selected(&mut self) {
        if self.readonly.is_none() && self.tools.erase_section(&mut self.model) {
            self.refresh();
            return;
        }
        if self.readonly.is_some() || !self.tools.has_selection() {
            return;
        }
        match self.model.erase_all(&self.tools.selected, &self.tools.edges, &self.tools.instances) {
            Ok(0) => {}
            Ok(n) => {
                let edges = count(n, "edge", "edges");
                self.message = Some(format!(
                    "Couldn't erase {edges} because the faces beside {} can't become one face.",
                    if n == 1 { "it" } else { "them" }
                ))
            }
            Err(e) => self.message = Some(sentence(&e.to_string())),
        }
        self.tools.model_changed();
        self.after_edit();
    }

    fn highlight_changed(&self) -> bool {
        // cheap test: the faces the tools would light, against what was lit last (instances are rebuilt in refresh)
        let faces = self.tools.highlight();
        let shown: Vec<usize> = self.shown_highlight.iter().copied().filter(|&f| f < self.active_faces).collect();
        let inst = self.tools.highlight_instances();
        let shown_inst: Vec<usize> = {
            let mut v: Vec<usize> = self.shown_highlight.iter().filter_map(|&f| self.owner(f).1).collect();
            v.dedup();
            v
        };
        let mut want_inst = inst;
        want_inst.sort_unstable();
        want_inst.dedup();
        let mut shown_inst = shown_inst;
        shown_inst.sort_unstable();
        shown_inst.dedup();
        faces != shown || want_inst != shown_inst
    }

    /// Make Group / Make Component from the selection.
    fn make_group(&mut self, component: bool) {
        if self.readonly.is_some() || !self.tools.has_selection() {
            self.message = Some("Select the faces or groups to put in it first. To select a whole object, triple-click it.".into());
            return;
        }
        match self.model.make_group(&self.tools.selected, &self.tools.instances, component) {
            Ok(i) => {
                self.tools.model_changed();
                self.tools.instances = vec![i];
                let name = self
                    .model
                    .instances()
                    .get(i)
                    .and_then(|inst| self.model.definition(inst.def))
                    .map(|d| d.name.clone())
                    .unwrap_or_default();
                self.message = Some(format!("Made {name}. To edit what's inside, double-click it."));
            }
            Err(e) => self.message = Some(format!("Couldn't make the {}: {e}.", if component { "component" } else { "group" })),
        }
        self.after_edit();
    }

    /// Whether something selected is hidden (possible while hidden geometry is shown).
    fn selection_hidden(&self) -> bool {
        let mesh = self.model.mesh();
        self.tools.selected.iter().any(|&f| mesh.is_hidden(f))
            || self.tools.instances.iter().any(|&i| self.model.instances().get(i).is_some_and(|inst| inst.hidden))
            || self.tools.edges.iter().any(|&[a, b]| mesh.edge_hidden(a, b))
    }

    /// The one selected group or component, if exactly one is selected.
    fn one_instance(&self) -> Option<usize> {
        match self.tools.instances[..] {
            [i] if self.tools.selected.is_empty() => Some(i),
            _ => None,
        }
    }

    fn open_group(&mut self, i: usize) {
        match self.model.open(i) {
            Ok(()) => {
                self.tools.model_changed();
                self.message = None;
            }
            Err(e) => self.message = Some(format!("Couldn't open it: {e}.")),
        }
        self.after_edit();
    }

    fn close_group(&mut self) {
        if self.model.close() {
            self.tools.model_changed();
            self.message = None;
            self.after_edit();
        }
    }

    fn explode(&mut self) {
        let Some(i) = self.one_instance() else { return };
        match self.model.explode(i) {
            Ok(()) => self.message = Some("Exploded. What was inside is now loose.".into()),
            Err(e) => self.message = Some(format!("Couldn't explode it: {e}.")),
        }
        self.tools.model_changed();
        self.after_edit();
    }

    fn make_unique(&mut self) {
        let Some(i) = self.one_instance() else { return };
        match self.model.make_unique(i) {
            Ok(()) => self.message = Some("This copy is now a component of its own.".into()),
            Err(e) => self.message = Some(sentence(&e.to_string())),
        }
        self.refresh();
    }

    /// Reports solid problems on stdout and marks the offending faces red.
    fn inspect(&mut self) {
        // the geometry being edited (faces of groups have numbers of their own)
        let active = self.display_active();
        // imports (STL is 32-bit) are rougher than the model's own tolerance: ten times it
        let report = inspect::inspect(&active, active.tolerance() * 10.0);
        println!("--- solid inspector ---\n{}", report.summary());
        self.message = Some(if report.is_solid() {
            "This is a valid solid.".into()
        } else {
            "This isn't a valid solid. Problem faces are red. To see the details, start Daedalus from a terminal.".into()
        });
        self.flagged = report.flagged_faces();
        self.flagged_ids = self.flagged.iter().map(|&f| active.face_id(f)).collect();
        self.refresh();
    }

    /// Repairs the model. A repaired import that is manifold becomes editable.
    fn repair(&mut self) {
        let (fixed, summary) = inspect::repair_solid(&self.display_active());
        if !summary.changed_anything() {
            self.message = Some("There's nothing here that Repair Solid can fix.".into());
            return;
        }
        println!("repair: {summary:?}");
        match HalfEdgeMesh::from_mesh(&fixed) {
            Ok(h) if self.readonly.is_none() => {
                self.model.set_mesh(h);
                self.message = Some("Repaired the model. To go back, use Undo.".into());
            }
            Ok(h) => {
                self.model = Model::from_mesh(h);
                self.readonly = None;
                self.message = Some("Repaired the model. You can edit it now.".into());
            }
            Err(e) => {
                self.readonly = Some(fixed);
                self.message = Some(format!("Couldn't repair everything, so the model is still read-only: {e}."));
            }
        }
        // the repaired model replaces the document: a change to save
        self.doc += 1;
        self.tools.model_changed();
        self.flagged.clear();
        self.flagged_ids.clear();
        self.refresh();
    }

    /// 3D Print: checks the model as it prints (what is shown, every group and component in place).
    fn check_print(&mut self) {
        self.print.check(self.document().flatten(), (self.doc, self.model.state()));
    }

    /// 3D Print's Open in OrcaSlicer: the model as 3MF, in millimetres, written into Daedalus's cache folder (named after the
    /// document) and opened there.
    fn open_in_slicer(&mut self) {
        let Some(slicer) = self.print.slicer().cloned() else { return };
        let folder = crate::slicer::folder();
        let stem =
            self.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Untitled".into());
        let file = folder.join(format!("{stem}.3mf"));
        let opts = daedalus_io::threemf::WriteOptions { units: daedalus_core::units::Units::Millimetres, name: short(&file) };
        let opened = daedalus_io::threemf::write(&self.document(), &opts)
            .map_err(|e| e.to_string())
            .and_then(|bytes| std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, bytes)).map_err(|e| io_reason(&e)))
            .and_then(|()| slicer.open(&file));
        self.message = Some(match opened {
            Ok(()) => format!("Opening {} in OrcaSlicer…", short(&file)),
            Err(e) => format!("Couldn't open {} in OrcaSlicer: {e}.", short(&file)),
        });
    }

    /// The geometry being edited, without the groups and what lies outside.
    fn display_active(&self) -> Mesh {
        match &self.readonly {
            Some(m) => m.clone(),
            None => self.model.mesh().to_mesh(),
        }
    }

    fn merge_coplanar(&mut self) {
        if self.readonly.is_some() {
            self.message = Some("This model is read-only. To edit it, use Tools > Repair Solid.".into());
            return;
        }
        match self.model.merge_coplanar() {
            Ok(0) => self.message = Some("There are no coplanar faces to merge.".into()),
            Ok(n) => {
                self.message = Some(format!("Merged coplanar faces. The model has {}.", count(n, "fewer face", "fewer faces")));
                self.tools.model_changed();
                self.refresh();
            }
            Err(e) => self.message = Some(format!("Couldn't merge the faces: {e}.")),
        }
    }

    /// Keeps the current view for Camera > Previous (not when it is the one kept last).
    fn remember_view(&mut self) {
        if self.views.last() != Some(&self.camera) {
            if self.views.len() >= VIEW_HISTORY {
                self.views.remove(0);
            }
            self.views.push(self.camera);
        }
        self.view_saved_at = std::time::Instant::now();
    }

    /// A standard view (Top, Front, Iso, ...): the previous one can be gone back to.
    fn view(&mut self, f: fn(&mut Camera)) {
        self.remember_view();
        f(&mut self.camera);
    }

    fn previous_view(&mut self) {
        match self.views.pop() {
            Some(c) => self.camera = c,
            None => self.message = Some("There's no earlier view.".into()),
        }
        self.window.request_redraw();
    }

    fn zoom_extents(&mut self) {
        self.remember_view();
        if let Some((lo, hi)) = self.display.bounds() {
            self.camera.zoom_extents(DVec3::from(lo), DVec3::from(hi));
        }
        self.window.request_redraw();
    }

    /// Whether the window is maximized. The window's own state is not enough: Hyprland reports a
    /// floating window as maximized (seen on 0.57, 2026-11-06), so it must also fill its screen.
    fn maximized(&self) -> bool {
        let size = self.window.outer_size();
        let screen = self.window.current_monitor().map(|m| m.size());
        self.window.is_maximized() && screen.is_none_or(|m| frame::fills(size.width, size.height, m.width, m.height))
    }

    /// The window edge under the pointer, when the window draws its own frame and is not maximized.
    fn resize_edge(&self) -> Option<winit::window::ResizeDirection> {
        if !frame::OWN_FRAME || self.maximized() || self.window.fullscreen().is_some() || !self.pointer_in {
            return None;
        }
        let size = self.window.inner_size();
        frame::edge(self.cursor, (size.width, size.height), self.window.scale_factor())
    }

    fn apply(&mut self, action: UiAction) {
        match action {
            UiAction::Tool(t) => self.set_tool(t),
            UiAction::ZoomExtents => self.zoom_extents(),
            UiAction::Top => self.view(Camera::top),
            UiAction::Iso => self.view(Camera::iso),
            UiAction::Front => self.view(Camera::front),
            UiAction::Back => self.view(Camera::back),
            UiAction::Right => self.view(Camera::right_side),
            UiAction::Left => self.view(Camera::left_side),
            UiAction::Previous => self.previous_view(),
            UiAction::FaceStyle(f) => {
                self.style.faces = f;
                settings::save("style", f.key());
            }
            UiAction::PaintColor(c) => self.tools.paint_color = c.map(daedalus_core::Paint::from),
            UiAction::PaintTexture(i) => self.tools.paint_color = Some(self.texture_paint(i)),
            UiAction::PickTexture => self.choose(Purpose::Texture, ""),
            UiAction::TextureSize(w, h) => {
                let t = self.tools.selected.first().and_then(|&f| self.model.mesh().to_mesh().color_of(f)).and_then(|p| p.texture);
                if let Some(t) = t {
                    if let Err(e) = self.model.set_texture_size(t as usize, [w, h]) {
                        self.message = Some(format!("Couldn't change the texture size: {e}."));
                    }
                    self.after_edit();
                }
            }
            UiAction::SectionPlanes => {
                self.tools.show_section_planes = !self.tools.show_section_planes;
                settings::save("section-planes", if self.tools.show_section_planes { "on" } else { "off" });
            }
            UiAction::SectionCuts => {
                self.show_section_cuts = !self.show_section_cuts;
                settings::save("section-cuts", if self.show_section_cuts { "on" } else { "off" });
                self.refresh();
            }
            UiAction::SectionFill => {
                self.section_fill = !self.section_fill;
                settings::save("section-fill", if self.section_fill { "on" } else { "off" });
                self.refresh();
            }
            UiAction::FillColor(c) => {
                self.fill_color = c;
                settings::save("section-fill-color", &settings::color_text(c));
                self.refresh();
            }
            UiAction::ActiveSection(i) => {
                self.model.edit_sections(|s| daedalus_core::scene::activate_section(s, i));
                self.refresh();
            }
            UiAction::ActiveCut => {
                self.tools.toggle_cut(&mut self.model);
                self.refresh();
            }
            UiAction::ReverseSection => {
                self.tools.reverse_section(&mut self.model);
                self.refresh();
            }
            UiAction::AlignView => {
                if let Some(s) = self.tools.selected_section(&self.model).map(|i| self.model.sections()[i]) {
                    self.remember_view();
                    self.camera.square_to(DVec3::from(s.point), DVec3::from(s.normal));
                }
            }
            UiAction::GroupFromSlice => {
                if let Some(i) = self.tools.selected_section(&self.model) {
                    match self.model.group_from_slice(i) {
                        Ok(g) => {
                            self.after_edit();
                            self.tools.instances = vec![g];
                        }
                        Err(_) => self.message = Some("The section plane doesn't cut anything here.".into()),
                    }
                    self.refresh();
                }
            }
            UiAction::DeleteDimensions => self.model.edit_notes(|n| n.dims.clear()),
            UiAction::MakeGroup => self.make_group(false),
            UiAction::Erase => self.erase_selected(),
            UiAction::Hide => self.hide_selected(false),
            UiAction::MirrorAxis(axis, copy) => self.mirror_on_axis(axis, copy),
            UiAction::MirrorPick(copy) => {
                if self.readonly.is_none() && self.tools.has_selection() {
                    self.mirror_pick = Some(copy);
                    self.message = Some("Click the face to mirror across. Press Esc to cancel.".into());
                }
            }
            UiAction::UnhideSelected => self.hide_selected(true),
            UiAction::UnhideAll => {
                if self.readonly.is_none() && self.model.unhide_all() {
                    self.tools.model_changed();
                    self.after_edit();
                }
            }
            UiAction::HiddenGeometry => {
                self.show_hidden = !self.show_hidden;
                self.refresh();
            }
            UiAction::ColorByLayer => {
                self.color_by_layer = !self.color_by_layer;
                self.refresh();
            }
            UiAction::FromContours => {
                if self.readonly.is_some() {
                    return;
                }
                let edges = self.tools.edges.clone();
                match self.model.sandbox_from_contours(&edges) {
                    Ok(i) => {
                        self.tools.model_changed();
                        self.tools.instances = vec![i];
                        self.message = Some("Made the ground as a group. To shape it, double-click it and use Smoove.".into());
                    }
                    Err(e) => self.message = Some(format!("Couldn't make the ground: {e}.")),
                }
                self.after_edit();
            }
            UiAction::AddDetail => {
                if self.readonly.is_some() || self.tools.selected.is_empty() {
                    self.message = Some("Double-click the ground and select some of its faces first.".into());
                    return;
                }
                let faces = self.tools.selected.clone();
                if let Err(e) = self.model.add_detail(&faces) {
                    self.message = Some(format!("Couldn't add detail: {e}."));
                }
                self.tools.model_changed();
                self.after_edit();
            }
            UiAction::Outliner => {
                self.outliner_open = !self.outliner_open;
                self.window.request_redraw();
            }
            UiAction::OutlinerPick(i) => self.outliner_pick(i),
            UiAction::Layers => {
                self.layers_open = !self.layers_open;
                self.window.request_redraw();
            }
            UiAction::Scenes => {
                self.scenes_open = !self.scenes_open;
                self.window.request_redraw();
            }
            UiAction::LayerAdd
            | UiAction::LayerRename(_)
            | UiAction::LayerDelete(_)
            | UiAction::LayerVisible(..)
            | UiAction::LayerCurrent(_)
            | UiAction::LayerAssign(_) => self.layer_action(action),
            UiAction::LayerColor(i, rgb) => {
                // only what is drawn changes: the selection stays
                if self.readonly.is_none() {
                    self.message = self.model.set_layer_color(i, rgb).err().map(|e| format!("Couldn't change the layers: {e}."));
                    self.refresh();
                }
            }
            UiAction::SceneAdd | UiAction::SceneGo(_) | UiAction::SceneUpdate(_) | UiAction::SceneRename(_) | UiAction::SceneDelete(_) => {
                self.scene_action(action)
            }
            UiAction::ComponentAttributes => {
                self.attributes_open = !self.attributes_open;
                self.window.request_redraw();
            }
            UiAction::ComponentOptions => {
                self.options_open = !self.options_open;
                self.window.request_redraw();
            }
            UiAction::EntityInfo => {
                self.info_open = !self.info_open;
                self.window.request_redraw();
            }
            UiAction::CurveSegments(n) => self.reshape_curve(Some(n), None),
            UiAction::CurveRadius(r) => self.reshape_curve(None, Some(r)),
            UiAction::GlueCut(glue, cut) => {
                if let Some(def) = self.one_instance().and_then(|i| self.model.instances().get(i)).map(|i| i.def) {
                    if let Err(e) = self.model.set_glue_cut(def, glue, cut) {
                        self.message = Some(format!("Couldn't change the component: {e}."));
                    }
                    self.after_edit();
                }
            }
            UiAction::GroupColor(rgb) => self.paint_group(|m, i| m.set_instance_color(i, rgb)),
            UiAction::GroupPaintOff => self.paint_group(|m, i| m.set_instance_paint(i, None)),
            UiAction::GroupTexture(t) => {
                let paint = self.texture_paint(t);
                self.paint_group(|m, i| m.set_instance_paint(i, Some(paint)))
            }
            UiAction::MakeComponent => self.make_group(true),
            UiAction::EditGroup => {
                if let Some(i) = self.one_instance() {
                    self.open_group(i);
                }
            }
            UiAction::CloseGroup => self.close_group(),
            UiAction::Explode => self.explode(),
            UiAction::MakeUnique => self.make_unique(),
            UiAction::BackEdges => {
                self.style.back_edges = !self.style.back_edges;
                settings::save("back_edges", if self.style.back_edges { "on" } else { "off" });
            }
            UiAction::SelectAll => {
                self.tools.select_all(&self.model, self.show_hidden);
                self.refresh();
            }
            UiAction::DeleteGuides => self.model.edit_notes(|n| n.guides.clear()),
            UiAction::ResetAxes => {
                self.model.edit_notes(|n| n.axes = daedalus_core::scene::Axes::default());
                self.refresh();
            }
            UiAction::ToggleOrtho => self.camera.ortho = !self.camera.ortho,
            UiAction::Undo => self.history(true),
            UiAction::Redo => self.history(false),
            UiAction::Inspect => self.inspect(),
            UiAction::Repair => self.repair(),
            UiAction::MergeCoplanar => self.merge_coplanar(),
            UiAction::ImportUp(up) => {
                self.import_up = up;
                settings::save(
                    "import-up",
                    match up {
                        daedalus_io::UpAxis::Y => "y",
                        daedalus_io::UpAxis::Z => "z",
                        daedalus_io::UpAxis::File => "file",
                    },
                );
            }
            UiAction::ToolbarLeft(left) => {
                self.toolbar_left = left;
                settings::save("toolbar", if left { "left" } else { "top" });
            }
            UiAction::Units(u) => {
                self.tools.units = u;
                settings::save_units(u);
                self.message = Some(format!("Lengths are now in {}.", u.name().to_lowercase()));
            }
            UiAction::New => self.begin(Pending::New),
            UiAction::Open => self.begin(Pending::Open),
            UiAction::Save => self.save(None),
            UiAction::SaveAs => self.save_as(None),
            UiAction::Import => self.begin(Pending::Import),
            UiAction::MoveWindow => {
                let _ = self.window.drag_window();
            }
            UiAction::ToggleMaximize => self.window.set_maximized(!self.maximized()),
            UiAction::Minimize => self.window.set_minimized(true),
            UiAction::Close => self.begin(Pending::Quit),
            UiAction::Export => {
                let stem =
                    self.path.as_ref().and_then(|p| p.file_stem()).map(|n| format!("{}.stl", n.to_string_lossy())).unwrap_or_default();
                self.choose(Purpose::Export, &stem);
            }
            UiAction::ExportStep => {
                // a name of its own: the model may be saved as STEP under its own name already
                let stem = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .map(|n| format!("{} fabrication.step", n.to_string_lossy()))
                    .unwrap_or_else(|| "fabrication.step".into());
                self.choose(Purpose::Step, &stem);
            }
            UiAction::ExportPartStep => match self.sheet_part() {
                Some((_, def, _)) => {
                    let name = self.model.definition(def).map(|d| d.name.replace('#', " ")).unwrap_or_default();
                    self.choose(Purpose::PartStep, &format!("{name}.step"));
                }
                None => self.message = Some("Select a sheet-metal part first.".into()),
            },
            UiAction::ExportFlatDxf(inches) => match self.sheet_part() {
                Some((_, def, _)) => {
                    self.dxf_inches = inches;
                    let name = self.model.definition(def).map(|d| d.name.replace('#', " ")).unwrap_or_default();
                    self.choose(Purpose::FlatDxf, &format!("{name} flat.dxf"));
                }
                None => self.message = Some("Select a sheet-metal part first.".into()),
            },
            UiAction::SheetMetal => {
                self.sheet_open = !self.sheet_open;
                self.window.request_redraw();
            }
            UiAction::StressPanel => {
                self.stress_open = !self.stress_open;
                if !self.stress_open {
                    // shut: the part is drawn as it is again
                    if let Some(s) = &mut self.stress {
                        s.show = false;
                    }
                    if self.tools.tool == Tool::Stress {
                        self.set_tool(Tool::Select);
                    }
                }
                self.refresh();
            }
            UiAction::StressPick(hold) => {
                if let Some(s) = &mut self.stress {
                    s.hold = hold;
                }
                if self.tools.tool != Tool::Stress {
                    self.set_tool(Tool::Stress);
                }
            }
            UiAction::StressClear(supports) => {
                if let Some(s) = &mut self.stress {
                    s.clear(supports);
                }
                self.refresh();
            }
            UiAction::StressSet(set) => {
                if let Some(s) = &mut self.stress {
                    s.set_settings(set);
                }
            }
            UiAction::StressCase(i) => {
                if let Some(s) = &mut self.stress {
                    s.select_case(i);
                }
                self.refresh();
            }
            UiAction::StressAddCase => {
                if let Some(s) = &mut self.stress {
                    s.add_case();
                    self.message = Some("Added a load case. Click the faces it pushes on, set the force, and click Run.".into());
                    s.hold = false;
                }
                self.refresh();
            }
            UiAction::StressRemoveCase => {
                if let Some(s) = &mut self.stress {
                    s.remove_case();
                }
                self.refresh();
            }
            UiAction::StressRun | UiAction::StressCalculix => {
                let state = self.model.state();
                let calculix = action == UiAction::StressCalculix;
                if let Some(s) = &mut self.stress {
                    if s.state != state {
                        self.message = Some("The model has changed. Click the part again before you run the test.".into());
                    } else {
                        let started = if calculix { s.run_calculix(state) } else { s.run(state) };
                        self.message = Some(match started {
                            Ok(()) if calculix => "Running the test in CalculiX…".into(),
                            Ok(()) => "Running the test…".into(),
                            Err(e) => format!("Couldn't run the test: {e}."),
                        });
                    }
                }
                self.window.request_redraw();
            }
            UiAction::StressExportCalculix => {
                if let Some(s) = &self.stress {
                    let name = format!("{} CalculiX.inp", s.name().replace('#', " "));
                    self.choose(Purpose::CalculixDeck, &name);
                }
            }
            UiAction::StressShow(show, exaggerate) => {
                if let Some(s) = &mut self.stress {
                    s.show = show;
                    s.exaggerate = exaggerate;
                }
                self.refresh();
            }
            UiAction::StressNew => {
                if !self.stress.as_ref().is_some_and(|s| s.running()) {
                    self.stress = None;
                    self.set_tool(Tool::Stress);
                    self.message = Some("Click the solid group or component to test.".into());
                    self.refresh();
                }
            }
            UiAction::PrintPanel => {
                self.print_open = !self.print_open;
                if self.print_open {
                    self.print.find_slicer();
                    self.check_print();
                }
                self.refresh();
            }
            UiAction::PrintSet(s) => {
                self.print.set(s);
                self.refresh();
            }
            UiAction::PrintCheck => {
                self.check_print();
                self.refresh();
            }
            UiAction::OpenInSlicer => self.open_in_slicer(),
            UiAction::SheetTab(t) => self.sheet_tab = t,
            UiAction::ConvertSheet(t, k, r, preset) => self.convert_sheet(t, k, r, preset),
            UiAction::ConvertReset => {
                self.tools.sheet.convert = None;
                self.message = Some("Click the face that stays in place.".into());
            }
            UiAction::MakeSheetPart(t, k, r, preset) => self.make_sheet_part(t, k, r, preset),
            UiAction::SheetRule(t, k, r, preset) => {
                let name = self.material_name(preset, t);
                self.change_part("change the material", |p| {
                    let rule = daedalus_sheet::sheet::RuleValues { thickness: t, k_factor: k, bend_radius: r, ..p.rule };
                    p.set_rule(&name, rule)
                });
            }
            UiAction::SheetRelief(shape, corner, width, depth) => self.change_part("change the reliefs", |p| {
                let rule = daedalus_sheet::sheet::RuleValues {
                    corner_relief_shape: RELIEFS[shape.min(3)],
                    corner_relief: corner,
                    relief_width: width,
                    relief_depth: depth,
                    ..p.rule
                };
                let material = p.material.clone();
                p.set_rule(&material, rule)
            }),
            UiAction::SheetFlat(flat) => self.change_part("switch between bent and flat", |p| {
                p.shown_flat = flat;
                Ok(())
            }),
            UiAction::SheetFlange(i, h, a, pos, down) => {
                let position = daedalus_sheet::part::FlangePosition::ALL[pos.min(2)];
                self.change_part("change the flange", |p| p.set_flange(i, h, a, position, down));
            }
            UiAction::SheetRemoveFlange(i) => self.change_part("remove it", |p| p.remove_flange(i)),
            UiAction::FlangeDefaults(h, a, pos, down, hem) => self.flange_defaults = (h, a, pos, down, hem),
            UiAction::SheetFold(i, step, a, pos, down) => {
                let position = daedalus_sheet::part::FoldPosition::ALL[pos.min(1)];
                self.change_part("change the fold", |p| p.set_fold(i, step, a, position, down));
            }
            UiAction::FoldDefaults(jog, a, step, pos, down) => self.fold_defaults = (jog, a, step, pos, down),
            UiAction::SheetHole(i, at, round, size) => self.change_part("change the hole", |p| p.set_hole(i, at, round, size)),
            UiAction::HoleDefaults(round, size) => self.hole_defaults = (round, size),
            UiAction::SheetPath(i, legs) => self.change_part("change the path flange", |p| p.set_path(i, legs.get())),
            UiAction::PathDefaults(on, legs) => self.path_defaults = (on, legs.get().to_vec()),
            UiAction::ImportBendTable => self.choose(Purpose::BendTable, ""),
        }
        self.window.request_redraw();
    }

    fn key(&mut self, key: &Key) {
        let ctrl = self.modifiers.control_key();
        if self.context_at.is_some() {
            // the right-click menu takes Esc (it closes); other keys close it and go on as usual
            self.context_at = None;
            self.window.request_redraw();
            if *key == Key::Named(NamedKey::Escape) {
                return;
            }
        }
        if let Some(command) = key_command(key, self.tools.tool, self.modifiers.shift_key(), ctrl) {
            match command {
                KeyCommand::Hide => self.hide_selected(false),
                KeyCommand::Mirror { axis, copy } => self.mirror_on_axis(axis, copy),
            }
            self.window.request_redraw();
            return;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                if !self.typed.is_empty() {
                    self.typed.clear();
                } else if self.tools.holds_text() {
                    // the text being moved goes back (the rest of a drag that held it does nothing)
                    self.tools.cancel();
                } else if self.tools.tool == Tool::Select && !self.tools.has_selection() && self.model.open_depth() > 0 {
                    // nothing left to cancel: Esc closes the open group
                    self.close_group();
                } else if self.mirror_pick.take().is_some() {
                    self.message = None;
                } else {
                    self.tools.cancel();
                    self.message = None;
                }
                self.refresh();
            }
            Key::Named(NamedKey::Enter) if !self.typed.is_empty() => self.enter_typed(),
            // Backspace takes back a typed character; with nothing typed it erases the selection, as Delete does (a Mac's,
            // and an iPad's, "delete" key is Backspace)
            Key::Named(NamedKey::Backspace) if !self.typed.is_empty() => {
                self.typed.pop();
            }
            Key::Named(NamedKey::Backspace) => self.erase_selected(),
            Key::Named(NamedKey::Delete) => self.erase_selected(),
            // while a value is being typed, a space belongs to it (4' 6 1/2")
            Key::Named(NamedKey::Space) if !self.typed.is_empty() => self.typed.push(' '),
            Key::Named(NamedKey::Space) => self.set_tool(Tool::Select),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("n") => self.begin(Pending::New),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("o") => self.begin(Pending::Open),
            Key::Character(c) if ctrl && self.modifiers.shift_key() && c.eq_ignore_ascii_case("s") => self.save_as(None),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("s") => self.save(None),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("z") => self.history(true),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("y") => self.history(false),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("a") => self.apply(UiAction::SelectAll),
            // Walk: the arrow keys step and turn
            Key::Named(NamedKey::ArrowUp) if self.tools.tool == Tool::Walk => self.camera.walk(0.3),
            Key::Named(NamedKey::ArrowDown) if self.tools.tool == Tool::Walk => self.camera.walk(-0.3),
            Key::Named(NamedKey::ArrowLeft) if self.tools.tool == Tool::Walk => self.camera.look_around(40.0, 0.0),
            Key::Named(NamedKey::ArrowRight) if self.tools.tool == Tool::Walk => self.camera.look_around(-40.0, 0.0),
            Key::Character(_) if ctrl => {}
            Key::Character(c) if self.modifiers.shift_key() && c.eq_ignore_ascii_case("z") => self.zoom_extents(),
            // an array right after a Move copy: x5, 5x, *5 or /5
            Key::Character(c)
                if (self.tools.can_array() || !self.typed.is_empty()) && (c == "*" || c == "/" || c.eq_ignore_ascii_case("x")) =>
            {
                self.typed.push_str(c)
            }
            Key::Character(c) if c.eq_ignore_ascii_case("g") && self.typed.is_empty() => self.make_group(true),
            // Digits go to the Measurements box without clicking it, as in SketchUp.
            Key::Character(c) if c.chars().all(|ch| ch.is_ascii_digit() || ".,;-".contains(ch)) => {
                self.typed.push_str(c);
            }
            // once a value is being typed, units and fractions go to it too, not to the tool shortcuts (as in SketchUp)
            Key::Character(c) if !self.typed.is_empty() && continues_a_value(c) => self.typed.push_str(c),
            Key::Character(c) if c.eq_ignore_ascii_case("i") => self.inspect(),
            Key::Character(c) => {
                if let Some(t) = Tool::from_key(c) {
                    if self.readonly.is_some() && t.edits() {
                        self.message = Some("This model is read-only. To edit it, use Tools > Repair Solid.".into());
                    } else {
                        self.set_tool(t);
                    }
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    /// Drawing axes: solid on the positive side, faded on the negative side.
    fn axes(&self) -> Vec<LineVertex> {
        let reach = self.camera.distance * 40.0;
        let mut out = Vec::new();
        let axes = self.model.notes().axes;
        for (i, color) in AXIS_COLORS.iter().take(3).enumerate() {
            let faded = [color[0] * 0.4 + 0.55, color[1] * 0.4 + 0.55, color[2] * 0.4 + 0.55, 1.0];
            for (sign, color) in [(1.0, *color), (-1.0, faded)] {
                let end = DVec3::from(axes.origin) + DVec3::from(axes.dirs[i]) * reach * sign;
                out.push(LineVertex::at(axes.origin, color));
                out.push(LineVertex::at(end, color));
            }
        }
        out.extend_from_slice(&self.cut_lines);
        // text leaders, from the point to the words (where the mouse has them while they are moved)
        let held = self.tools.held_text_at(self.pointer());
        for (i, l) in self.model.notes().labels.iter().enumerate() {
            let at = match held {
                Some((j, TextAt::Model(at))) if j == i => at,
                _ => l.at,
            };
            if l.point != at {
                out.push(LineVertex::at(l.point, [0.15, 0.15, 0.18, 1.0]));
                out.push(LineVertex::at(at, [0.15, 0.15, 0.18, 1.0]));
            }
        }
        // dimensions, in dark grey
        for (a, b, color) in self.tools.dim_lines(&self.model, [0.15, 0.15, 0.18, 1.0]) {
            out.push(LineVertex::at(a, color));
            out.push(LineVertex::at(b, color));
        }
        // guides: lines reach as far as the axes; points are small crosses
        let guides = self.model.notes().guides.iter().copied().chain(self.tools.guide_preview());
        let cross = self.camera.distance * 0.008;
        for g in guides {
            let mut seg = |a: DVec3, b: DVec3| {
                out.push(LineVertex::at(a, GUIDE_COLOR));
                out.push(LineVertex::at(b, GUIDE_COLOR));
            };
            match g {
                Guide::Line(p, d) => {
                    let (p, d) = (DVec3::from(p), DVec3::from(d));
                    // dashed: pieces along the line
                    let n = 400;
                    let step = 2.0 * reach / n as f64;
                    for i in (0..n).step_by(2) {
                        let a = p + d * (-reach + step * i as f64);
                        seg(a, a + d * step);
                    }
                }
                Guide::Point(p) => {
                    let p = DVec3::from(p);
                    for axis in [DVec3::X, DVec3::Y, DVec3::Z] {
                        seg(p - axis * cross, p + axis * cross);
                    }
                }
            }
        }
        out
    }

    fn overlay(&self) -> Vec<LineVertex> {
        let planes =
            if self.readonly.is_none() { self.tools.section_outline(&self.model, self.camera.distance * SECTION_SIZE) } else { Vec::new() };
        self.tools
            .preview_lines()
            .into_iter()
            .chain(planes)
            .flat_map(|(a, b, color)| [LineVertex::at(a, color), LineVertex::at(b, color)])
            .collect()
    }

    fn render(&mut self) {
        // the stress test's solver (or an export for CalculiX) runs on its own thread: what it leaves is taken here, and the
        // window redraws while it works
        let mut stress_done = None;
        if let Some(s) = &mut self.stress {
            stress_done = s.poll();
            if stress_done.is_none() && s.running() {
                self.window.request_redraw();
            }
        }
        if let Some(said) = stress_done {
            self.message = Some(said);
            self.refresh();
        }
        let ctx = self.egui_ctx.clone();
        let (w, h) = self.size();
        let ppp = ctx.pixels_per_point();
        let marker = match self.tools.tool {
            Tool::Line
            | Tool::Rectangle
            | Tool::RotatedRectangle
            | Tool::Circle
            | Tool::Polygon
            | Tool::Pie
            | Tool::Arc
            | Tool::TwoPointArc
            | Tool::ThreePointArc
            | Tool::Freehand
            | Tool::Move
            | Tool::Rotate
            | Tool::TapeMeasure
            | Tool::Protractor
            | Tool::Text
            | Tool::Axes
                if !self.over_ui && !self.tools.holds_text() =>
            {
                self.last_cursor
                    .and_then(|c| self.tools.marker(&c))
                    .and_then(|(p, snap)| self.camera.project(DVec3::from(p), w, h).map(|(x, y)| (egui::pos2(x / ppp, y / ppp), snap)))
            }
            _ => None,
        };
        let (label, current) = self.tools.measurement();
        let info = if self.info_open { self.info() } else { None };
        let outline = if self.outliner_open { self.outline_rows() } else { Vec::new() };
        let dc = if self.attributes_open || self.options_open { self.dc_view() } else { None };
        let sheet = if self.sheet_open || self.context_at.is_some() { self.sheet_view() } else { None };
        let face_for_part = self.readonly.is_none() && self.tools.selected.len() == 1 && self.tools.instances.is_empty();
        // text being moved is drawn where the mouse has it, and lit as what Move would take is
        let (held, lit) = (self.tools.held_text_at(self.pointer()), self.tools.lit_text());
        let view = UiView {
            tool: self.tools.tool,
            units: self.tools.units,
            toolbar_left: self.toolbar_left,
            import_up: self.import_up,
            editable: self.readonly.is_none(),
            ortho: self.camera.ortho,
            can_undo: self.model.can_undo(),
            can_redo: self.model.can_redo(),
            status: self.tools.status(),
            // why the push being dragged cannot be made there comes first: it is about where the mouse is now
            message: self.tools.refusal().or(self.message.as_deref()),
            measure_label: label,
            measure_value: if self.typed.is_empty() { &current } else { &self.typed },
            typing: !self.typed.is_empty(),
            marker,
            style: self.style,
            paint_color: self.tools.paint_color.filter(|p| p.texture.is_none()).map(|p| p.rgb),
            paint_texture: self.tools.paint_color.and_then(|p| p.texture).map(|t| t as usize),
            textures: self.model.textures().iter().map(|t| t.name.clone()).collect(),
            section: self.tools.selected_section(&self.model).map(|i| self.model.sections()[i].active),
            sections: self.model.sections().iter().map(|s| s.active).collect(),
            show_section_planes: self.tools.show_section_planes,
            show_section_cuts: self.show_section_cuts,
            section_fill: self.section_fill,
            fill_color: self.fill_color,
            has_selection: self.tools.has_selection(),
            selection_hidden: self.show_hidden && self.selection_hidden(),
            has_hidden: self.model.has_hidden(),
            show_hidden: self.show_hidden,
            info_open: self.info_open,
            info,
            outliner_open: self.outliner_open,
            outline,
            layers_open: self.layers_open,
            layers: self.model.layers().iter().map(|l| (l.name.clone(), l.visible, l.color)).collect(),
            current_layer: self.model.current_layer() as usize,
            color_by_layer: self.color_by_layer,
            scenes_open: self.scenes_open,
            scenes: self.model.pages().iter().map(|p| p.name.clone()).collect(),
            scene_now: self.scene_now.filter(|&i| i < self.model.pages().len()),
            text_out: &self.text_out,
            attributes_open: self.attributes_open,
            options_open: self.options_open,
            dc,
            dc_out: &self.dc_out,
            sheet_open: self.sheet_open,
            sheet_tab: self.sheet_tab,
            sheet,
            face_for_part,
            flange_defaults: self.flange_defaults,
            fold_defaults: self.fold_defaults,
            fold_first: self.tools.sheet.fold_first.is_some(),
            hole_defaults: self.hole_defaults,
            path_defaults: self.path_defaults.clone(),
            materials: self.materials(),
            table_rows: self.bend_table.len(),
            table_note: self.bend_table_note.clone(),
            stress_open: self.stress_open,
            stress: self.stress.as_ref().map(|s| s.view(&self.model)),
            print_open: self.print_open,
            print: self.print_open.then(|| self.print.view((self.doc, self.model.state()))),
            converting: self.tools.sheet.convert.as_ref().and_then(|(i, fixed, bends)| {
                let def = self.model.instances().get(*i)?.def;
                Some((self.model.definition(def)?.name.clone(), fixed.is_some(), bends.len()))
            }),
            one_instance: self
                .one_instance()
                .and_then(|i| self.model.instances().get(i))
                .and_then(|inst| self.model.definition(inst.def))
                .map(|d| d.component),
            editing: (self.model.open_depth() > 0).then(|| self.model.open_names().join(" › ")),
            labels: self
                .tools
                .dim_labels(&self.model)
                .into_iter()
                .filter_map(|(p, t)| self.camera.project(DVec3::from(p), w, h).map(|(x, y)| (egui::pos2(x / ppp, y / ppp), t)))
                .collect(),
            texts: self
                .model
                .notes()
                .labels
                .iter()
                .enumerate()
                .filter(|(i, _)| self.label_edit.as_ref().is_none_or(|e| e.0 != TextRef::Model(*i)))
                .filter_map(|(i, l)| {
                    let at = match held {
                        Some((j, TextAt::Model(at))) if j == i => at,
                        _ => l.at,
                    };
                    let lit = lit == Some(TextRef::Model(i));
                    self.camera.project(DVec3::from(at), w, h).map(|(x, y)| (egui::pos2(x / ppp, y / ppp), l.text.clone(), lit))
                })
                .collect(),
            screen_texts: self
                .model
                .notes()
                .screen_texts
                .iter()
                .enumerate()
                .filter(|(i, _)| self.label_edit.as_ref().is_none_or(|e| e.0 != TextRef::Screen(*i)))
                .map(|(i, t)| {
                    let at = match held {
                        Some((j, TextAt::Screen(at))) if j == i => at,
                        _ => [t.x, t.y],
                    };
                    (screen_text_pos(at, w, h, ppp), t.text.clone(), lit == Some(TextRef::Screen(i)))
                })
                .collect(),
            can_go_back: !self.views.is_empty(),
            own_frame: frame::OWN_FRAME,
            maximized: self.maximized(),
            title: &self.shown_title,
        };
        // the resize handle under the pointer (own frame only, not while maximized)
        let resize_at = self.resize_edge();
        let zoom_rect = (self.left_down && self.tools.tool == Tool::ZoomWindow).then(|| {
            egui::Rect::from_two_pos(
                egui::pos2(self.press_at.0 / ppp, self.press_at.1 / ppp),
                egui::pos2(self.cursor.0 / ppp, self.cursor.1 / ppp),
            )
        });
        // Select: the box being dragged (dashed when it goes right to left: a crossing box)
        let select_rect = (self.left_down && self.tools.tool == Tool::Select && self.dragged() && !self.tools.text_pressed()).then(|| {
            let r = egui::Rect::from_two_pos(
                egui::pos2(self.press_at.0 / ppp, self.press_at.1 / ppp),
                egui::pos2(self.cursor.0 / ppp, self.cursor.1 / ppp),
            );
            (r, boxsel::is_crossing(self.press_at, self.cursor))
        });
        let raw = self.egui_state.take_egui_input(&self.window);
        let mut actions = Vec::new();
        // the file dialog and the "save changes?" question are drawn over the chrome; taken out while drawn
        let mut dialog = self.dialog.take();
        let mut label_edit = self.label_edit.take();
        let label_pos = label_edit.as_ref().and_then(|(i, _)| match *i {
            TextRef::Model(i) => self
                .model
                .notes()
                .labels
                .get(i)
                .and_then(|l| self.camera.project(DVec3::from(l.at), w, h))
                .map(|(x, y)| egui::pos2(x / ppp, y / ppp)),
            TextRef::Screen(i) => self.model.notes().screen_texts.get(i).map(|t| screen_text_pos([t.x, t.y], w, h, ppp)),
        });
        let mut label_done = false;
        // 3D Text: its window while it waits for the words
        let mut form = self.tools.wants_text3d().then(|| self.text3d.clone());
        let mut form_answer: Option<bool> = None;
        let label_fresh = std::mem::take(&mut self.label_fresh);
        let mut dialog_out = None;
        let ask = self.ask;
        let mut answer: Option<&'static str> = None;
        let doc_name =
            self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Untitled".into());
        let context_at = self.context_at;
        let context_fresh = std::mem::take(&mut self.context_fresh);
        let mut context_open = context_at.is_some();
        // the notice: drawn beside the work, which goes on (true: its button pressed, false: closed)
        let notice = self.notice.take();
        let mut notice_answer: Option<bool> = None;
        let out = ctx.run(raw, |ctx| {
            actions = ui::draw(ctx, &view);
            if let Some(n) = &notice {
                egui::Window::new(n.title.as_str())
                    .id(egui::Id::new("notice"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -40.0])
                    .show(ctx, |ui| {
                        ui.set_max_width(380.0);
                        for line in &n.lines {
                            ui.label(line);
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if let Some(copy) = &n.copy {
                                let label = format!("Also save a full copy ({})", short(copy));
                                if ui
                                    .button(label)
                                    .on_hover_text("A .ddls file keeps everything. The file you just saved stays as it is.")
                                    .clicked()
                                {
                                    notice_answer = Some(true);
                                }
                            }
                            if ui.button("Close").clicked() {
                                notice_answer = Some(false);
                            }
                        });
                    });
            }
            if let Some((x, y)) = context_at {
                let (picked, open) = ui::context_menu(ctx, egui::pos2(x / ppp, y / ppp), &view, context_fresh);
                actions.extend(picked);
                context_open = open;
            }
            if let Some(d) = resize_at {
                ctx.set_cursor_icon(frame::cursor(d));
            }
            // Zoom Window: the rectangle being dragged
            if let Some(r) = zoom_rect {
                ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("zoom-window"))).rect_stroke(
                    r,
                    0.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_gray(40)),
                    egui::StrokeKind::Inside,
                );
            }
            if let Some((r, crossing)) = select_rect {
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("select-box")));
                let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_gray(40));
                if crossing {
                    let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                    painter.extend(egui::Shape::dashed_line(&c, stroke, 5.0, 4.0));
                } else {
                    painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
                }
            }
            if view.own_frame && !view.maximized && !frame::own_compositor() {
                // a hairline around the window, so its edge shows without a system frame
                let rect = ctx.screen_rect().shrink(0.5);
                ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("window-outline"))).rect_stroke(
                    rect,
                    0.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_gray(150)),
                    egui::StrokeKind::Inside,
                );
            }
            if let Some(d) = dialog.as_mut() {
                dialog_out = d.show(ctx).map(|o| (d.purpose, o));
            }
            if let Some(f) = form.as_mut() {
                egui::Window::new("3D Text").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
                    ctx,
                    |ui| {
                        ui.add(egui::TextEdit::multiline(&mut f.text).desired_rows(3).desired_width(260.0));
                        egui::Grid::new("text3d-grid").num_columns(2).show(ui, |ui| {
                            ui.label("Height");
                            ui.add(egui::TextEdit::singleline(&mut f.height).desired_width(120.0));
                            ui.end_row();
                            ui.checkbox(&mut f.extruded, "Extruded");
                            ui.add_enabled(f.extruded, egui::TextEdit::singleline(&mut f.depth).desired_width(120.0));
                            ui.end_row();
                        });
                        // the font, from those on the system (the list is read once, the first time it is opened)
                        let fonts = text3d::fonts();
                        let now = fonts.iter().find(|x| x.path == f.font).map_or("Ubuntu Light (built in)", |x| x.name.as_str());
                        egui::ComboBox::from_label("Font").selected_text(now).width(220.0).height(320.0).show_ui(ui, |ui| {
                            for x in fonts {
                                ui.selectable_value(&mut f.font, x.path.clone(), &x.name);
                            }
                        });
                        ui.label(egui::RichText::new("You can use any unit: 300mm, 1'.").small());
                        ui.horizontal(|ui| {
                            if ui.button("Place").clicked() {
                                form_answer = Some(true);
                            }
                            if ui.button("Cancel").clicked() {
                                form_answer = Some(false);
                            }
                        });
                    },
                );
            }
            // typing into text: a box over it, as many lines tall as the words; Enter starts a new line, and a click
            // elsewhere (as in SketchUp), Ctrl+Enter or Esc finishes
            if let (Some((_, text)), Some(pos)) = (label_edit.as_mut(), label_pos) {
                egui::Area::new(egui::Id::new("text-edit"))
                    .fixed_pos(pos)
                    .pivot(egui::Align2::CENTER_CENTER)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            let out = egui::TextEdit::multiline(text).desired_width(200.0).desired_rows(1).hint_text("Text").show(ui);
                            if label_fresh {
                                // the words it starts with are selected, so typing replaces them (as in SketchUp)
                                let mut st = out.state.clone();
                                let all = egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(text.chars().count()),
                                );
                                st.cursor.set_char_range(Some(all));
                                st.store(ui.ctx(), out.response.id);
                            }
                            let r = out.response;
                            // focus is asked for once: asked every frame, a click elsewhere could never take it, and the
                            // edit would never finish
                            if label_fresh {
                                r.request_focus();
                            }
                            let finish = |i: &egui::InputState| {
                                (i.modifiers.command && i.key_pressed(egui::Key::Enter)) || i.key_pressed(egui::Key::Escape)
                            };
                            if r.lost_focus() || ui.input(finish) {
                                label_done = true;
                            }
                        });
                    });
            }
            if ask.is_some() {
                egui::Window::new("Save changes?")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!("If you don't save, your changes to {doc_name} will be lost."));
                        ui.horizontal(|ui| {
                            if ui.button("Save").clicked() {
                                answer = Some("save");
                            }
                            if ui.button("Don't save").clicked() {
                                answer = Some("discard");
                            }
                            if ui.button("Cancel").clicked() {
                                answer = Some("cancel");
                            }
                        });
                    });
            }
        });
        self.dialog = if dialog_out.is_some() { None } else { dialog };
        // a notice set while drawing (none is) wins over the one shown
        if self.notice.is_none() {
            self.notice = notice;
        }
        match notice_answer {
            Some(true) => {
                if let Some(copy) = self.notice.as_ref().and_then(|n| n.copy.clone()) {
                    self.full_copy(copy);
                }
            }
            Some(false) => self.notice = None,
            None => {}
        }
        self.label_edit = label_edit;
        if label_done {
            let _ = self.finish_label();
        }
        if let Some(f) = form {
            self.text3d = f;
            match form_answer {
                Some(true) => {
                    let units = self.tools.units;
                    let f = &self.text3d;
                    let height = daedalus_core::units::parse(&f.height, units);
                    let depth = if f.extruded { daedalus_core::units::parse(&f.depth, units).map(Some) } else { Some(None) };
                    let r = match (height, depth) {
                        (Some(h), Some(d)) => {
                            settings::save("text3d-font", &f.font.as_ref().map(|p| p.display().to_string()).unwrap_or_default());
                            self.tools.begin_text3d(&f.text.clone(), h, d, f.font.clone().as_deref())
                        }
                        _ => Err("the height or depth isn't a length".into()),
                    };
                    self.message = r.err().map(|e| sentence(&e));
                }
                Some(false) => self.set_tool(Tool::Select),
                None => {}
            }
            self.window.request_redraw();
        }
        // over the model, the tool's own cursor; egui is told the arrow then, so it sets its own again when the pointer is
        // back over the toolbar or a menu
        let want = (self.pointer_in
            && !self.over_ui
            && resize_at.is_none()
            && self.context_at.is_none()
            && cursors::has_cursor(self.tools.tool)
            && self.tool_cursors.contains_key(&self.tools.tool))
        .then_some(self.tools.tool);
        let mut platform = out.platform_output;
        if want.is_some() {
            platform.cursor_icon = egui::CursorIcon::Default;
        }
        self.egui_state.handle_platform_output(&self.window, platform);
        if want != self.cursor_shown {
            match want.and_then(|t| self.tool_cursors.get(&t)) {
                Some(c) => self.window.set_cursor(c.clone()),
                None => self.window.set_cursor(winit::window::CursorIcon::Default),
            }
            self.cursor_shown = want;
        }
        let ui = UiFrame {
            primitives: ctx.tessellate(out.shapes, out.pixels_per_point),
            textures: out.textures_delta,
            pixels_per_point: out.pixels_per_point,
        };
        let (axes, overlay) = (self.axes(), self.overlay());
        // edges about 1.5 points wide, like SketchUp's default
        let line_width = 1.4 * self.window.scale_factor() as f32;
        self.gpu.render(self.camera.view_proj(w / h), self.style, line_width, self.model_cut(), &axes, &overlay, ui);

        if out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.repaint_delay.is_zero()) {
            self.window.request_redraw();
        }
        if !context_open && self.context_at.is_some() {
            self.context_at = None;
            self.window.request_redraw();
        }
        for a in actions {
            self.apply(a);
        }
        // the Dynamic Components panels' changes: the selected component's attributes, all of them
        let handed = self.dc_out.borrow_mut().take();
        if let Some((list, this_copy)) = handed {
            if let Some((i, def)) = self.one_instance().and_then(|i| self.model.instances().get(i).map(|x| (i, x.def))) {
                // Component Options change the copy selected (it gets a component of its own when shared); Component
                // Attributes the component, every copy of it
                let done = if this_copy { self.model.set_copy_attributes(i, list) } else { self.model.set_attributes(def, list) };
                match done {
                    Ok(()) => self.message = None,
                    Err(e) => self.message = Some(format!("Couldn't apply the attributes: {e}.")),
                }
                let keep = self.tools.instances.clone();
                self.after_edit();
                self.tools.instances = keep;
                self.refresh();
            }
        }
        if let Some((purpose, o)) = dialog_out {
            match o {
                Outcome::Chosen(path) => self.dialog_done(purpose, path),
                Outcome::Cancelled => self.after_save = None,
            }
        }
        if let (Some(p), Some(a)) = (ask, answer) {
            self.ask = None;
            match a {
                "save" => self.save(Some(p)),
                "discard" => self.carry_out(p),
                _ => {}
            }
        }
        let title = self.title();
        if title != self.shown_title {
            self.window.set_title(&title);
            self.shown_title = title;
        }
        if self.dialog.is_some() || self.ask.is_some() {
            self.window.request_redraw();
        }
    }
}

/// Where screen text at `x`, `y` (fractions of the view's size) is on the window, in points.
fn screen_text_pos([x, y]: [f64; 2], w: f32, h: f32, ppp: f32) -> egui::Pos2 {
    egui::pos2(x as f32 * w / ppp, y as f32 * h / ppp)
}

/// A model to edit, or (when its top level is not a valid surface) its geometry shown read-only.
fn load(scene: &Scene) -> (Model, Option<Mesh>) {
    match Model::from_scene(scene.clone()) {
        Ok(m) => (m, None),
        Err(e) => {
            eprintln!("note: model is read-only until repaired with Tools > Repair Solid ({e})");
            (Model::new(), Some(scene.flatten()))
        }
    }
}

/// A SketchUp model read with `skp-convert --one` (OpenSKP, installed apart from Daedalus), which writes a `.dskp` into the
/// cache that daedalus-io then reads.
fn from_sketchup(path: &Path) -> Result<Scene, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let converter = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .chain([home.join(".local/bin")])
        .map(|d| d.join("skp-convert"))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("Couldn't open {}. To open SketchUp files, install the skp-convert helper (OpenSKP) first.", short(path)))?;
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".cache")).join("daedalus/sketchup");
    let out = cache.join(format!("{}.dskp", path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "model".into())));
    let run = std::process::Command::new(&converter)
        .arg("--one")
        .arg(path)
        .arg(&out)
        .output()
        .map_err(|e| format!("Couldn't start skp-convert: {}.", io_reason(&e)))?;
    if !run.status.success() {
        let why = String::from_utf8_lossy(&run.stderr);
        let last = why.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("skp-convert gave no reason").to_string();
        return Err(format!("Couldn't open {}: {last}", short(path)));
    }
    daedalus_io::open_scene(&out).map_err(|e| format!("Couldn't open {}: {e}.", short(path)))
}

/// Each face's triangles.
type Tris = Vec<Vec<[u32; 3]>>;

/// An Outliner row: depth, name, component, path of instance numbers from the top.
type OutlineRow = (usize, String, bool, Vec<usize>);

/// What tells a saved document from a changed one: how many times the whole document was replaced (`doc`), the model's
/// state and the Stress Test study kept with it.
fn document_key(doc: u64, model: &Model, study: Option<&stressui::Stress>) -> (u64, u64, u64) {
    (doc, model.state(), study.map_or(0, |s| s.saved_key()))
}

/// Whether a file chosen for `purpose` comes too late: an Open or Import that would throw away, unasked, what was changed
/// while the chooser was open (each a [`document_key`]: `saved` the document when last saved, `asked` when the chooser
/// opened, `now` now).
fn stale_choice(purpose: Purpose, saved: (u64, u64, u64), asked: (u64, u64, u64), now: (u64, u64, u64)) -> bool {
    matches!(purpose, Purpose::Open | Purpose::Import) && now != saved && now != asked
}

/// What Entity Info shows when only edges are selected (vertex pairs of `mesh`, the geometry being edited as shown): the arc
/// or circle they make up, else one edge's length, else how many. `model` is None for a read-only import, which is only
/// shown (the model is empty then): its curves are not worked out.
fn edge_info(model: Option<&Model>, mesh: &Mesh, edges: &[[u32; 2]], units: daedalus_core::units::Units, key: u64) -> Option<ui::Info> {
    let curve = model.and_then(|m| m.curve_at(edges[0][0], edges[0][1])).filter(|c| {
        let mut ce = c.edges();
        ce.sort_unstable();
        ce == edges
    });
    match curve {
        Some(c) => Some(ui::Info::Curve {
            arc: !c.closed,
            segments: c.segments(),
            radius: daedalus_core::units::format(c.radius, units),
            length: daedalus_core::units::format(c.length(mesh), units),
            editable: daedalus_core::curve::reshapeable(mesh, &c),
            key,
        }),
        None if edges.len() == 1 => {
            let [a, b] = edges[0];
            match (mesh.positions.get(a as usize), mesh.positions.get(b as usize)) {
                (Some(&p), Some(&q)) => {
                    Some(ui::Info::Edge { length: daedalus_core::units::format(DVec3::from(p).distance(DVec3::from(q)), units) })
                }
                _ => None,
            }
        }
        None => Some(ui::Info::Many(edges.len())),
    }
}

/// What Entity Info shows about group or component `i` of the open context: its name, its component settings, its volume
/// and surface area when it is a closed solid, and its paint.
fn group_info(model: &Model, i: usize, units: daedalus_core::units::Units) -> Option<ui::Info> {
    let instance = model.instances().get(i)?;
    let d = model.definition(instance.def)?;
    let paint = instance.paint.map(|p| {
        let texture = p.texture.map(usize::from).filter(|&t| t < model.textures().len());
        let name = match texture {
            Some(t) => model.textures()[t].name.clone(),
            None => format!("#{:02x}{:02x}{:02x}", p.rgb[0], p.rgb[1], p.rgb[2]),
        };
        ui::PaintInfo { rgb: p.rgb, texture, name }
    });
    Some(ui::Info::Group {
        name: d.name.clone(),
        component: d.component,
        glue: d.glue,
        cut: d.cut,
        solid: solid_info(&d.ctx, instance.xf, units),
        paint,
    })
}

/// Volume and surface area of a group or component placed with `xf`, as Entity Info shows them: only when its own faces are
/// a closed solid (None otherwise, and when it holds other groups too).
fn solid_info(
    ctx: &daedalus_core::scene::Context,
    xf: daedalus_core::scene::Xform,
    units: daedalus_core::units::Units,
) -> Option<(String, String)> {
    if !ctx.instances.is_empty() {
        return None;
    }
    let mut mesh = ctx.mesh.clone();
    mesh.positions.iter_mut().for_each(|p| *p = xf.apply(*p));
    let m = xf.0;
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det < 0.0 {
        // a mirrored copy turns inside out: its faces turn back out
        mesh.faces.iter_mut().for_each(|f| f.reverse());
        mesh.holes.iter_mut().flatten().for_each(|h| h.reverse());
    }
    let p = daedalus_core::props::mass_properties(&mesh, 1.0)?;
    Some((daedalus_core::units::format_volume(p.volume, units), daedalus_core::units::format_area(p.surface_area, units)))
}

/// A reason as a message of its own: with a capital and a period.
fn sentence(reason: &str) -> String {
    let mut c = reason.chars();
    let first: String = c.next().into_iter().flat_map(char::to_uppercase).collect();
    let end = if reason.ends_with(['.', '?', '!']) { "" } else { "." };
    format!("{first}{}{end}", c.as_str())
}

/// A file's name for a message (the whole path would run into the Measurements box).
fn short(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
}

/// After a save: what the file's format left out, in a notice with a button to save a full `.ddls` copy beside it; none when
/// nothing was left out.
fn saved_notice(path: &Path, left_out: &[String]) -> Option<Notice> {
    (!left_out.is_empty()).then(|| Notice {
        title: format!("Saved {}", short(path)),
        lines: std::iter::once("This format can't keep these, so they aren't in the file:".to_string())
            .chain(left_out.iter().map(|l| format!("•  {l}")))
            .collect(),
        copy: Some(path.with_extension(daedalus_io::formats::Format::Native.extension())),
    })
}

/// What a key does for Hide and the Mirror tool, before the other keys are looked at.
#[derive(Debug, PartialEq)]
enum KeyCommand {
    /// Hide on the selection.
    Hide,
    /// Mirror on the selection across the red, green or blue plane (`axis` 0, 1, 2) through its middle, or a copy.
    Mirror { axis: usize, copy: bool },
}

/// The [`KeyCommand`] of `key` with `tool` in hand and Shift and Ctrl as held: Shift+H ([`ui::HIDE_SHORTCUT`]) hides, as H
/// alone is Pan; with the Mirror tool the Right, Left and Up arrow keys flip across the red, green and blue planes, as
/// SketchUp's Flip tool does, and Ctrl copies.
fn key_command(key: &Key, tool: Tool, shift: bool, ctrl: bool) -> Option<KeyCommand> {
    match key {
        Key::Character(c) if shift && !ctrl && c.eq_ignore_ascii_case("h") => Some(KeyCommand::Hide),
        Key::Named(arrow) if tool == Tool::Mirror => {
            let axis = match arrow {
                NamedKey::ArrowRight => 0,
                NamedKey::ArrowLeft => 1,
                NamedKey::ArrowUp => 2,
                _ => return None,
            };
            Some(KeyCommand::Mirror { axis, copy: ctrl })
        }
        _ => None,
    }
}

/// What a click does while mirroring.
#[derive(Debug, PartialEq)]
enum MirrorClick {
    /// Selects what is under the mouse.
    Select,
    /// Flips the selection across the face clicked, or a copy.
    Flip { copy: bool },
}

/// The [`MirrorClick`] of a click, if it is one: `pick` is Edit > Mirror > across a face waiting for its face (copying or
/// not), else the Mirror tool counts when it is `tool`. The tool's first click with nothing selected selects what is
/// clicked; after that a click flips the selection, and Ctrl copies.
fn mirror_click(pick: Option<bool>, tool: Tool, has_selection: bool, ctrl: bool) -> Option<MirrorClick> {
    match pick {
        Some(copy) => Some(MirrorClick::Flip { copy: copy || ctrl }),
        None if tool != Tool::Mirror => None,
        None if !has_selection => Some(MirrorClick::Select),
        None => Some(MirrorClick::Flip { copy: ctrl }),
    }
}

/// Whether a key typed after a number belongs to the value: the units (mm, cm, m, km, in, ft, ' and "), a fraction's
/// slash, and the s of a segment count (24s).
fn continues_a_value(c: &str) -> bool {
    !c.is_empty() && c.chars().all(|ch| "smcikfnt'\"/".contains(ch.to_ascii_lowercase()))
}

/// The faces of `mesh` with identities `ids` (the ones the last inspection flagged), wherever their numbers went; sorted, for
/// drawing. A face that is gone is no longer flagged.
fn flagged_faces(mesh: &HalfEdgeMesh, ids: &[daedalus_core::FaceId]) -> Vec<usize> {
    let mut faces: Vec<usize> = mesh.face_indices(ids).into_iter().flatten().collect();
    faces.sort_unstable();
    faces
}

/// What View > Hidden Geometry draws: what is hidden inside each group of the open context (by its number), and the rest
/// ([`Model::hidden_parts`]).
type HiddenParts = (Vec<(usize, Mesh)>, Mesh);

/// Adds `m` to what is drawn: its faces to `display`, with their triangles to `tris` and its edges to `edges`.
fn append_drawn(display: &mut Mesh, tris: &mut Tris, edges: &mut Vec<(u32, u32)>, m: &Mesh) {
    let base = display.positions.len() as u32;
    tris.extend(m.face_triangles().iter().map(|ts| ts.iter().map(|t| t.map(|v| v + base)).collect::<Vec<_>>()));
    edges.extend(m.visible_edges().into_iter().map(|(a, b)| (a + base, b + base)));
    display.append(m);
}

/// Adds what View > Hidden Geometry draws to what is drawn ([`append_drawn`]): what is hidden inside each group of the open
/// context, where the group is (and where `moving` shows it going, while Move, Rotate or Scale is under way), then the rest.
/// Returns whose each face added inside a group is, in order: a click on it is a click on that group (the rest come after
/// them and are nobody's).
fn append_hidden(
    display: &mut Mesh,
    tris: &mut Tris,
    edges: &mut Vec<(u32, u32)>,
    (inside, rest): &HiddenParts,
    moving: Option<&(Vec<usize>, daedalus_core::scene::Xform, bool)>,
) -> Vec<usize> {
    let mut owners = Vec::new();
    for (i, m) in inside {
        let from = display.faces.len();
        match moving.filter(|(ids, _, _)| ids.contains(i)) {
            Some((_, xf, copy)) => {
                if *copy {
                    append_drawn(display, tris, edges, m);
                }
                append_drawn(display, tris, edges, &m.transformed(xf));
            }
            None => append_drawn(display, tris, edges, m),
        }
        owners.extend(std::iter::repeat_n(*i, display.faces.len() - from));
    }
    append_drawn(display, tris, edges, rest);
    owners
}

/// Events from outside the window: the desktop switched between light and dark; the file chooser answered.
#[derive(Debug, Clone)]
enum AppEvent {
    Theme {
        dark: bool,
    },
    #[cfg(target_os = "linux")]
    Picked(Purpose, portal::Answer),
}

/// What a left press on the view is for, before the tool has it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LeftPress {
    /// Words are being typed into text: the press finishes them and is nothing else (a click away from them, as in
    /// SketchUp; the Text tool's click on bare ground would make more text).
    FinishTyping,
    /// The tool's, with the text under the mouse when the model can be changed, for Select and Move to take hold of.
    Tool(Option<TextRef>),
}

impl LeftPress {
    /// `typing`: words are being typed into text; `writable`: the model can be changed; `under`: the text under the mouse.
    fn new(typing: bool, writable: bool, under: Option<TextRef>) -> LeftPress {
        if typing {
            LeftPress::FinishTyping
        } else {
            LeftPress::Tool(under.filter(|_| writable))
        }
    }
}

struct App {
    proxy: EventLoopProxy<AppEvent>,
    scene: Scene,
    path: Option<PathBuf>,
    title: String,
    state: Option<State>,
}

impl ApplicationHandler<AppEvent> for App {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        let Some(s) = self.state.as_mut() else { return };
        match event {
            AppEvent::Theme { dark } => {
                s.egui_ctx.set_visuals(theme::visuals(dark));
                s.window.request_redraw();
            }
            #[cfg(target_os = "linux")]
            AppEvent::Picked(purpose, answer) => s.picked(purpose, answer),
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        // Room to work on a large screen; on Linux no system frame, Daedalus draws its own (frame.rs).
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0))
            .with_decorations(!frame::OWN_FRAME);
        // App id / WM class matching packaging/daedalus.desktop, so the taskbar shows its icon.
        #[cfg(target_os = "linux")]
        let attrs = {
            let attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, "daedalus", "daedalus");
            winit::platform::x11::WindowAttributesExtX11::with_name(attrs, "daedalus", "daedalus")
        };
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        // light or dark like the desktop: the portal on Linux (and its later switches), else what the window reports
        let proxy = self.proxy.clone();
        let dark = theme::watch(move |dark| {
            let _ = proxy.send_event(AppEvent::Theme { dark });
        })
        .unwrap_or(window.theme() == Some(winit::window::Theme::Dark));
        self.state = Some(State::new(window, &self.scene, self.path.clone(), dark, self.proxy.clone()));
        // the tools' cursors, at the window's scale
        if let Some(s) = self.state.as_mut() {
            let size = ((32.0 * s.window.scale_factor()).round() as u32).clamp(24, 128);
            for t in Tool::ALL.into_iter().filter(|&t| cursors::has_cursor(t)) {
                let img = cursors::image(t, size);
                if let Ok(src) = winit::window::CustomCursor::from_rgba(img.rgba, size as u16, size as u16, img.hotspot.0, img.hotspot.1) {
                    s.tool_cursors.insert(t, event_loop.create_custom_cursor(src));
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(s) = self.state.as_mut() else { return };
        // a press on the window's edge resizes it, and goes no further (own frame, frame.rs)
        if let WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } = event {
            if let Some(d) = s.resize_edge() {
                let _ = s.window.drag_resize_window(d);
                return;
            }
        }
        let response = s.egui_state.on_window_event(&s.window, &event);
        if response.repaint {
            s.window.request_redraw();
        }
        match event {
            // closing with unsaved changes asks first, as SketchUp does
            WindowEvent::CloseRequested => {
                s.begin(Pending::Quit);
                s.window.request_redraw();
            }
            WindowEvent::Resized(size) => {
                s.gpu.resize(size.width, size.height);
                s.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                s.render();
                if s.quit {
                    // the window and the GPU go now, while the event loop (and its Wayland connection) is still there: dropped
                    // after it, the graphics driver's clean-up talks to a connection that is gone and crashes
                    self.state = None;
                    event_loop.exit();
                }
            }
            WindowEvent::ModifiersChanged(m) => s.modifiers = m.state(),
            // Windows reports a switch of the system's light or dark style here
            WindowEvent::ThemeChanged(t) => {
                s.egui_ctx.set_visuals(theme::visuals(t == winit::window::Theme::Dark));
                s.window.request_redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = state == ElementState::Pressed;
                // Presses that land on the toolbar or status bar belong to egui.
                if down && s.egui_ctx.is_pointer_over_area() {
                    return;
                }
                // the view before an orbit, pan or zoom, for Camera > Previous
                if down && (button == MouseButton::Middle || button == MouseButton::Right || s.tools.tool.navigates()) {
                    s.remember_view();
                }
                // a press outside the open right-click menu closes it and does nothing else
                if down && s.context_at.is_some() {
                    s.context_at = None;
                    s.window.request_redraw();
                    return;
                }
                match button {
                    MouseButton::Left => {
                        if down {
                            match s.left_press() {
                                LeftPress::FinishTyping => {
                                    let _ = s.finish_label();
                                }
                                LeftPress::Tool(text) => {
                                    s.press_at = s.cursor;
                                    s.left_down = true;
                                    if s.tools.tool == Tool::Freehand && s.readonly.is_none() {
                                        let c = s.resolve_cursor();
                                        s.tools.freehand_press(&c);
                                    }
                                    // Select and Move take hold of the text under the mouse, to drag it (Move carries it
                                    // after a click too); text Move carries is put down by this press
                                    let pointer = s.pointer();
                                    s.tools.press_text(&s.model, text, pointer);
                                }
                            }
                        } else if s.left_down && s.tools.text_pressed() {
                            s.left_down = false;
                            let (moved, pointer) = (s.dragged(), s.pointer());
                            if s.tools.release_text(&mut s.model, pointer, moved) {
                                s.window.request_redraw();
                            } else {
                                s.click();
                            }
                        } else if s.left_down && s.tools.tool == Tool::Freehand {
                            s.left_down = false;
                            let r = s.tools.freehand_release(&mut s.model);
                            s.message = r.err().map(|e| sentence(&e));
                            s.after_edit();
                        } else if s.left_down && s.tools.tool == Tool::ZoomWindow {
                            s.left_down = false;
                            let (w, h) = s.size();
                            let (a, b) = (s.press_at, s.cursor);
                            s.camera.zoom_window(a.0, a.1, b.0, b.1, w, h);
                            s.window.request_redraw();
                        } else if s.left_down {
                            s.left_down = false;
                            // A release close to the press point is a click, not a drag.
                            let (dx, dy) = (s.cursor.0 - s.press_at.0, s.cursor.1 - s.press_at.1);
                            if dx * dx + dy * dy < 16.0 && !s.tools.tool.navigates() {
                                s.click();
                            } else if s.tools.tool == Tool::Select {
                                s.box_select();
                            }
                        }
                    }
                    MouseButton::Middle => s.middle_down = down,
                    MouseButton::Right => {
                        if down {
                            s.right_press_at = s.cursor;
                        } else if s.right_down {
                            let (dx, dy) = (s.cursor.0 - s.right_press_at.0, s.cursor.1 - s.right_press_at.1);
                            if dx * dx + dy * dy < 16.0 {
                                s.open_context_menu();
                            }
                        }
                        s.right_down = down;
                    }
                    _ => {}
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                // Move: a tap on Ctrl switches between moving and copying, as in SketchUp
                if event.logical_key == Key::Named(NamedKey::Control) && !event.repeat && s.tools.tool == Tool::Move {
                    s.tools.copy = !s.tools.copy;
                    s.refresh();
                    return;
                }
                if !s.egui_ctx.wants_keyboard_input() {
                    s.key(&event.logical_key);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                s.pointer_in = true;
                let (dx, dy) = (x - s.cursor.0, y - s.cursor.1);
                s.cursor = (x, y);
                s.over_ui = s.egui_ctx.is_pointer_over_area();
                let tool = s.tools.tool;
                // Middle-drag orbits and Shift+middle-drag pans, as in SketchUp;
                // right-drag pans (a right-click without a drag opens the menu).
                let orbit = (s.middle_down && !s.modifiers.shift_key()) || (s.left_down && tool == Tool::Orbit);
                let pan = (s.middle_down && s.modifiers.shift_key()) || s.right_down || (s.left_down && tool == Tool::Pan);
                if orbit {
                    s.camera.orbit(dx, dy);
                } else if pan {
                    s.camera.pan(dx, dy);
                } else if s.left_down && tool == Tool::Zoom {
                    s.camera.zoom(-dy * 0.05, None);
                } else if s.left_down && (tool == Tool::ZoomWindow || tool == Tool::Select || s.tools.holds_text()) {
                    // the rectangle, or the text being dragged, is drawn in render()
                } else if s.left_down && tool == Tool::LookAround {
                    s.camera.look_around(-dx, dy);
                } else if s.left_down && tool == Tool::Walk {
                    // up walks forward, sideways turns
                    s.camera.walk(-dy * 0.02);
                    s.camera.look_around(-dx * 0.5, 0.0);
                } else {
                    s.mouse_moved();
                    return;
                }
                s.window.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                s.last_cursor = None;
                s.pointer_in = false;
                s.window.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if s.over_ui {
                    return;
                }
                let amount = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                // a run of wheel steps is one view change for Camera > Previous
                if s.view_saved_at.elapsed().as_millis() > 800 {
                    s.remember_view();
                } else {
                    s.view_saved_at = std::time::Instant::now();
                }
                // Zoom toward the point under the cursor.
                let focus = s.resolve_cursor().hit.map(|h| DVec3::from(h.point));
                s.camera.zoom(amount, focus);
                s.mouse_moved();
                s.window.request_redraw();
            }
            _ => {}
        }
    }
}

fn main() {
    // a file given (the file manager opening one, say) is opened once the window is up, as File > Open opens it: a SketchUp
    // model through skp-convert, a STEP file with what it does not read named; a file that does not open says why there
    let path = std::env::args().nth(1).map(PathBuf::from);
    let (scene, title) = (Scene::default(), "Daedalus".to_string());
    let event_loop = EventLoop::<AppEvent>::with_user_event().build().expect("event loop");
    let mut app = App { proxy: event_loop.create_proxy(), scene, path, title, state: None };
    event_loop.run_app(&mut app).expect("run app");
}

/// The point of segment ab nearest p.
fn nearest_on_segment(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let l2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    let t = if l2 > 0.0 { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1] + (p[2] - a[2]) * d[2]) / l2).clamp(0.0, 1.0) } else { 0.0 };
    [a[0] + t * d[0], a[1] + t * d[1], a[2] + t * d[2]]
}

/// The corner relief shapes as the Sheet Metal panel numbers them.
const RELIEFS: [daedalus_sheet::sheet::ReliefShape; 4] = [
    daedalus_sheet::sheet::ReliefShape::Notch,
    daedalus_sheet::sheet::ReliefShape::Round,
    daedalus_sheet::sheet::ReliefShape::Rectangular,
    daedalus_sheet::sheet::ReliefShape::Tear,
];

fn relief_index(shape: daedalus_sheet::sheet::ReliefShape) -> usize {
    RELIEFS.iter().position(|r| *r == shape).unwrap_or(0)
}

/// The text a step's row shows where numbers do not say it: a hole's size, where it sits and its panel; a path flange's legs.
fn step_text(p: &daedalus_sheet::part::SheetPart, f: &daedalus_sheet::part::FlangeAsked) -> (String, String, String) {
    let fmt = |x: f64| {
        let s = format!("{x:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    if let Some(h) = &f.hole {
        // the panel by the step that made it
        let on = match h.panel {
            None => "base".to_string(),
            Some(k) => {
                let mut made = 0;
                let mut name = format!("flange {}", k + 1);
                for (n, g) in p.flanges.iter().enumerate() {
                    let c = match g.kind() {
                        daedalus_sheet::part::StepKind::Hole => 0,
                        daedalus_sheet::part::StepKind::Jog => 2,
                        daedalus_sheet::part::StepKind::Path => g.path.len(),
                        _ => 1,
                    };
                    if (made..made + c).contains(&k) {
                        name = if c > 1 { format!("step {} ({})", n + 1, k - made + 1) } else { format!("step {}", n + 1) };
                        break;
                    }
                    made += c;
                }
                // a converted part's own bends come first
                if p.solid.is_some() {
                    format!("flange {}", k + 1)
                } else {
                    name
                }
            }
        };
        return (h.size_text(), format!("{}, {}", fmt(h.at[0]), fmt(h.at[1])), on);
    }
    if !f.path.is_empty() {
        return (daedalus_sheet::part::legs_text(&f.path), String::new(), String::new());
    }
    (String::new(), String::new(), String::new())
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_click_away_from_words_being_typed_only_finishes_them() {
        use TextRef::{Model, Screen};
        let press = LeftPress::new;
        assert_eq!(press(true, true, None), LeftPress::FinishTyping, "the Text tool on bare ground makes no more text");
        assert_eq!(press(true, true, Some(Screen(1))), LeftPress::FinishTyping, "nor does Select or Move take hold of text");
        assert_eq!(press(false, true, None), LeftPress::Tool(None));
        assert_eq!(press(false, true, Some(Screen(1))), LeftPress::Tool(Some(Screen(1))), "screen text is offered to the tool");
        assert_eq!(press(false, true, Some(Model(0))), LeftPress::Tool(Some(Model(0))), "and so is text with a leader");
        assert_eq!(press(false, false, Some(Model(0))), LeftPress::Tool(None), "but not a read-only model's");
    }

    #[test]
    fn every_unit_letter_can_be_typed_after_a_number() {
        let typed = |text: &str| text.chars().all(|ch| ch.is_ascii_digit() || continues_a_value(&ch.to_string()));
        for t in ["6in", "6IN", "2ft", "300mm", "30cm", "1km", "4'", "6\"", "1/2", "24s"] {
            assert!(typed(t), "{t}");
        }
        assert!(!continues_a_value("r"), "a tool's letter is not part of a value");
        assert!(!continues_a_value(""));
    }

    use super::*;

    #[test]
    fn a_bare_reason_becomes_a_sentence() {
        assert_eq!(sentence("the disk is full"), "The disk is full.");
        assert_eq!(sentence("Select the edges first."), "Select the edges first.");
    }

    #[test]
    fn what_is_hidden_inside_a_group_is_drawn_as_that_group_s_and_moves_with_it() {
        // a square hidden inside group 3, and a hidden group (a triangle), drawn after one face already there
        let square = |x: f64| {
            let mut m = Mesh::new();
            for p in [[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x + 1.0, 1.0, 0.0], [x, 1.0, 0.0]] {
                m.add_vertex(p);
            }
            m.add_face(vec![0, 1, 2, 3]);
            m
        };
        let mut rest = square(5.0);
        rest.faces[0].pop();
        let hidden: HiddenParts = (vec![(3, square(0.0))], rest);
        let draw = |moving: Option<&(Vec<usize>, daedalus_core::scene::Xform, bool)>| {
            let (mut display, mut tris, mut edges) = (square(-5.0), vec![vec![[0, 1, 2], [0, 2, 3]]], Vec::new());
            let owners = append_hidden(&mut display, &mut tris, &mut edges, &hidden, moving);
            assert_eq!(tris.len(), display.faces.len(), "every face drawn");
            (display, owners, edges.len())
        };
        let (display, owners, edges) = draw(None);
        assert_eq!((display.faces.len(), edges), (3, 7), "the square and the triangle, with their outlines");
        assert_eq!(owners, vec![3], "the square is group 3's; the hidden group's triangle after it is nobody's");
        // moved with its group, and with a copy both
        let shift = daedalus_core::scene::Xform::translation([0.0, 0.0, 2.0]);
        let (display, owners, _) = draw(Some(&(vec![3], shift, false)));
        assert_eq!(owners, vec![3]);
        assert!(display.faces[1].iter().all(|&v| display.positions[v as usize][2] == 2.0));
        let (display, owners, _) = draw(Some(&(vec![3], shift, true)));
        assert_eq!((display.faces.len(), owners), (4, vec![3, 3]));
        let (display, _, _) = draw(Some(&(vec![4], shift, false)));
        assert!(display.faces[1].iter().all(|&v| display.positions[v as usize][2] == 0.0), "another group moving leaves it");
    }

    #[test]
    fn shift_h_hides_and_the_arrow_keys_mirror_with_the_mirror_tool() {
        let char_key = |c: &str| Key::Character(c.into());
        assert_eq!(ui::HIDE_SHORTCUT, "Shift+H", "the key the menus and the toolbar name");
        assert_eq!(key_command(&char_key("H"), Tool::Select, true, false), Some(KeyCommand::Hide));
        assert_eq!(key_command(&char_key("h"), Tool::Line, true, false), Some(KeyCommand::Hide), "with any tool");
        assert_eq!(key_command(&char_key("h"), Tool::Select, false, false), None, "H alone is Pan");
        assert_eq!(Tool::from_key("h"), Some(Tool::Pan));
        assert_eq!(key_command(&char_key("H"), Tool::Select, true, true), None);
        // the Mirror tool's arrow keys: Right red, Left green, Up blue, Ctrl copies
        let arrow = |k: NamedKey, ctrl: bool| key_command(&Key::Named(k), Tool::Mirror, false, ctrl);
        assert_eq!(arrow(NamedKey::ArrowRight, false), Some(KeyCommand::Mirror { axis: 0, copy: false }));
        assert_eq!(arrow(NamedKey::ArrowLeft, false), Some(KeyCommand::Mirror { axis: 1, copy: false }));
        assert_eq!(arrow(NamedKey::ArrowUp, true), Some(KeyCommand::Mirror { axis: 2, copy: true }));
        assert_eq!(arrow(NamedKey::ArrowDown, false), None);
        assert_eq!(key_command(&Key::Named(NamedKey::ArrowRight), Tool::Walk, false, false), None, "Walk's own arrows");
    }

    #[test]
    fn the_mirror_tool_s_first_click_selects_and_the_next_flips() {
        assert_eq!(mirror_click(None, Tool::Mirror, false, false), Some(MirrorClick::Select));
        assert_eq!(mirror_click(None, Tool::Mirror, true, false), Some(MirrorClick::Flip { copy: false }));
        assert_eq!(mirror_click(None, Tool::Mirror, true, true), Some(MirrorClick::Flip { copy: true }));
        // Edit > Mirror > across a face (its copy choice, or Ctrl) with whatever tool in hand
        assert_eq!(mirror_click(Some(true), Tool::Select, true, false), Some(MirrorClick::Flip { copy: true }));
        assert_eq!(mirror_click(Some(false), Tool::Move, true, true), Some(MirrorClick::Flip { copy: true }));
        assert_eq!(mirror_click(None, Tool::Select, true, true), None, "an ordinary click");
    }

    #[test]
    fn a_save_that_left_something_out_says_what_and_offers_a_full_copy() {
        assert!(saved_notice(Path::new("/m/house.step"), &[]).is_none(), "nothing left out: no notice");
        let n = saved_notice(Path::new("/m/house.step"), &["1 guide".to_string(), "2 textures".to_string()]).unwrap();
        assert_eq!(n.title, "Saved house.step");
        assert_eq!(n.lines[1..], ["•  1 guide".to_string(), "•  2 textures".to_string()]);
        assert_eq!(n.copy, Some(PathBuf::from("/m/house.ddls")), "the copy goes beside the file, as .ddls");
    }

    #[test]
    fn an_open_or_import_answered_after_the_model_changed_while_choosing_is_refused() {
        let mut m = Model::new();
        let saved = document_key(1, &m, None);
        // a line not saved, asked about when Open was chosen
        m.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        let asked = document_key(1, &m, None);
        // another line drawn while the file chooser was open (the window still takes clicks)
        m.add_line([0.0; 3], [0.0, 1.0, 0.0]).unwrap();
        let now = document_key(1, &m, None);
        assert!(stale_choice(Purpose::Open, saved, asked, now), "the second line is not thrown away unasked");
        assert!(stale_choice(Purpose::Import, saved, asked, now));
        let save = Purpose::SaveAs(daedalus_io::formats::Format::Native);
        assert!(!stale_choice(save, saved, asked, now), "a save keeps the lines: it goes ahead");
        assert!(!stale_choice(Purpose::Open, now, asked, now), "saved meanwhile: nothing is lost");
        assert!(!stale_choice(Purpose::Open, saved, now, now), "changes made before the chooser opened were asked about then");
        assert!(m.undo());
        assert!(!stale_choice(Purpose::Open, saved, asked, document_key(1, &m, None)), "undone: the model is as it was when asked");
        // File > New meanwhile: nothing to lose until the new model is changed too
        let mut new = Model::new();
        let renewed = document_key(2, &new, None);
        assert!(!stale_choice(Purpose::Open, renewed, asked, renewed));
        new.add_line([0.0; 3], [1.0, 0.0, 0.0]).unwrap();
        assert!(stale_choice(Purpose::Open, renewed, asked, document_key(2, &new, None)), "a new document meanwhile, changed since");
    }

    #[test]
    fn an_open_or_import_answered_after_the_stress_test_study_changed_while_choosing_is_refused() {
        // a bar as a group, and its Stress Test study as saved with it
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [0.1, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        m.push_pull(0, 0.01).unwrap();
        let all: Vec<usize> = (0..m.mesh().face_count()).collect();
        let g = m.make_group(&all, &[], false).unwrap();
        let mut study = stressui::Stress::new(&m, g).unwrap();
        let saved = document_key(1, &m, Some(&study));
        // the force changed in the Stress Test panel while the file chooser was open; the model itself is as it was
        study.set_settings(stressui::Settings { force: 300.0, ..study.settings() });
        let now = document_key(1, &m, Some(&study));
        assert!(stale_choice(Purpose::Open, saved, saved, now), "the new force is not thrown away unasked");
        assert!(stale_choice(Purpose::Import, saved, saved, now));
    }

    /// DAE-50: the faces the Solid Inspector flagged stay flagged through an edit that renumbers them, while they are there.
    #[test]
    fn flagged_faces_are_found_again_by_their_identities_after_an_edit() {
        // a square on its own, then a box with its top erased: the inspector flags the square and the walls round the gap
        let mut m = Model::new();
        let lone = m.add_rectangle([5.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let lone = m.mesh().face_id(lone);
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let top = m.push_pull(f, 1.0).unwrap();
        m.erase_face(top).unwrap();
        let active = m.mesh().to_mesh();
        let flagged = inspect::inspect(&active, active.tolerance() * 10.0).flagged_faces();
        assert_eq!(flagged.len(), 5, "the square and the walls round the gap");
        let ids: Vec<daedalus_core::FaceId> = flagged.iter().map(|&f| active.face_id(f)).collect();
        // the square, the first face, erased: it is flagged no longer, and the walls, numbered anew, still are
        m.erase_face(m.mesh().face_index(lone).unwrap()).unwrap();
        let now = flagged_faces(m.mesh(), &ids);
        let walls: Vec<usize> = flagged.iter().copied().filter(|&f| active.face_id(f) != lone).collect();
        assert_ne!(now, walls, "numbered anew");
        let mut found: Vec<daedalus_core::FaceId> = now.iter().map(|&f| m.mesh().face_id(f)).collect();
        found.sort_unstable();
        let mut want: Vec<daedalus_core::FaceId> = ids.iter().copied().filter(|&id| id != lone).collect();
        want.sort_unstable();
        assert_eq!(found, want, "the same four walls");
        // a wall erased is flagged no longer
        m.erase_face(now[0]).unwrap();
        assert_eq!(flagged_faces(m.mesh(), &ids).len(), 3);
    }

    #[test]
    fn entity_info_on_a_read_only_import_s_edges_reads_the_import_and_offers_nothing_to_type_into() {
        // a circle of 24 segments, radius 1 m, as one face
        let mut circle = Mesh::new();
        let ring = (0..24)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / 24.0;
                circle.add_vertex([a.cos(), a.sin(), 0.0])
            })
            .collect();
        circle.add_face(ring);
        let whole = |mesh: &Mesh| {
            let mut e = daedalus_core::curve::curve_through(mesh, 0, 1).unwrap().edges();
            e.sort_unstable();
            e
        };
        let units = daedalus_core::units::Units::Metres;
        // in the model, the whole circle selected: its radius and segments can be typed
        let model = Model::from_scene(Scene::from_mesh(circle.clone())).unwrap();
        let shown = model.mesh().to_mesh();
        let info = edge_info(Some(&model), &shown, &whole(&shown), units, 0);
        assert!(matches!(info, Some(ui::Info::Curve { editable: true, segments: 24, .. })), "{info:?}");
        // a read-only import (the model is empty then): its own edges are read, and only shown
        assert_eq!(edge_info(None, &circle, &whole(&circle), units, 0), Some(ui::Info::Many(24)));
        let side = daedalus_core::units::format(2.0 * (std::f64::consts::PI / 24.0).sin(), units);
        assert_eq!(edge_info(None, &circle, &[[0, 1]], units, 0), Some(ui::Info::Edge { length: side }));
        assert_eq!(edge_info(None, &circle, &[[0, 99]], units, 0), None, "an edge the import does not have shows nothing");
    }

    /// DAE-103: Entity Info on a group or component shows its paint: none, a colour (named by its hex code) or a texture
    /// (named by the texture's name), as it changes.
    #[test]
    fn entity_info_on_a_group_shows_its_paint() {
        let mut m = Model::new();
        let f = m.add_rectangle([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let g = m.make_group(&[f], &[], true).unwrap();
        let units = daedalus_core::units::Units::Metres;
        let paint = |m: &Model| match group_info(m, g, units) {
            Some(ui::Info::Group { paint, component: true, .. }) => paint,
            other => panic!("{other:?}"),
        };
        assert_eq!(paint(&m), None);
        m.set_instance_paint(g, Some(daedalus_core::Paint::from([255, 128, 0]))).unwrap();
        assert_eq!(paint(&m), Some(ui::PaintInfo { rgb: [255, 128, 0], texture: None, name: "#ff8000".into() }));
        let brick = daedalus_core::scene::Texture { name: "Brick".into(), path: "brick.png".into(), size: [1.0, 1.0] };
        let t = m.add_texture(brick);
        m.set_instance_paint(g, Some(daedalus_core::Paint { rgb: [150, 60, 40], texture: Some(t as u16) })).unwrap();
        assert_eq!(paint(&m), Some(ui::PaintInfo { rgb: [150, 60, 40], texture: Some(t), name: "Brick".into() }));
        m.set_instance_paint(g, None).unwrap();
        assert_eq!(paint(&m), None, "taken off");
        assert_eq!(group_info(&m, 9, units), None, "a group that is not there shows nothing");
    }
}
