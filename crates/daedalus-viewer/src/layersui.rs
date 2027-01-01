//! The Layers and Scenes panels (in the tray on the right), as SketchUp's Tags and Scenes: layers to switch on and off, one to
//! draw on, the selection to move onto one, and each one's colour (View > Colour by Layer); saved scenes (camera, the
//! layers that are on, the style) to go back to, also as tabs along the top of the view. A name typed here goes to the app
//! through `UiView::text_out`, as `UiAction` carries no text.

use crate::ui::{panel_head, UiAction, UiView};
use egui::RichText;

/// The row picked in a panel, kept by egui between frames.
fn picked(ui: &egui::Ui, id: &str) -> Option<usize> {
    ui.data(|d| d.get_temp::<Option<usize>>(egui::Id::new(id))).flatten()
}

fn pick(ui: &egui::Ui, id: &str, row: Option<usize>) {
    ui.data_mut(|d| d.insert_temp(egui::Id::new(id), row));
}

/// A panel's name box. What it holds goes to `UiView::text_out` only when one of that panel's buttons is clicked (see
/// [`name_buttons`]): the layer and scene panels both have one, and the box of the panel drawn last must not name what the
/// other panel's button adds or renames.
fn name_box(ui: &mut egui::Ui, id: &str) -> String {
    let key = egui::Id::new((id, "name"));
    let mut text: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    ui.add(egui::TextEdit::singleline(&mut text).hint_text("Name").desired_width(f32::INFINITY));
    ui.data_mut(|d| d.insert_temp(key, text.clone()));
    text
}

/// The buttons under a name box; when one of them asks for something, the box's text goes with it.
fn name_buttons(
    ui: &mut egui::Ui,
    text_out: &std::cell::RefCell<String>,
    name: String,
    actions: &mut Vec<UiAction>,
    add: impl FnOnce(&mut egui::Ui, &mut Vec<UiAction>),
) {
    let before = actions.len();
    ui.horizontal_wrapped(|ui| add(ui, actions));
    if actions.len() > before {
        *text_out.borrow_mut() = name;
    }
}

pub fn layers(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Layers", UiAction::Layers, actions);
    let mut by_layer = v.color_by_layer;
    if ui.checkbox(&mut by_layer, "Color by Layer").on_hover_text("Draw each face in its layer's color").clicked() {
        actions.push(UiAction::ColorByLayer);
    }
    let row = picked(ui, "layer-row").filter(|&r| r < v.layers.len());
    egui::ScrollArea::vertical().id_salt("layers").max_height(220.0).show(ui, |ui| {
        for (i, (name, visible, color)) in v.layers.iter().enumerate() {
            ui.horizontal(|ui| {
                let mut on = *visible;
                if ui.checkbox(&mut on, "").on_hover_text("Visible").clicked() {
                    actions.push(UiAction::LayerVisible(i, on));
                }
                let mut rgb = *color;
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                    .on_hover_text("The layer's color, shown with Color by Layer")
                    .changed()
                {
                    actions.push(UiAction::LayerColor(i, rgb));
                }
                let current = i == v.current_layer;
                if ui.selectable_label(current, if current { "●" } else { "○" }).on_hover_text("Put new geometry on this layer").clicked()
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
    let name = name_box(ui, "layer");
    name_buttons(ui, v.text_out, name, actions, |ui, actions| {
        if ui.button("Add").clicked() {
            actions.push(UiAction::LayerAdd);
        }
        let movable = row.is_some_and(|r| r != 0);
        if ui.add_enabled(movable, egui::Button::new("Rename")).on_hover_text("Rename the selected layer").clicked() {
            actions.push(UiAction::LayerRename(row.unwrap_or(0)));
        }
        if ui
            .add_enabled(movable, egui::Button::new("Delete"))
            .on_hover_text("Delete the selected layer. Everything on it moves to Layer0.")
            .clicked()
        {
            actions.push(UiAction::LayerDelete(row.unwrap_or(0)));
            pick(ui, "layer-row", None);
        }
        if ui.add_enabled(v.editable && v.has_selection && row.is_some(), egui::Button::new("Move selection here")).clicked() {
            actions.push(UiAction::LayerAssign(row.unwrap_or(0)));
        }
    });
}

/// The scene tabs along the top of the view, as SketchUp shows them: one a scene, the one last gone to marked. A click goes
/// to it; its right-click menu updates it to the view now, or deletes it. None when there are no scenes.
pub fn scene_tabs(ctx: &egui::Context, scenes: &[String], now: Option<usize>, actions: &mut Vec<UiAction>) {
    if scenes.is_empty() {
        return;
    }
    egui::TopBottomPanel::top("scene-tabs").show(ctx, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (i, name) in scenes.iter().enumerate() {
                let r = tab(ui, i, name, now == Some(i));
                if r.clicked() {
                    actions.push(UiAction::SceneGo(i));
                }
                r.context_menu(|ui| {
                    if ui.button("Update").on_hover_text("Replace this scene with the current view, visible layers, and style").clicked() {
                        actions.push(UiAction::SceneUpdate(i));
                        ui.close_menu();
                    }
                    if ui.button("Delete").clicked() {
                        actions.push(UiAction::SceneDelete(i));
                        ui.close_menu();
                    }
                });
            }
        });
    });
}

/// Scene tab `i`'s widget id.
fn tab_id(i: usize) -> egui::Id {
    egui::Id::new(("scene-tab", i))
}

/// One scene tab: its name on a button-like plate, filled in the selection colour when it is the scene last gone to.
fn tab(ui: &mut egui::Ui, i: usize, name: &str, now: bool) -> egui::Response {
    let text = if now { RichText::new(name).strong() } else { RichText::new(name) };
    let galley = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
    let pad = ui.spacing().button_padding;
    let (rect, _) = ui.allocate_exact_size(galley.size() + 2.0 * pad, egui::Sense::hover());
    let r = ui.interact(rect, tab_id(i), egui::Sense::click());
    let look = ui.style().interact_selectable(&r, now);
    ui.painter().rect(rect, look.corner_radius, look.weak_bg_fill, look.bg_stroke, egui::StrokeKind::Inside);
    ui.painter().galley(rect.min + pad, galley, look.text_color());
    r
}

pub fn scenes(ui: &mut egui::Ui, v: &UiView, actions: &mut Vec<UiAction>) {
    ui.add_space(6.0);
    panel_head(ui, "Scenes", UiAction::Scenes, actions);
    let row = picked(ui, "scene-row").filter(|&r| r < v.scenes.len());
    if v.scenes.is_empty() {
        ui.label(RichText::new("No scenes yet").weak());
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
    let name = name_box(ui, "scene");
    name_buttons(ui, v.text_out, name, actions, |ui, actions| {
        if ui.button("Add").on_hover_text("Save the current view, visible layers, and style").clicked() {
            actions.push(UiAction::SceneAdd);
        }
        if ui
            .add_enabled(row.is_some(), egui::Button::new("Update"))
            .on_hover_text("Replace the selected scene with the current view, visible layers, and style")
            .clicked()
        {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_out_only_with_its_own_panel_s_button() {
        let out = std::cell::RefCell::new(String::new());
        let mut actions = Vec::new();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // the layer panel's Add was clicked; the scene panel, drawn after it, had nothing clicked
                name_buttons(ui, &out, "Walls".into(), &mut actions, |_, a| a.push(UiAction::LayerAdd));
                name_buttons(ui, &out, "Front view".into(), &mut actions, |_, _| {});
            });
        });
        assert_eq!(*out.borrow(), "Walls");
        assert_eq!(actions.len(), 1);
    }

    /// DAE-46: the scenes show as tabs side by side over the view; a click on one goes to that scene. No scenes, no tabs.
    #[test]
    fn a_click_on_a_scene_tab_goes_to_that_scene() {
        let scenes = ["Front", "Plan", "Back"].map(String::from);
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>, scenes: &[String]| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = ctx.run(input, |ctx| scene_tabs(ctx, scenes, Some(0), &mut actions));
            actions
        };
        assert!(frame(Vec::new(), &scenes).is_empty());
        let [first, second, third] = [0, 1, 2].map(|i| ctx.read_response(tab_id(i)).expect("drawn").rect);
        assert!(first.right() <= second.left() && second.right() <= third.left() && first.top() == second.top(), "in a row");
        let at = second.center();
        let button =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        assert!(frame(vec![egui::Event::PointerMoved(at)], &scenes).is_empty());
        assert!(frame(vec![button(true)], &scenes).is_empty());
        assert_eq!(frame(vec![button(false)], &scenes), [UiAction::SceneGo(1)]);
        frame(Vec::new(), &[]);
        frame(Vec::new(), &[]);
        assert!(ctx.read_response(tab_id(0)).is_none());
    }
}
