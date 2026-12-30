# Daedalus CAD

## What this is

Multi-purpose CAD in Rust: SketchUp-style 3D modeling for buildings and layouts, top-down 2D drafting, and mechanical part
design including sheet metal (flat patterns and bend lines for fabrication services such as SendCutSend) and stress testing
(linear static FEA). A Cargo workspace under `crates/` (layout below). Primary target is **Arch Linux**; Windows must keep
building too.

**UX rule: match SketchUp's layout, tools and controls.** Other CAD programs are references for extra capability only.

## Build and test

Cap every build and test:

```sh
CAP="systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 env CARGO_BUILD_JOBS=4 nice -n 19"
$CAP cargo test --workspace                      # no GPU needed; the main check
$CAP cargo build --workspace
cargo run -p daedalus-viewer [-- model.stl]      # the modeller (wgpu + egui)
cargo run -p daedalus-app -- inspect model.stl [--fix out.stl]
cargo run -p daedalus-app -- flatten out.dxf --thickness 2 --k 0.44 --width 40 50 90:2 30
cargo check --workspace --all-targets --target x86_64-unknown-linux-gnu   # from Windows
```

`daedalus-sheet` and its dependencies are optimised in debug builds (root `Cargo.toml`), or its tests take minutes. The tool
cursors' contact sheet: `CURSOR_SHEET=out.png cargo test sheet -- --ignored`. Arch setup (packages, Vulkan driver) is in
`docs/BUILDING.md`. CI (`.github/workflows/ci.yml`, pushes to main and each pull request): in an Arch container `cargo fmt --all --check`, `cargo clippy
--workspace --all-targets --locked -- -D warnings`, build and test; on Windows build and test. After a push, watch the run for
the full commit: `gh run list --commit <sha>`.

## Rules

- Privacy: no personal details in commits, code or docs: no names of people, host names, network addresses, SSIDs or MAC
  addresses. Scan the staged diff before every push. Write docs in the first person as the owner.
- Work lands through pull requests: one per finished item, on a branch named after its ID, merged with a merge commit once CI is green (`gh pr merge --merge --delete-branch`); small doc fixes may go straight to main. Stage files by explicit path; `git pull --rebase` first.
- **Clean-room policy (important).** Other modelers are studied through public documentation and by using them. **Do not decompile applications,
and do not read or port source from copyleft projects** (IngeTrazo GPL-3, LibreCAD GPL-2, FreeCAD LGPL-2.1,
LibreDWG GPLv3). Behaviour is reimplemented independently so the Daedalus licence stays free to choose
(currently `MPL-2.0`, see `LICENSE`). CADCraft (MIT/Apache) is the one permissive reference; depending on its crates
is an open decision, not yet taken.
- Every kernel or format feature gets a unit test (more under Know-how).
- Never run OpenSKP from a session: `tools/skp-convert` is run by me.

## Contracts

- What Daedalus provides (the build Labyrinth OS packages, the `.ddls` file, `.dskp`) and what it uses (the desktop's XDG
  portals, SolidCraft's kernel): [docs/CONTRACTS.md](docs/CONTRACTS.md).

## Open work

docs/plans/BACKLOG.md and docs/plans/LOG.md (private; ask the owner).

## Know-how

### Layout
- `crates/daedalus-core`: `Mesh` (interchange, `pick_face`, `edges`), `HalfEdgeMesh` (topology, `push_pull`,
  `split_face`, `erase_face`; `halfedge/near.rs`: `edit_near`, an edit made on the faces near it, see Conventions; `halfedge/kept.rs`: `KeptMesh`, the mesh kept for undo in chunks; `halfedge/coplanar.rs`: Merge Coplanar Faces read from the half-edges and made on a part), `collapse` (what a push leaves tidied: welds, corners landed along edges, faces stretched over their own edges traced
  again by winding number (a block's foot pushed past the slab's edge: the part past it the overhang's bottom), faces landed on
  faces back to back taken apart; only faces at a corner the push moved are looked at, so a rectangle drawn on another face, which fills an opening, stays; a push whose face is gone, pushed flat onto a face with the same corners, merges only the faces it made), `Model` (document + undo/redo), `merge` (coplanar faces: a group's border traced into one outline round any openings; a border passing a corner twice is left; a point on a straight edge goes only when the edges either side carry the same colour, layer, Hide flag and softness, which the joined edge keeps), `sketch` (workplanes and shapes), `constraint` (2D sketches held in shape: points, lines, circles and arcs by
  centre, radius and angles on a workplane; geometric constraints and driving dimensions, whose values are text worked out
  by `dynamic::number` (lengths with units, angles in degrees, formulas of the sketch's named parameters); `constraint/solve.rs`:
  each constraint's residuals in metres with exact derivatives carried by dual numbers, solved part by part (parts share no
  unknowns; a part that holds is not touched) by damped least squares in its smallest-step form, `(J W⁻¹ Jᵀ + λ) y = r`,
  `δ = -W⁻¹ Jᵀ y`, so an edit moves the least (a dragged point held, or weighed heavily when it cannot be held); a refused
  edit leaves the sketch as it was and names the constraints with residuals left at the least-squares compromise; `report`
  (Gram-Schmidt on the rows): degrees of freedom, redundant constraints (each one the ties between the rows make from the
  other constraints' rows: any one may go and nothing is freed; a two-row constraint only one of whose rows is implied is
  not), free points and circles. A residual must keep a slope where a sketch is drawn: angles are held as angles (`atan2`,
  within a quarter turn), never as a sine or cosine, which are flat a quarter turn off, so lines drawn exactly square could
  not be made parallel; a length of nought is taken along `u`. A tangent whose touching point the constraints already put on
  both (a line's end joined to an arc's, a point put on the line and the circle) is held as a radius square to the line, or
  two radii in line: as a distance it is a double root there and the solve ends only near it. `to_mesh`/`update_mesh` give loose
  lines, arcs as equal segments that `curve` recognises; no viewer tools and no `.ddls` lines yet), `split` (`SplitCache`: the geometry being edited split into triangles and edges, kept between edits so an edit splits only the faces it changed, found by their identity; measure with `cargo test --release -p daedalus-core --test split_bench -- --ignored --nocapture`), `triangulate`
  (ear clipping; turn signs exact (`cross_2d`); each hole bridged to the outline by a cut checked clear of every edge, or joined with no cut at a corner it shares with the outline or a hole joined before it; from 100 holes the outline being joined sits in a grid of cells (`bridge.rs`: the ray, the blocking-corner search and the clear check look only in nearby cells; copies of a corner are found through a loop of its places) and gives the same outline as the plain search; where the cells cost more than they save (`SPEND` entries filed and looked at a place: bridges fanning into one corner, as from a column, a diagonal or a circle of holes, filed under every cell they pass, so memory too would grow as the holes squared; holes crowded into a few cells of a large outline) the rest is joined on the plain search, about quadratic as before and about as fast; measure with `cargo test --release -p daedalus-core --test triangulate_bench -- --ignored --nocapture`), `inspect` (solid checks and repair; `TangledFace` is the check that every face is one a solid can have: loops not crossing, folding back or touching (within a thousandth of the tolerance, so a sliver thinner than the tolerance is a face) but at shared corners, openings inside the outline and outside each other; repair leaves it; `fillet` asks `tangled` of the faces with openings its cuts change), `sheetmetal` (flat patterns), `printcheck` (3D print check: bed fit,
  filament, overhangs (a face resting all over on the bed or another part's top is none), thin walls by rays cast inward
  through a box tree of the triangles (`bvh`, private, shared with `scan`: a ray's first hit, triangles near a point, and
  the nearest triangle with where on it the nearest point is, corner, edge or inside, by Ericson's regions); parts are
  checked one by one, not joined), `scan` (3D scans: `PointCloud` with optional
  colours and normals; `crop`, `remove_base` (RANSAC plane, then what is near or under it), `remove_outliers` (statistical, k
  nearest), `thin` (voxel grid, averaged), `estimate_normals` (PCA, turned along a minimum spanning tree as Hoppe et al., each
  piece then facing out, or up when it has no clear outside), `ball_pivot` (Bernardini et al. 1999, from the paper) with
  `ball_radius` from the spacing; each a pure function, neighbours from a private k-d tree, RANSAC's draws from a fixed LCG so
  every run is the same; tested on synthetic scans of a cylinder. Scan to model, in `scan/`: `align::from_pairs` (Horn 1987,
  unit quaternions, from three or more picked pairs; points on a line refused; always a turn, never a mirror) then
  `align::refine` (ICP, point to plane as Chen and Medioni 1991: pairs farther apart than `reach` left out, stops when a step
  moves no point more than 1e-7 of the points' spread or after 100 steps; the normal equations solved through their
  eigenvectors, so a way the pairs do not hold, as a slide along a face, is left still); `deviation` (signed distance to the
  model, the side at an edge or corner from angle-weighted pseudo-normals, Bærentzen and Aanæs 2005; `Bands` below, above and
  range, their colours and `report`: max, min, mean, median, RMS, share within); `fit` (plane by least squares, its
  `outline` the smallest rectangle round the points on it, Freeman and Shapira 1975, a face for `Model::add_polygon`; sphere
  and cylinder by Levenberg-Marquardt over the distances, from Kåsa's algebraic fit; the cylinder needs six points (five lie
  on up to six cylinders) and has many minima with few, so it is fitted from the three principal directions and 100 over
  half a sphere, each on at most 200 of the points (drawn by the fixed LCG), the best then on all of them; `Sphere::solid`
  and `Cylinder::solid` closed solids with soft edges for `Model::place_group`); `surface` the model's triangles, pseudo-normals and
  box tree; `synthetic` the tests' scans. The eigen solver (`symmetric_eigen`, N x N Jacobi), `spread` (PCA) and
  `normal_equations` are in `scan.rs`)
- Section planes: the model's own in `Notes::sections` (the cutting one cuts everything), a group's or component's in
  `Definition::sections` (its coordinates; the cutting one cuts only what is inside it, every copy, carried to each piece
  as `Piece::cut`; only the nearest group's plane cuts a piece). `Model::sections`/`edit_sections` are the open context's,
  in model coordinates. `section.rs`: `cut_lines` (a corner within the faces' tolerance of the plane is on it, so a plane placed on a
  slanted face takes that face whole; crossings worked out from the edge's end first by coordinates, so faces either side
  give the same point to the bit), `cut_loops` (joined end to end), `fill` (faces with openings by nesting
  depth, the loops round each found through a grid of their boxes, facing the side cut away; one solid's faces at a time). Explode carries a group's planes out.
- `crates/daedalus-io`: `MeshImporter` / `MeshExporter` per format (`.ddls` native, earlier `.daedalus`; STEP in `step.rs`,
  our own AP214 reader and writer: flat faces, cylinders/cones/spheres/tori read as triangles with soft edges (`step/curved.rs`), assemblies, colours, units, loose lines as wireframe, soft edges in an
  invisible "Soft edges" layer, the model's layers as PRESENTATION_LAYER_ASSIGNMENTs (a copy by the AXIS2_PLACEMENT_3D placing it, the colour in the description "Daedalus layer r g b", a layer that is off in an INVISIBILITY, what is on it written all the same, inside a Dynamic Component too (flattened with every layer on, a group's Layer0 content on the group's layer); `save_scene_with` leaves out only what Hide hides for STEP); STL, OBJ, DXF, DAE (`dae::read`: texture images averaged to a colour, only from the model's folder down; `image_io` holds that, for FBX too: PNG, JPEG, TIFF, BMP, TGA (no mark in its bytes: known by its file's name) and DDS of DXT blocks through the `image` crate, PSD's 8-bit composite through the `psd` crate, which panics on a damaged file, so `psd_raster` checks the file and hands it the header and the channels to read alone); 3MF in `threemf.rs`, write only, with its own ZIP writer (parts stored
  uncompressed, its own CRC-32: no compression crate); FBX in `fbx.rs` behind the `fbx` feature, off by default, binary through `fbxcel` and the text form through our own `fbx/ascii.rs` into the same tree (`fbx::read`: a model's `InheritType` computed from its parent's place kept taken apart into its turn and the shear and scale after it; a model taking a sheared or negatively scaled (mirrored, or turned half round by two negative scales) parent's place by RrSs or Rrs named, as the SDK's `GetR` on such a parent is not documented; images embedded in the file or beside it averaged, each image once (by its video or its path), for the materials a model shows only); run its tests with `--features fbx`); PLY in
  `ply.rs`, a file with faces as a mesh, a file of points refused there), `read_point_cloud` (scans as a `PointCloud`: PLY's
  vertices, `xyz.rs` for XYZ and PTS), `open_scene_read` (a model and what its file holds that is not read, for the import notice), `formats.rs` (where Save writes, what each format leaves out),
  `dxf2d` (flat-pattern DXF), images/PSD
- `crates/daedalus-app`: CLI (`inspect`, `flatten`, stats)
- `crates/daedalus-sheet`: exact solids (B-rep) on SolidCraft's kernel (MIT/Apache, git dependency pinned to commit
  871014f; solidcore underneath is Apache-2.0; notices in the crate's `NOTICE.md`). `sheet.rs` is SolidCraft's sheet-metal
  model copied and cut loose from its document (rules are plain numbers, `RuleValues`); `util.rs` the error type and 4x4
  helpers it needs. Rust 2024 edition for this crate only. Dependencies and this crate are optimised in debug builds
  (root `Cargo.toml`), or its tests take minutes. STEP comes from `kernel::step_export` (AP242, true cylinders).
- `crates/daedalus-fea`: stress testing (linear static FEA) and heat. `voxel` fills a closed part with cubes, `hex8` the cube element
  (8-node brick with Wilson's incompatible modes, condensed once; corner strains with the bubbles in), `solve` K u = f by
  Jacobi-preconditioned conjugate gradients without storing K (`conjugate_gradients` is shared with the heat study), `material`
  typical presets (stiffness, strength, density, conductivity, specific heat, expansion); `run` matches supports (held, or sliding:
  held only across a face square to an axis) and loads to model faces and reports peak von Mises, safety factor, deflection,
  reactions and the coloured surface, for each of the study's load cases (one cube grid and set of supports, a solve per case). A
  case's `temperature` (one for the part, or a heat study's `field`, read by trilinear interpolation, and where another cube
  size's stair steps stand out further, the nearest point's up to two of each study's cubes away) loads the cubes with their
  thermal strain α (T - T_ref), bubbles included; a plate with sliding supports or a temperature goes to cubes. `checked` (the
  study's checks) and `Filled::system` (the supports) are shared by `run` and `calculix`, so both refuse and hold alike; `fill`
  (`Filled`: the cubes and their outer squares matched to faces) by `thermal` too. `thermal`: heat on
  the same cubes (one temperature per corner, `hex8::unit_conductance`): faces held at a temperature, convection and heat in
  through faces (each face's squares scaled to its true area), heat made inside; steady by the shared conjugate gradients, over time by
  implicit Euler with lumped capacity; it reports the heat through each condition and the `field` for a stress case (no viewer
  panel yet). `shell`: a flat plate (thin prism, flat top and bottom) is made of
  rectangular shell elements instead (membrane Q4 with incompatible modes + Mindlin plate with MITC4 shear, banded Cholesky, one
  factor for all cases); bent or stepped sheets still go to the cubes. `calculix`: the same cubes, supports, loads and
  temperatures as a CalculiX input deck (`.inp`: C3D8I bricks; `*BOUNDARY` on the set SUPPORTS for the nodes held every way,
  `node, d, d` for a direction only a sliding support holds; a `*STATIC` step per case with `*CLOAD`/`*DLOAD GRAV`; with a
  temperature, `*EXPANSION, ZERO=T_ref`, `*INITIAL CONDITIONS, TYPE=TEMPERATURE` at T_ref and a `*TEMPERATURE` per step, for
  `NALL` or each node's from a heat study's field as `run` reads it; a later step's loads and temperature `OP=NEW`; every case
  worked out before `ccx` starts), `ccx` run on it (found on `PATH` as `ccx`, `ccx_2.x` or `CalculiX`; GPL, so only ever run as a separate program, its
  source never read) with one deck per case, each in a temporary folder of its own, and its text `.frd` read back by columns
  into a `Report` like our own (its stress `S` is the one carried, the strain less the thermal strain, as ours); a `Stop` from another thread kills `ccx` and removes the folder before `run` returns (the
  Stress Test's job does this when it is dropped, so quitting leaves neither behind; the export runs on that thread too). The
  same cube limits as our own run. The Stress Test panel's CalculiX buttons are hidden when it is not installed, and the test
  against it skips with a message written straight to stderr (libtest hides a passing test's `eprintln!`). No dependencies.
- `crates/daedalus-viewer`: wgpu 24 + winit 0.30 + egui 0.31 (pinned together on purpose; egui 0.32 needs wgpu 25).
  `tools.rs` is the GPU-free tool state machine (unit-tested); `edgepick.rs` the edge under the mouse and how far along it a
  click is (GPU-free, tested with a camera and a model); `render.rs` GPU; `ui.rs` egui chrome; `main.rs` events,
  snapping and the document (open, save, unsaved changes); `filedlg.rs` the built-in file browser (no GTK/Qt dialog);
  `portal.rs` the desktop's own open/save dialog (XDG FileChooser portal: Minos on Yggdrasil; the built-in `filedlg.rs` when
  there is no portal); `icons.rs` the toolbar's vector icons (thin line art in the theme's text colour, a few orange accents; no image files; our own drawings: IngeTrazo's look was the reference, from a screenshot only); `settings.rs` units and toolbar side;
  `text3d.rs` 3D Text outlines; `sections.rs` the section planes as drawn (GPU-free, tested): which plane cuts each piece
  drawn (`Span`), the fill and the cut lines, handed to `render.rs`, whose shaders cut by the model's own plane (a uniform)
  and by each vertex's group plane; `printui.rs` the 3D Print panel (its paint is a copy of the drawn faces, never the model's);
  `slicer.rs` finds OrcaSlicer (PATH or flatpak) and hands it a 3MF, never run in tests; `frame.rs` the window's own frame on Linux (resize edges; the menu bar is the title bar, see below); `theme.rs` light or
  dark chrome from the desktop (XDG portal over zbus on Linux, winit on Windows)

### Conventions
- Every kernel or format feature gets a unit test. Solids are verified with **signed volume and Euler
  characteristic**; flat patterns are cross-checked against bend deduction by hand-computed numbers.
- Edits are atomic undo steps; a failed edit must leave the model unchanged (`Model::edit`). An undo step keeps the model in parts (the geometry being edited, the loose geometry, each definition, the notes, layers and scenes), and a part an edit did not change is shared with the step before it (`Arc`, found by comparing), so a step costs what the edit changed. The geometry being edited is kept in chunks of 512 items a list (`KeptMesh`), shared the same way, and undo puts back only the chunks that differ. Push/Pull, a line, an outline (Rectangle, Circle, Polygon: `HalfEdgeMesh::add_outline`), Erase and a new face on a mesh of 1000 faces or more are made on the faces near them (`HalfEdgeMesh::edit_near`): the faces whose box meets where the edit works, every face in the box round those (what a push tidies reaches that far: a face lying back to back on one of them is taken apart from it, a corner along one of its edges is put into the edge), and the faces across the edges of all of them are taken out, edited with the whole-mesh code (the tolerance stays the whole mesh's, `mesh::with_around`) and put back in their own slots, so the rest of the lists, and the chunks holding them, do not change. It goes whole (same result, slower) when the part would be more than a quarter of the faces, a face in it has no identity, a push would cross any face, or putting it back would clash; lines whose search for a loop comes to a corner outside that box (`Part::whole_within`: past it the part may lack lines and edges) are drawn again on a wider part, up to three times (`WIDER`), before they go whole. One edit on a part leaves what it leaves on the whole mesh, identities too; face order differs, so a later merge may keep another face's identity (the first joined face's). Erase on edges is made on a part the same way (`HalfEdgeMesh::erase_edges_with_part`; it goes whole when a face it takes away lies wholly outside the box where the part holds every face round its corners, `Part::took_within`, as what goes with such a face, the faces seamed to it, may lie past the part). Merge Coplanar Faces first reads from the half-edges what merging every face would change (`HalfEdgeMesh::merge_changes`: one pass over the faces' planes and the edges, about 10 ms on 100k faces; nothing, and no step is made; a point on loose lines alone is no change, as only faces' loops lose points), then merges on the faces near that (`merge_near`: only the faces it joins join there, and only a point every face and line round which is in the part may go). Paint, Hide and Layer (`HalfEdgeMesh::set_layer`) change the flags in place. What an edit made goes on a current layer other than Layer0 (`Model::settle_layers`, the rules in `settle.rs`) found on the part the edit was made on (`Part::made_on_layer0`: the part before and after, the edges it shares with the faces outside, the corners it left unused that the mesh keeps), else on the whole mesh only when the chunks that changed show something new (`KeptMesh::may_have_made`). Other edits still rebuild the mesh. Every part path is checked against the same edit on the whole mesh, what goes on the current layer included (the random tests in `halfedge/near.rs`). Measure with `cargo test --release -p daedalus-core --test undo_bench -- --ignored --nocapture` (an edit inside a 100k-face group: under 10 ms, its step under 1 MB; Merge Coplanar Faces is the one above it, ~11 ms with nothing to merge and ~17 ms to join two faces, as it reads every face's plane).
- Face indices are not stable (every edit that removes or adds faces renumbers them); a face's identity is (`FaceId`, `HalfEdgeMesh::face_id`). It stays with the face through Push/Pull (the pushed face keeps it on its far side; new walls and the base left behind get new ones; a face that another lands on back to back keeps it on its largest piece left, the other pieces get new ones; a face stretched past its own edge keeps it on its largest piece still facing its way, the pieces turned round (an overhang's bottom) get new ones), merging coplanar faces (the merged face keeps the first joined face's), repair, collapse, fillet and erasing other faces; a split gives the new half a new one. `face_index` and `face_indices` find a face again by identity: use them where a face is tracked across an edit (the selection, the Solid Inspector's flagged faces, Stress Test picks, also in a saved study, `Model::settle_layers`). Numbers are never given out twice in a session (a global counter, kept ahead of what a file holds).
- Vertices and instances have identities too, for the session only (not saved: a model read from a file gets new ones): a vertex's `VertexId` (`HalfEdgeMesh::vertex_id`; an edge or a loose line is known by its two ends', `edge_id`, found again with `edge_indices`) and an instance's `InstanceId` (`Instance::id`, given by `Scene::identify` after every edit; 0 = none yet). The selection (`SelectionIds` in `tools.rs`) and `Model::settle_layers` follow lines and groups by them. Explode and Mirror in place keep the faces', vertices' and instances' identities (`Mesh::append_moved`; a corner Mirror flips away from what stays is split in two, and the flipped one keeps the identity; a corner welded onto one already there is that one, with its identity); a copy (Copy, a mirror copy, a second explode of the same component) is new and gets new ones. An edge or line Mirror in place leaves at such a corner (one welded there, one left behind at a split) is known by other ends afterwards, and so is one ending at a corner Push/Pull welds onto another (a face landed on another: `collapse::settle` says which, by identity, so a push on a part says what it says on the whole mesh; an identity the part gave a corner that had none is left out, `Part::gave`): the undo step records each one's ends before and after (only Mirror in place and Push/Pull record any; Push/Pull's are read from the step's lists where its chunks keep them, `KeptMesh::edges_at`: one pass over the corners and half-edges, the mesh not made again), and `Model::edges_after` follows a selection's edges across the last change (the edit, its undo or its redo; an edge two were welded into is both again when undone, as the shared edge cannot tell which of the two was picked). A typed distance after a push takes it back and makes it again: the selection is followed back across that undo before the new push.
- Importers/exporters stay behind the traits. Formats with licence or SDK constraints (DWG, SKP, FBX) go in
  optional, feature-gated modules.
- Keep K-factor, bend radius and other fabricator values as inputs, never constants.

### File formats
- Save keeps the format a model was opened in when Daedalus writes it (STEP, `.ddls`, OBJ, STL, DAE, DXF), in place with no
  dialog (`formats::save_target`); new models default to STEP. `.skp`/`.dskp`, and STEP files read only in part, are saved
  beside themselves as STEP. A lossy save names what was left out and offers a full `.ddls` copy.
- `.ddls` is versioned: a model with soft edges must be written as version 4 or later (versions 2 and 3 join faces across
  seams on reading). Version 11 adds layers (`layer`, `lf`, `le`, an instance's `layer`) and saved scenes (`page`); version 12 the faces' identities (`fid`; an older file gets new ones on opening); version 13 a layer's colour (red green blue after its `layer` or `layer0` line, written only when it is not `scene::layer_color` of its place, which an older file's layers get); version 14 the colour of an edge or line that has one of its own (`ce a b r g b`, from `Mesh::edge_colors`: a line read from a DXF keeps its colour); version 15 an instance's paint (`paint r g b` and maybe a texture's number at the end of its `i` line); version 16 a section plane inside a definition (a `section` line before its `end`, in its coordinates; before 16 every `section` line was the model's own); a file
  without them is still written in the oldest version that holds it. What a layer switches off is hidden through `Mesh::is_hidden`
  (the mesh carries `layers_off`, kept by `Scene::sync_layers`); `Mesh::hide_flag` is Hide's own flag. Hiding changes what is
  drawn, picked and exported, not the solid: the Solid Tools work on `Scene::flatten_instance_whole` and `csg` carries the
  faces' and edges' Hide flags and layers into what they make (the Stress Test reads the part whole too, `Piece::placed_whole`,
  and draws its supports and loads without what is hidden; its result covers the whole part). Colour by Layer leaves the
  Stress Test's colours alone (`pieces::append_stress` gives its faces no layer, `pieces::layer_colours` maps the rest). View >
  Hidden Geometry draws what is hidden outside the open context faded from `Scene::hidden_geometry` (`Mesh::hidden_only`);
  what is hidden inside a group picks as that group.
  The open path never
  passes through an instance on a layer that is off (`Model::open` refuses one, `Model::leave_off` closes back out after an
  edit, undo, redo or `show_page`). Going to a scene (`Model::show_page`) is not an undo step: it gives every undo and redo
  snapshot the layers' visibility, a layer followed a step at a time (`layer_across`: the same place, or the same name
  across a step that added or deleted one), so stepping through the history keeps the scene's layers; steps that then
  change nothing are dropped. A tool that makes faces from a face carries its layer (as its paint), and a Solid Tool's
  result goes on its source solid's layer; `Model::settle_layers` puts only new faces, lines and instances (by identity: not
  in the open context before the edit; the pieces of an edge or line the edit cut, where it was or where a push stretched
  it, are not new, nor are the pieces of a face cut only along edges that were there, lying where it was and facing its
  way; a piece a new edge cuts off, as the half of a face a line is drawn across, and a part a push turns round are new)
  still on Layer0 on the current layer. Explode and Mirror in place make nothing new. Trim's pieces and an edge a fillet's
  strip cuts back keep the line's or edge's colour, layer and Hide flag (Trim on a face edge splits it at the cuts, which
  carries them, then erases the stretch with `HalfEdgeMesh::erase_edges`; what else of a border two joined faces shared
  stays as a line).
- The Stress Test study in a `.ddls` (its `stress` lines) is the viewer's own text with its own version
  (`daedalus-viewer/src/stressui/save.rs`): a change there leaves the `.ddls` version alone, and an older Daedalus opens the
  model without a study it cannot read. Version 2 finds a part inside groups by its path of instance numbers and writes a
  result's surface as shared corners, squares and each case's values at the corners (four significant digits); version 3
  writes the picked faces by their identities (`@` and the number for a face without one of its own: one of a group or
  component placed more than once in the part, `Scene::part_face_ids`), so a study saved before an edit finds its faces
  again; versions 1 and 2 wrote numbers, kept only on the shape they were picked on. A study is written in the oldest
  version that holds it (1: a part in the top level, no picks, no result; 2: no picks).
- A group's or component's paint (`Instance::paint`: Paint Bucket on it, `Model::paint_all`; Entity Info's colour
  picker, `Model::set_instance_color`, a drag one step as a layer's colour is, `Model::color_step`; its Clear and texture,
  `Model::set_instance_paint`, always a step of their own) shows on the faces and loose lines inside it with no colour of
  their own, the nearest painted instance round them winning and a Dynamic Component's Material before its own paint
  (`scene::Around::inside`); `Piece::paint` carries it and `Mesh::paint_unpainted` puts it on (the pieces,
  `Scene::flatten`, and in the viewer the open context's own faces, `Model::open_paint`). Paint Bucket's Alt+click picks
  up what shows (`tools::paint_shown`: on a closed group, the face of its pieces the mouse ray meets first, a hidden one
  too while View > Hidden Geometry is on). `.dskp` has it as an optional material at the end of an `i` line
  (`skp-convert` writes OpenSKP's `material_id` of the instance). Copy, Make
  Unique and undo keep it; Explode puts what showed (a Dynamic Component's Material first) on what showed it. A writer
  with no paint for a copy puts it on the faces: STEP a part for each definition, scale and paint, 3MF an object for each
  definition and paint; DXF writes it as the `INSERT`'s colour with what has none in a block BYBLOCK, and reads a block
  whose copies each give it one colour back as one painted component (`dxf::Built`); an `INSERT`'s own colour on a block
  that takes none and holds nothing of no colour is its paint too, which nothing shows. The DXF reader's block recursion
  (`context`, `insert`, `placed`, `read_block`) must fit 64 levels in a 1 MiB stack in a debug build
  (`a_deep_chain_of_dxf_blocks_is_refused_without_overflowing_the_stack`): what is made once a block is read goes in
  `Builder::define`, off that stack.
- 3MF: each group or component at the top is an object (a component's copies in one paint share it, each a build item
  with its transform; a mirrored copy or Dynamic Component is baked into its own), nested ones are written into it, the
  loose faces are one more object; paint as `basematerials`; Save writes the units shown (feet and inches as inches),
  Export and Open in OrcaSlicer millimetres.
- File > Export STEP for Fabrication is the exact exporter in `daedalus-sheet` (AP242); `daedalus-io/src/step.rs` is our own
  AP214 reader and writer (writes flat faces).
- STEP's curved faces (`daedalus-io/src/step/curved.rs`; B-splines in `step/nurbs.rs`, from Cox-de Boor): faces on cylinders,
  cones, spheres, tori, surfaces of revolution and extrusion, B-spline and offset surfaces are read as triangles on the true
  surface (24 segments a turn) with soft edges. Corners are found on the (u, v) plane, whole spheres and tori are cut open
  clear of their holes and loops (a cut never runs over a loop), and the triangles are a constrained Delaunay
  triangulation. A pair of loops round a surface's v (a torus's tube, a B-spline closed that way) is a band like a pair
  round the axis; a loop through the point a B-spline patch is gathered to (collapsed on a u side and a v side) goes round
  the patch's edge along the gathered sides. On a surface that closes on itself a loop's way round and the face's sense say
  which side of the loop the face is, but the face lies inside a loop marked `FACE_OUTER_BOUND` whichever way that loop
  runs (noted when it ran against the face), as on a plane. When the faces sharing that loop's edges run along them the
  other way, the shell settles it once read (`Reader::settle`): the face is the side its sense says (the larger side, as a
  sphere with one hole) when the shell then closes facing out of what it holds (into it when used turned); when it closes
  facing in, the face's sense is the fault (turned, kept inside the loop, noted); when it does not close, inside, noted.
  `RECTANGULAR_TRIMMED_SURFACE` and `CURVE_BOUNDED_SURFACE` are read on the surface they trim inside the face's loops; a
  face with no loops on a rectangular trim is the rectangle the trim keeps (in the base surface's parameter units: angles
  in the file's angle unit, lengths in its length unit), one with none on a curve-bounded surface, a trim of a trim or a
  trim whose units cannot be told is skipped. A B-spline face that cannot be made on its surface is made from its outline
  (noted); another curved face that cannot be made is skipped, with the reason. Loose B-splines of any degree come in as
  segments (`Curve::run`), their ends at the file's points there so curves that meet join; a B-spline's corners (a knot
  written as often as its degree, where the way in and the way out differ) are corners of its segments, on edges too. A
  face used turned (`ORIENTED_FACE`, a shell used turned) has its loops turned with it.

### The window on Linux
No system frame (Hyprland draws none): the menu bar is the title bar (drag to move, double-click to maximize, buttons at its
right end), the outer 6 px resize. Hyprland reports a floating window as maximized, so "maximized" also needs the window to
fill its screen (`frame::fills`). wgpu starts Vulkan only (OpenGL just when Vulkan finds no adapter): NVIDIA's EGL clean-up
after the Wayland connection closed crashed at every close; the window and GPU state are dropped before the event loop ends.

### Fabrication facts (SendCutSend, public guidelines)
Flat DXF: 1:1, inches preferred (mm fine if consistent), all cut geometry on one layer, closed paths, no
duplicate lines or stray points, text outlined, a line at the centre of each bend. Bent parts need 3D STEP
using the shop's own K-factor and radius; square bend reliefs. Unverified: whether a separate `BEND` layer
is accepted next to the cut layer.
