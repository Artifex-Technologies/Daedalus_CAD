//! 3D Print (File > 3D Print, a panel in the tray): is the model ready for a 3D printer, and off to the slicer.
//!
//! The check (`daedalus_core::printcheck`) is made of the model as it prints, everything shown with the groups and components
//! in place, when the panel opens and on Check again (once the model has changed). The panel says whether the model fits the
//! bed chosen, its volume, and the mass and filament it takes printed solid in the material chosen; overhangs and thin walls
//! are counted and, while "Show on the model" is ticked, painted on it: overhangs orange, thin walls violet. That paint is a
//! view only, on a copy of the faces drawn (found by where their corners are), never on the model's own.
//!
//! Open in OrcaSlicer writes the model as 3MF, in millimetres, into Daedalus's cache folder and opens it there; the button is
//! there only when OrcaSlicer is installed (`slicer.rs`).

use crate::slicer::Slicer;
use crate::ui::{panel_head, UiAction, UiView};
use daedalus_core::printcheck::{self, Amount, Fit, BEDS, FILAMENTS};
use daedalus_core::{Mesh, Paint};
use daedalus_io::formats::count;
use egui::{Color32, RichText};
use std::collections::HashMap;

/// Overhangs are painted this orange, thin walls this violet (a face that is both, violet: it will not print at all).
pub const OVERHANG: [u8; 3] = [240, 120, 30];
pub const THIN: [u8; 3] = [150, 70, 220];

/// What the panel's fields hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// The bed: one of `BEDS`, or (`BEDS.len()`) the size typed in.
    pub bed: usize,
    /// The size typed in: width, depth and height, mm.
    pub custom: [f64; 3],
    /// The material, into `FILAMENTS`.
    pub filament: usize,
    /// Faces leaning out further than this from upright overhang, degrees.
    pub overhang: f64,
    /// Walls thinner than this are thin, mm.
    pub wall: f64,
    /// Overhangs and thin walls are painted on the model.
    pub show: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            bed: printcheck::DEFAULT_BED,
            custom: [200.0, 200.0, 200.0],
            filament: 0,
            overhang: printcheck::DEFAULT_OVERHANG,
            wall: printcheck::DEFAULT_WALL * 1000.0,
            show: true,
        }
    }
}

impl Settings {
    /// The bed's size, metres.
    fn bed_size(&self) -> [f64; 3] {
        BEDS.get(self.bed).map_or(self.custom.map(|c| c / 1000.0), |b| b.size)
    }
}

/// What the panel shows.
#[derive(Debug, Clone, PartialEq)]
pub struct PrintView {
    pub settings: Settings,
    /// The model's size on the bed (mm) and how it fits; None when it has no faces.
    pub size: Option<([f64; 3], Fit)>,
    /// Volume (cm³), mass (g) and filament (m), printed solid; None when it is not a closed solid.
    pub amount: Option<(f64, f64, f64)>,
    pub overhangs: usize,
    pub thin: usize,
    /// The thinnest of the thin walls, mm.
    pub thinnest: Option<f64>,
    /// The model changed since it was checked.
    pub stale: bool,
    /// OrcaSlicer is installed.
    pub slicer: bool,
}

/// The last check: the model as it was checked, and what was found.
struct Checked {
    /// The document and model state it was made at.
    at: (u64, u64),
    mesh: Mesh,
    extent: Option<([f64; 3], [f64; 3])>,
    amount: Option<Amount>,
    /// Each face's wall thickness, rays cast as far as the thickest wall that can be chosen.
    thickness: Vec<Option<f64>>,
    /// Which faces are held up all over (on the bed or another part), whatever the overhang angle.
    resting: Vec<bool>,
    overhangs: Vec<usize>,
    thin: Vec<usize>,
}

/// The 3D Print panel's settings, its last check, and OrcaSlicer when it is installed.
#[derive(Default)]
pub struct Print {
    settings: Settings,
    checked: Option<Checked>,
    slicer: Option<Slicer>,
}

/// A face told by where its corners are (to the nanometre, in order round it), whatever its number in the mesh it is in.
fn corners(mesh: &Mesh, f: usize) -> Vec<[i64; 3]> {
    mesh.faces[f].iter().map(|&v| mesh.positions[v as usize].map(|c| (c * 1e9).round() as i64)).collect()
}

impl Print {
    /// Looks for OrcaSlicer (it may have been installed, or taken away, since the last time): when the panel opens.
    pub fn find_slicer(&mut self) {
        self.slicer = crate::slicer::find();
    }

    pub fn slicer(&self) -> Option<&Slicer> {
        self.slicer.as_ref()
    }

    /// Checks `mesh`, the model as it prints, as it is at document and model state `at`.
    pub fn check(&mut self, mesh: Mesh, at: (u64, u64)) {
        let mut c = Checked {
            at,
            extent: printcheck::extent(&mesh),
            amount: None,
            thickness: printcheck::wall_thickness(&mesh, printcheck::MAX_WALL),
            resting: printcheck::resting(&mesh),
            overhangs: Vec::new(),
            thin: Vec::new(),
            mesh,
        };
        settle(&mut c, &self.settings, None);
        self.checked = Some(c);
    }

    /// Takes the panel's fields: what they change is worked out again (the walls' thickness and which faces rest on something
    /// are not: only which are thin and which overhang).
    pub fn set(&mut self, s: Settings) {
        let old = std::mem::replace(&mut self.settings, s);
        if let Some(c) = &mut self.checked {
            settle(c, &s, Some(&old));
        }
    }

    /// A copy of `display` (what is drawn) with the overhangs and thin walls painted on the faces that lie where they were
    /// found, to draw instead of it; None when there is nothing to paint, they are not to be shown, or the check is not of
    /// the model as it is (document and model state `at`). The display itself keeps the model's own colours.
    pub fn painted(&self, display: &Mesh, at: (u64, u64)) -> Option<Mesh> {
        let c = self.checked.as_ref().filter(|c| c.at == at && self.settings.show)?;
        let mut found: HashMap<Vec<[i64; 3]>, [u8; 3]> = HashMap::new();
        found.extend(c.overhangs.iter().map(|&f| (corners(&c.mesh, f), OVERHANG)));
        found.extend(c.thin.iter().map(|&f| (corners(&c.mesh, f), THIN)));
        if found.is_empty() {
            return None;
        }
        let mut out = display.clone();
        for f in 0..display.faces.len() {
            if let Some(&rgb) = found.get(&corners(display, f)) {
                out.set_color(f, Some(Paint::from(rgb)));
            }
        }
        Some(out)
    }

    /// What the panel shows, the model now being at document and model state `at`.
    pub fn view(&self, at: (u64, u64)) -> PrintView {
        let s = self.settings;
        let c = self.checked.as_ref();
        PrintView {
            settings: s,
            size: c.and_then(|c| c.extent).map(|(_, size)| (size.map(|x| x * 1000.0), printcheck::fit(size, s.bed_size()))),
            amount: c.and_then(|c| c.amount).map(|a| (a.volume * 1e6, a.mass * 1000.0, a.filament)),
            overhangs: c.map_or(0, |c| c.overhangs.len()),
            thin: c.map_or(0, |c| c.thin.len()),
            thinnest: c.and_then(|c| c.thin.iter().filter_map(|&f| c.thickness[f]).reduce(f64::min)).map(|t| t * 1000.0),
            stale: c.is_some_and(|c| c.at != at),
            slicer: self.slicer.is_some(),
        }
    }
}

/// Works out what depends on the settings `s` that changed from `old` (all of it with none).
fn settle(c: &mut Checked, s: &Settings, old: Option<&Settings>) {
    if old.is_none_or(|o| o.filament != s.filament) {
        c.amount = printcheck::amount(&c.mesh, &FILAMENTS[s.filament.min(FILAMENTS.len() - 1)]);
    }
    if old.is_none_or(|o| o.overhang != s.overhang) {
        c.overhangs = printcheck::overhangs(&c.mesh, s.overhang, &c.resting);
    }
    if old.is_none_or(|o| o.wall != s.wall) {
        c.thin = printcheck::thin_walls(&c.thickness, s.wall / 1000.0);
    }
}

/// A square of a colour, as a key in the panel.
fn swatch(ui: &mut egui::Ui, rgb: [u8; 3]) {
    ui.label(RichText::new("■").color(Color32::from_rgb(rgb[0], rgb[1], rgb[2])));
}

/// The 3D Print panel.
pub fn panel(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "3D Print", UiAction::PrintPanel, actions);
    let Some(p) = &v.print else { return };
    let mut set = p.settings;
    let typed = "Custom size";
    egui::ComboBox::from_label("Bed").selected_text(BEDS.get(set.bed).map_or(typed, |b| b.name)).show_ui(ui, |ui| {
        for (i, b) in BEDS.iter().enumerate() {
            ui.selectable_value(&mut set.bed, i, b.name);
        }
        ui.selectable_value(&mut set.bed, BEDS.len(), typed);
    });
    if set.bed >= BEDS.len() {
        ui.horizontal(|ui| {
            for (k, axis) in ["Width", "Depth", "Height"].into_iter().enumerate() {
                ui.add(egui::DragValue::new(&mut set.custom[k]).range(1.0..=5000.0).suffix(" mm")).on_hover_text(axis);
            }
        });
    }
    egui::ComboBox::from_label("Material").selected_text(FILAMENTS.get(set.filament).map_or("", |f| f.name)).show_ui(ui, |ui| {
        for (i, f) in FILAMENTS.iter().enumerate() {
            ui.selectable_value(&mut set.filament, i, f.name).on_hover_text(format!("{:.2} g/cm³ (typical)", f.density / 1000.0));
        }
    });
    ui.horizontal(|ui| {
        ui.label("Overhangs: leaning more than");
        ui.add(egui::DragValue::new(&mut set.overhang).range(0.0..=89.0).suffix("°"))
            .on_hover_text("Measured from vertical. Faces that lean out more than this need support.");
    });
    ui.horizontal(|ui| {
        ui.label("Thin walls: thinner than");
        ui.add(egui::DragValue::new(&mut set.wall).range(0.1..=printcheck::MAX_WALL * 1000.0).speed(0.05).suffix(" mm"))
            .on_hover_text("Use at least twice the nozzle size: 0.8 mm for a 0.4 mm nozzle");
    });
    ui.add_space(4.0);
    ui.separator();
    if p.stale {
        ui.label(RichText::new("The model has changed since the last check.").weak().small());
        if ui.button("Check again").clicked() {
            actions.push(UiAction::PrintCheck);
        }
    }
    match p.size {
        None => {
            ui.label("There's nothing to print. The model has no faces.");
        }
        Some((size, fit)) => {
            let (verdict, color) = match fit {
                Fit::Fits => ("Fits the bed", Color32::from_rgb(40, 150, 60)),
                Fit::Turned => ("Fits the bed if you turn it 90°", Color32::from_rgb(40, 150, 60)),
                Fit::TooBig => ("Too big for the bed", Color32::from_rgb(210, 40, 30)),
            };
            ui.label(RichText::new(verdict).color(color).strong());
            egui::Grid::new("print-check").num_columns(2).show(ui, |ui| {
                ui.label("Size");
                ui.label(format!("{:.1} × {:.1} × {:.1} mm", size[0], size[1], size[2]));
                ui.end_row();
                if let Some((volume, grams, metres)) = p.amount {
                    let material = FILAMENTS.get(set.filament).map_or("", |f| f.name);
                    ui.label("Volume");
                    ui.label(format!("{volume:.2} cm³"));
                    ui.end_row();
                    ui.label("Mass");
                    ui.label(format!("{grams:.1} g of {material}"));
                    ui.end_row();
                    ui.label("Filament");
                    ui.label(format!("{metres:.2} m of 1.75 mm"));
                    ui.end_row();
                }
                ui.horizontal(|ui| {
                    swatch(ui, OVERHANG);
                    ui.label("Overhangs");
                });
                ui.label(count(p.overhangs, "face", "faces"));
                ui.end_row();
                ui.horizontal(|ui| {
                    swatch(ui, THIN);
                    ui.label("Thin walls");
                });
                ui.label(match p.thinnest {
                    Some(t) => format!("{}, the thinnest {t:.2} mm", count(p.thin, "face", "faces")),
                    None => count(p.thin, "face", "faces"),
                });
                ui.end_row();
            });
            if p.amount.is_some() {
                ui.label(RichText::new("Mass and filament are for a solid print. With infill, you'll use less.").weak().small());
            } else {
                ui.label(
                    RichText::new(
                        "The model isn't a closed solid, so its volume is unknown and it might not print as drawn. To find the gaps, use Tools > Solid Inspector.",
                    )
                    .color(Color32::from_rgb(220, 140, 20))
                    .small(),
                );
            }
            ui.checkbox(&mut set.show, "Show on the model");
        }
    }
    if set != p.settings {
        actions.push(UiAction::PrintSet(set));
    }
    if p.slicer {
        ui.add_space(6.0);
        if ui.button("Open in OrcaSlicer").on_hover_text("Saves a copy as 3MF, in millimeters, and opens it in OrcaSlicer").clicked() {
            actions.push(UiAction::OpenInSlicer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daedalus_core::Model;

    /// A model: a 20 mm square plate 0.5 mm thick on the bed, and a 10 mm cube floating 20 mm above it.
    fn model() -> Model {
        let mut m = Model::new();
        m.add_rectangle([0.0; 3], [0.02, 0.0, 0.0], [0.0, 0.02, 0.0]).unwrap();
        m.push_pull(0, 0.0005).unwrap();
        m.add_rectangle([0.04, 0.0, 0.02], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]).unwrap();
        let top = m.mesh().face_count() - 1;
        m.push_pull(top, 0.01).unwrap();
        m
    }

    #[test]
    fn the_check_says_what_the_model_takes_and_paints_what_it_finds_on_the_faces_drawn() {
        let m = model();
        let mut print = Print::default();
        let at = (1, m.state());
        print.check(m.flatten(), at);
        let v = print.view(at);
        let (size, fit) = v.size.unwrap();
        assert_eq!(fit, Fit::Fits);
        assert!((size[0] - 50.0).abs() < 1e-9 && (size[2] - 30.0).abs() < 1e-9, "{size:?}");
        // two solids: 0.2 cm³ of plate and 1 cm³ of cube
        let (volume, grams, _) = v.amount.unwrap();
        assert!((volume - 1.2).abs() < 1e-9 && (grams - 1.2 * 1.24).abs() < 1e-9, "{volume} cm³, {grams} g");
        assert_eq!(v.overhangs, 1, "the floating cube's bottom");
        assert_eq!(v.thin, 2, "the plate's top and bottom");
        assert!(v.thinnest.is_some_and(|t| (t - 0.5).abs() < 1e-6));
        assert!(!v.stale && !v.slicer);
        // painted on the faces drawn: the model's own mesh, numbered its own way, the cube's top painted blue in it
        let mut drawn = m.mesh().to_mesh();
        let top = (0..drawn.faces.len()).find(|&f| drawn.faces[f].iter().all(|&v| (drawn.positions[v as usize][2] - 0.03).abs() < 1e-12));
        let top = top.unwrap();
        drawn.set_color(top, Some(Paint::from([0, 0, 255])));
        let shown = print.painted(&drawn, at).unwrap();
        let painted = |rgb: [u8; 3]| (0..shown.faces.len()).filter(|&f| shown.color_of(f).map(|p| p.rgb) == Some(rgb)).count();
        assert_eq!((painted(OVERHANG), painted(THIN)), (1, 2));
        // drawn with the triangles and edges worked out for what is drawn: the same corners and faces, its other paint kept
        assert_eq!((&shown.positions, &shown.faces), (&drawn.positions, &drawn.faces));
        assert_eq!(shown.color_of(top).map(|p| p.rgb), Some([0, 0, 255]));
        // shown no more, or the model changed: nothing is painted
        for (show, now) in [(false, at), (true, (1, m.state() + 1))] {
            print.set(Settings { show, ..Settings::default() });
            assert!(print.painted(&drawn, now).is_none(), "{show} {now:?}");
        }
        assert!(print.view((1, m.state() + 1)).stale);
    }

    #[test]
    fn the_settings_change_what_is_found_without_checking_again() {
        let m = model();
        let mut print = Print::default();
        let at = (1, m.state());
        print.check(m.flatten(), at);
        // a thinner wall size: the half millimetre plate is not thin
        print.set(Settings { wall: 0.4, ..Settings::default() });
        assert_eq!(print.view(at).thin, 0);
        // a bed too small for the model's 30 mm height
        print.set(Settings { bed: BEDS.len(), custom: [100.0, 100.0, 25.0], ..Settings::default() });
        assert_eq!(print.view(at).size.unwrap().1, Fit::TooBig);
        // ABS is lighter than PLA
        print.set(Settings { filament: 2, ..Settings::default() });
        assert!((print.view(at).amount.unwrap().1 - 1.2 * 1.04).abs() < 1e-9);
        // nothing overhangs past 89 degrees but a face looking straight down
        print.set(Settings { overhang: 89.0, ..Settings::default() });
        assert_eq!(print.view(at).overhangs, 1);
    }
}
