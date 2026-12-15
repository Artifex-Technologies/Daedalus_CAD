//! A whole model to STEP for fabrication (File > Export STEP for Fabrication; saving as STEP is daedalus-io's
//! `step.rs`): every sheet-metal part as its exact solid, every other closed group or
//! component (and closed loose geometry) as an exact solid of its flat faces, all placed as they are in the model and in mm. What is
//! not a closed solid is left out and named, so the person knows what the file holds.

use crate::part::{self, SheetPart};
use crate::util::Result;
use daedalus_core::Mesh;
use daedalus_core::scene::{Context, Scene, Xform};
use solidcore_record::Vec3;

/// What went into a STEP file.
#[derive(Debug, Default)]
pub struct StepReport {
    pub text: String,
    /// Sheet-metal parts and other solids (flat-faced) written.
    pub parts: usize,
    pub solids: usize,
    /// Groups and components left out (not closed solids), by name; "loose geometry" for the model's own faces.
    pub skipped: Vec<String>,
}

/// The model as STEP. Fails only when there is nothing to write or the writer fails.
pub fn scene_step(scene: &Scene) -> Result<StepReport> {
    // what is hidden is not exported
    let shown;
    let scene = if scene.has_hidden() {
        shown = scene.without_hidden();
        &shown
    } else {
        scene
    };
    let mut bodies = Vec::new();
    let mut report = StepReport::default();
    if !scene.root.mesh.faces.is_empty() {
        add_mesh(&scene.root.mesh, &Xform::IDENTITY, "loose geometry", &mut bodies, &mut report);
    }
    walk(scene, &scene.root, &Xform::IDENTITY, &mut bodies, &mut report, 0)?;
    if bodies.is_empty() {
        return Err(crate::util::DocError::Invalid("there is no closed solid or sheet-metal part to export".into()));
    }
    report.text = part::step(&bodies)?;
    Ok(report)
}

fn walk(
    scene: &Scene,
    ctx: &Context,
    world: &Xform,
    bodies: &mut Vec<crate::kernel::Body>,
    report: &mut StepReport,
    depth: usize,
) -> Result<()> {
    if depth > 64 {
        return Ok(());
    }
    for inst in &ctx.instances {
        let Some(def) = scene.defs.get(inst.def) else { continue };
        let w = world.after(&inst.xf);
        match def.part.as_deref().filter(|t| part::is_sheet(t)) {
            Some(text) => {
                let p = SheetPart::from_text(text)?;
                bodies.push(p.solid_placed(&w)?);
                report.parts += 1;
            }
            None => {
                if !def.ctx.mesh.faces.is_empty() {
                    add_mesh(&def.ctx.mesh, &w, &def.name, bodies, report);
                }
            }
        }
        walk(scene, &def.ctx, &w, bodies, report, depth + 1)?;
    }
    Ok(())
}

/// A closed mesh as a solid of its flat faces (mm, placed by `w`), sewn edge to edge; anything else is noted as left out.
fn add_mesh(mesh: &Mesh, w: &Xform, name: &str, bodies: &mut Vec<crate::kernel::Body>, report: &mut StepReport) {
    let solid = daedalus_core::inspect::inspect(mesh, mesh.tolerance()).is_solid();
    let made = solid.then(|| sewn(mesh, w).ok()).flatten();
    match made {
        Some(b) => {
            bodies.push(b);
            report.solids += 1;
        }
        None => report.skipped.push(name.to_string()),
    }
}

/// Each face (outline and holes) a plane bounded by straight edges, sewn into one closed solid.
fn sewn(mesh: &Mesh, w: &Xform) -> Result<crate::kernel::Body> {
    sew_polygons(&polygons_mm(mesh, w))
}

/// A mesh's faces as loops of points in mm (outline first, then holes), placed by `w`.
pub(crate) fn polygons_mm(mesh: &Mesh, w: &Xform) -> Vec<Vec<Vec<[f64; 3]>>> {
    (0..mesh.faces.len())
        .map(|f| mesh.loops(f).map(|lp| lp.iter().map(|&i| w.apply(mesh.positions[i as usize]).map(|x| x * 1000.0)).collect()).collect())
        .collect()
}

/// Flat faces given as loops of points (mm), sewn into one closed solid.
pub(crate) fn sew_polygons(faces: &[Vec<Vec<[f64; 3]>>]) -> Result<crate::kernel::Body> {
    use crate::kernel::{EdgeSpec, FaceSpec, SurfSpec};
    let v = |p: [f64; 3]| Vec3::new(p[0], p[1], p[2]);
    let specs: Vec<FaceSpec> = faces
        .iter()
        .map(|loops| FaceSpec {
            loops: loops
                .iter()
                .map(|lp| (0..lp.len()).map(|i| EdgeSpec::Line { a: v(lp[i]), b: v(lp[(i + 1) % lp.len()]) }).collect())
                .collect(),
            surface: SurfSpec::Plane,
            probe: None,
        })
        .collect();
    Ok(crate::kernel::sew_touching(&specs)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::{FlangePosition, part_from_face};
    use crate::sheet::RuleValues;
    use daedalus_core::scene::{Definition, Instance};

    fn cube(s: f64) -> Mesh {
        let mut m = Mesh::new();
        for z in [0.0, s] {
            for (x, y) in [(0.0, 0.0), (s, 0.0), (s, s), (0.0, s)] {
                m.add_vertex([x, y, z]);
            }
        }
        for f in [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]] {
            m.add_face(f.to_vec());
        }
        m
    }

    #[test]
    fn a_model_with_a_part_a_box_and_a_loose_face_goes_out_with_what_is_solid() {
        let mut plate = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.1, 0.05, 0.0], [0.0, 0.05, 0.0]] {
            plate.add_vertex(p);
        }
        plate.add_face(vec![0, 1, 2, 3]);
        let rule = RuleValues { k_factor: 0.44, bend_radius: 2.0, ..RuleValues::steel(2.0) };
        let (mut p, place) = part_from_face(&plate, 0, "Steel", rule).unwrap();
        p.add_flange([50.0, 0.0, 2.0], 20.0, 90.0, FlangePosition::Inside, false).unwrap();
        let mut scene = Scene::default();
        let def = |name: &str, part: Option<String>, mesh: Mesh| Definition {
            name: name.into(),
            component: true,
            glue: false,
            cut: false,
            attributes: Vec::new(),
            part,
            sections: Vec::new(),
            ctx: Context { mesh, instances: Vec::new() },
        };
        scene.defs.push(def("Sheet Part#1", Some(p.to_text()), p.faces(false).unwrap()));
        scene.defs.push(def("Box", None, cube(0.05)));
        let mut open = Mesh::new();
        for q in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]] {
            open.add_vertex(q);
        }
        open.add_face(vec![0, 1, 2]);
        scene.defs.push(def("Open", None, open));
        scene.root.instances = vec![
            Instance { def: 0, xf: place, hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 1, xf: Xform::translation([1.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 1, xf: Xform::translation([2.0, 0.0, 0.0]), hidden: false, layer: 0, paint: None, id: 0 },
            Instance { def: 2, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 },
        ];
        let r = scene_step(&scene).unwrap();
        assert_eq!((r.parts, r.solids), (1, 2));
        assert_eq!(r.skipped, vec!["Open".to_string()]);
        assert!(r.text.starts_with("ISO-10303-21;"));
        assert!(r.text.contains("CYLINDRICAL_SURFACE"), "the part's bend is exact");
        // nothing solid: an error that says so
        let mut empty = Scene::default();
        empty.defs.push(def("Open", None, scene.defs[2].ctx.mesh.clone()));
        empty.root.instances = vec![Instance { def: 0, xf: Xform::IDENTITY, hidden: false, layer: 0, paint: None, id: 0 }];
        assert!(scene_step(&empty).unwrap_err().to_string().contains("no closed solid or sheet-metal part"));
    }
}
