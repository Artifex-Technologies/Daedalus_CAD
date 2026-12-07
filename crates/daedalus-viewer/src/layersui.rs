//! The Layers and Scenes panels (in the tray on the right), as SketchUp's Tags and Scenes: layers to switch on and off, one to
//! draw on, and the selection to move onto one; saved scenes (camera, the layers that are on, the style) to go back to.
//! A name typed here goes to the app through `UiView::text_out`, as `UiAction` carries no text.

use crate::ui::{panel_head, UiAction, UiView};
use egui::RichText;

/// The row picked in a panel, kept by egui between frames.
fn picked(ui: &egui::Ui, id: &str) -> Option<usize> {
    ui.data(|d| d.get_temp::<Option<usize>>(egui::Id::new(id))).flatten()
}

fn pick(ui: &egui::Ui, id: &str, row: Option<usize>) {
    ui.data_mut(|d| d.insert_temp(egui::Id::new(id), row));
}

/// A text box and the buttons beside it: the text goes to `UiView::text_out` when a button is clicked.
fn name_box(ui: &mut egui::Ui, v: &UiView, id: &str) -> String {
    let key = egui::Id::new((id, "name"));
    let mut text: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    ui.add(egui::TextEdit::singleline(&mut text).hint_text("Name").desired_width(f32::INFINITY));
    ui.data_mut(|d| d.insert_temp(key, text.clone()));
    *v.text_out.borrow_mut() = text.clone();
    text
}

pub fn layers(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Layers", UiAction::Layers, actions);
    let row = picked(ui, "layer-row").filter(|&r| r < v.layers.len());
    egui::ScrollArea::vertical().id_salt("layers").max_height(220.0).show(ui, |ui| {
        for (i, (name, visible)) in v.layers.iter().enumerate() {
            ui.horizontal(|ui| {
                let mut on = *visible;
                if ui.checkbox(&mut on, "").on_hover_text("Visible").clicked() {
                    actions.push(UiAction::LayerVisible(i, on));
                }
                let current = i == v.current_layer;
                if ui.selectable_label(current, if current { "●" } else { "○" }).on_hover_text("New geometry goes on this layer").clicked()
                {
                    actions.push(UiAction::LayerCurrent(i));
                }
                let text = if *visible { RichText::new(name) } else { RichText::new(name).weak() };
                if ui.selectable_label(row == Some(i), text).clicked() {
                    pick(ui, "layer-row", Some(i));
                }
            });
        }
    });
    ui.separator();
    name_box(ui, v, "layer");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Add").clicked() {
            actions.push(UiAction::LayerAdd);
        }
        let movable = row.is_some_and(|r| r != 0);
        if ui.add_enabled(movable, egui::Button::new("Rename")).on_hover_text("Rename the layer picked").clicked() {
            actions.push(UiAction::LayerRename(row.unwrap_or(0)));
        }
        if ui.add_enabled(movable, egui::Button::new("Delete")).on_hover_text("What is on it moves to Layer0").clicked() {
            actions.push(UiAction::LayerDelete(row.unwrap_or(0)));
            pick(ui, "layer-row", None);
        }
        if ui.add_enabled(v.editable && v.has_selection && row.is_some(), egui::Button::new("Move selection here")).clicked() {
            actions.push(UiAction::LayerAssign(row.unwrap_or(0)));
        }
    });
}

pub fn scenes(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Scenes", UiAction::Scenes, actions);
    let row = picked(ui, "scene-row").filter(|&r| r < v.scenes.len());
    if v.scenes.is_empty() {
        ui.label(RichText::new("No scenes saved").weak());
    }
    egui::ScrollArea::vertical().id_salt("scenes").max_height(200.0).show(ui, |ui| {
        for (i, name) in v.scenes.iter().enumerate() {
            let now = v.scene_now == Some(i);
            let text = if now { RichText::new(name).strong() } else { RichText::new(name) };
            let r = ui.selectable_label(row == Some(i), text);
            if r.clicked() {
                pick(ui, "scene-row", Some(i));
                actions.push(UiAction::SceneGo(i));
            }
        }
    });
    ui.separator();
    name_box(ui, v, "scene");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Add").on_hover_text("Save the view, the layers that are on and the style").clicked() {
            actions.push(UiAction::SceneAdd);
        }
        if ui.add_enabled(row.is_some(), egui::Button::new("Update")).on_hover_text("Save them over the scene picked").clicked() {
            actions.push(UiAction::SceneUpdate(row.unwrap_or(0)));
        }
        if ui.add_enabled(row.is_some(), egui::Button::new("Rename")).clicked() {
            actions.push(UiAction::SceneRename(row.unwrap_or(0)));
        }
        if ui.add_enabled(row.is_some(), egui::Button::new("Delete")).clicked() {
            actions.push(UiAction::SceneDelete(row.unwrap_or(0)));
            pick(ui, "scene-row", None);
        }
    });
}
