use daedalus_core::inspect;
use daedalus_core::Mesh;
use daedalus_io::formats::count;
use std::path::{Path, PathBuf};
use std::process::exit;

const USAGE: &str = "\
Usage:
  daedalus-cli <model>                       Show the model's size and how many corners and faces it has
  daedalus-cli inspect <model>               Check whether the model is a valid solid
  daedalus-cli inspect <model> --fix <out>   Repair the model and save the result in <out>

  daedalus-cli flatten <out.dxf> --thickness T --k K --width W [--units mm|in] <flange> [<angle>:<radius> <flange>]...
      Save the flat pattern of a sheet-metal part. Give the outside length of each flange, with the bends between
      them. Use a negative angle for a bend down. Ask your fabricator for the K-factor and the radius.
      For example, an L-bracket of 50 x 30 with a 90-degree bend and a radius of 2:
        daedalus-cli flatten bracket.dxf --thickness 2 --k 0.44 --width 40 50 90:2 30

Opens: ddls, daedalus, step, stp, stl, obj, dxf, dae, ply, dskp
Saves: ddls, daedalus, step, stp, stl, obj, dxf, dae, glb, gltf, 3mf";

fn load(path: &Path) -> Mesh {
    daedalus_io::import_mesh(path).unwrap_or_else(|e| {
        eprintln!("Couldn't open {}: {e}.", path.display());
        exit(1)
    })
}

fn print_report(report: &inspect::Report) {
    println!("{}", report.summary());
}

fn inspect_command(args: &[String]) {
    let Some(model) = args.first() else {
        eprintln!("{USAGE}");
        exit(2)
    };
    let mesh = load(&PathBuf::from(model));
    println!("{model}: {}, {}", count(mesh.positions.len(), "corner", "corners"), count(mesh.faces.len(), "face", "faces"));
    let report = inspect::inspect(&mesh, mesh.tolerance() * 10.0);
    print_report(&report);

    match args.get(1).map(String::as_str) {
        None => exit(if report.is_solid() { 0 } else { 1 }),
        Some("--fix") => {
            let Some(out) = args.get(2) else {
                eprintln!("{USAGE}");
                exit(2)
            };
            let (fixed, summary) = inspect::repair(&mesh, mesh.tolerance() * 10.0);
            println!("\nRepaired:");
            for (n, what) in [
                (summary.welded_vertices, "Corners joined"),
                (summary.removed_degenerate_faces, "Faces with no area removed"),
                (summary.removed_duplicate_faces, "Duplicate faces removed"),
                (summary.removed_unused_vertices, "Unused corners removed"),
                (summary.reoriented_faces, "Faces turned the right way around"),
                (summary.filled_holes, "Holes filled"),
                (summary.removed_non_manifold_faces, "Extra faces at an edge removed"),
                (summary.removed_lines, "Loose lines removed"),
                (summary.inverted_solids_flipped, "Inside-out solids turned the right way"),
            ] {
                if n > 0 {
                    println!("  {what}: {n}");
                }
            }
            if !summary.changed_anything() {
                println!("  Nothing");
            }
            println!("\nAfter the repair:");
            let after = inspect::inspect(&fixed, fixed.tolerance() * 10.0);
            print_report(&after);
            if let Err(e) = daedalus_io::export_mesh(&fixed, Path::new(out)) {
                eprintln!("Couldn't save {out}: {e}.");
                exit(1);
            }
            println!("Saved {out}");
            exit(if after.is_solid() { 0 } else { 1 });
        }
        Some(other) => {
            eprintln!("Unknown option: {other}\n\n{USAGE}");
            exit(2)
        }
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}.\n\n{USAGE}");
    exit(2)
}

fn number(s: &str, what: &str) -> f64 {
    s.parse().unwrap_or_else(|_| fail(&format!("The {what} isn't a number: {s}")))
}

fn flatten_command(args: &[String]) {
    use daedalus_core::sheetmetal::{flat_pattern, Bend, Material, Profile};
    use daedalus_io::dxf2d::{flat_pattern_dxf, Units};

    let Some(out) = args.first() else { fail("Add a file name for the flat pattern") };
    let (mut thickness, mut k, mut width) = (None, None, None);
    let mut units = Units::Millimeters;
    let mut profile: Vec<&str> = Vec::new();

    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        let mut value = |name: &str| rest.next().unwrap_or_else(|| fail(&format!("{name} needs a value"))).as_str();
        match a.as_str() {
            "--thickness" => thickness = Some(number(value("--thickness"), "thickness")),
            "--k" => k = Some(number(value("--k"), "K-factor")),
            "--width" => width = Some(number(value("--width"), "width")),
            "--units" => {
                units = match value("--units") {
                    "mm" => Units::Millimeters,
                    "in" => Units::Inches,
                    other => fail(&format!("--units has to be mm or in, not {other}")),
                }
            }
            other => profile.push(other),
        }
    }
    let material = Material {
        thickness: thickness.unwrap_or_else(|| fail("--thickness is missing")),
        k_factor: k.unwrap_or_else(|| fail("--k is missing")),
    };
    let width = width.unwrap_or_else(|| fail("--width is missing"));

    // Profile tokens alternate: flange, bend, flange, bend, ..., flange
    let (mut flanges, mut bends) = (Vec::new(), Vec::new());
    for (i, tok) in profile.iter().enumerate() {
        if i % 2 == 0 {
            flanges.push(number(tok, "flange length"));
        } else {
            let Some((angle, radius)) = tok.split_once(':') else {
                fail(&format!("Write a bend as ANGLE:RADIUS, such as 90:2, not {tok}"))
            };
            bends.push(Bend { angle_deg: number(angle, "bend angle"), inside_radius: number(radius, "bend radius") });
        }
    }

    let flat = flat_pattern(&Profile { flanges, bends }, material, width).unwrap_or_else(|e| {
        eprintln!("Couldn't make the flat pattern: {e}.");
        exit(1)
    });
    println!("Flat length: {:.4}   width: {:.4}", flat.length, flat.width);
    for (i, b) in flat.bend_lines.iter().enumerate() {
        let dir = if b.angle_deg >= 0.0 { "up" } else { "down" };
        println!(
            "Bend {}: line at {:.4}, {:.1} deg {dir}, radius {}, allowance {:.4}",
            i + 1,
            b.position,
            b.angle_deg.abs(),
            b.inside_radius,
            b.allowance
        );
    }
    if let Err(e) = daedalus_io::write_file(Path::new(out), flat_pattern_dxf(&flat, units)) {
        eprintln!("Couldn't save {out}: {e}.");
        exit(1);
    }
    println!("Saved {out}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("-h") | Some("--help") => {
            eprintln!("{USAGE}");
            exit(2)
        }
        Some("inspect") => inspect_command(&args[1..]),
        Some("flatten") => flatten_command(&args[1..]),
        Some(path) => {
            let mesh = load(&PathBuf::from(path));
            println!("Corners: {}", mesh.positions.len());
            println!("Faces:   {}", mesh.faces.len());
            if let Some((lo, hi)) = mesh.bounds() {
                println!("From:    {}, {}, {}", lo[0], lo[1], lo[2]);
                println!("To:      {}, {}, {}", hi[0], hi[1], hi[2]);
            }
        }
    }
}
