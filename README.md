<p align="center"><img src="docs/icon.png" width="128" alt="Daedalus CAD icon"></p>

# Daedalus CAD

[![CI](https://github.com/Artifex-Technologies/Daedalus_CAD/actions/workflows/ci.yml/badge.svg)](https://github.com/Artifex-Technologies/Daedalus_CAD/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MPL--2.0-blue.svg)](LICENSE)

A SketchUp-style modeler in Rust, built from first principles (no code derived from other applications).

![A house and a shed drawn in Daedalus: painted walls and roof, windows and a door cut into the walls, a dimension and a text label](docs/images/house.png)

**How it is tested.** Every push runs CI on Arch Linux (formatting, clippy, then `cargo test` for the whole workspace) and
on Windows (build and test). The tests cover the modelling core (faces, push/pull, undo), the file formats (written and
read back), the sheet-metal flat patterns against numbers I worked out by hand, and the stress test and the heat solver
against the textbook formulas.

## Goals
One multi-purpose CAD tool: SketchUp-style 3D modeling for buildings and layouts, top-down 2D
drafting, and mechanical part design including sheet metal (flat patterns and bend lines for
laser/waterjet and bending services). SketchUp's tools and controls are the model for the UX.

## Layout
- `daedalus-core`: `Mesh` (interchange), `HalfEdgeMesh` (topology checks, normals, `split_face`,
  `push_pull`, `erase_face`), `Model` (document with atomic undo/redo), `sketch` (workplanes,
  rectangle, circle, polygon), `constraint` (sketches held in shape by constraints and dimensions, and their solver),
  `triangulate` (ear clipping for concave faces) and `scan` (3D scans: point clouds, their
  clean-up, a mesh made of one, lining one up with a model, how far it lies from it, and shapes fitted to it)
- `daedalus-io`: format importers/exporters behind `MeshImporter` / `MeshExporter`
- `daedalus-app`: CLI that prints mesh stats
- `daedalus-viewer`: the modeler (wgpu + egui). `cargo run -p daedalus-viewer [-- model.stl]`

## Using the modeler
Laid out like SketchUp: menus and toolbar on top, hints and the Measurements box at the bottom.

| Tool | Key | Use |
|---|---|---|
| Select | Space | click a face, an edge or a line (Ctrl adds, Shift toggles); drag a box: left to right takes what is wholly inside, right to left what it touches (Ctrl+Shift takes out); drag text to move it (text with a leader keeps its point); Delete erases it |
| Line | L | click corners; click the start point to close the loop into a face |
| Rectangle | R | two corners, or type `width,height` after the first |
| Circle | C | centre, then radius (click or type); type `24s` to set segments |
| Polygon | | centre, then radius; type `6s` to set sides |
| Push/Pull | P | click a face, move, click; or type a distance. Typing again right after re-does it. A face pushed onto another joins the solids there (a wall flush with an edge becomes one face with the wall below it; walls landing on each other lose the part they share); a wall pushed past the edge of what it stands on hangs over it, with a bottom face under the part past the edge; where it cannot go, the status bar says why while you drag |
| Eraser | E | click an edge, line or group (faces go through the right-click menu: Erase) |
| Orbit / Pan (Hand) / Zoom | O / H / Z | left-drag with the tool; Shift+Z zooms to extents |

- Mouse: middle-drag orbits, Shift+middle-drag (or right-drag) pans, the wheel zooms toward the cursor.
- Typing digits goes straight into the Measurements box; Enter applies, Esc clears or cancels.
- Points snap to endpoints and midpoints; lines lock to the red/green axes within 3 degrees.
  Shapes are drawn on the face under the first click, or on the ground.
- Camera menu: Top, Iso, Parallel Projection. Ctrl+Z / Ctrl+Y undo and redo.
- `I` inspects the solid, Tools > Repair Solid repairs it (`F` is Offset, as in SketchUp). Imports with non-manifold topology open read-only until repaired.
- Groups and components: select faces (a triple-click takes a whole object) and use Edit > Make Group, or Make Component
  (`G`). Double-click one to edit inside it (the rest fades); click outside it or press Esc to close it. Copies of a
  component change together; Edit > Make Unique separates one. Edit > Explode turns it back into loose geometry.
- Hide: select, then Shift+H, the toolbar's struck-through eye, right-click > Hide or Edit > Hide. Hidden faces, edges, groups
  and components are not drawn, picked, snapped to or exported (a `.ddls` keeps them). As in SketchUp, the Solid Tools still
  count a hidden face as part of its solid, and what they make keeps it hidden; a hidden group cannot be used by them. The
  Stress Test, too, tests a part whole, its hidden faces with it. View > Hidden Geometry shows everything hidden
  faded, inside closed groups too (a click there picks the group), and lets you pick what is hidden in what is open
  (right-click, Unhide). Edit > Unhide > All shows everything hidden in what is open again, as one undo step; as in
  SketchUp, what is hidden inside a closed group stays hidden until you open the group and unhide it there.
- Layers (View > Layers): add, rename and delete layers (what is on a deleted one moves to Layer0, which cannot be renamed or
  deleted), switch each on or off, and pick the current layer, which new faces, lines, groups and components go on. Pick a
  row and "Move selection here" puts the selected faces, edges, groups and components on it. What is on a layer that is off is
  hidden as Hide hides it (not drawn, picked or snapped to, still part of its solid for the Solid Tools and the Stress
  Test; `.ddls`, DXF and STEP keep it, on its layer switched off, and other formats leave it out) but View > Hidden Geometry
  does not show it; a group or component on a layer that is off cannot be opened, and one open is
  closed when its layer goes off. Each layer has a colour (the swatch on its row); View > Colour by Layer (or the switch
  in the panel) draws every face in its layer's colour, and what is on Layer0 inside a group in the group's layer's colour,
  as SketchUp's Color by tag. A face Push/Pull moves or stretches keeps its layer, as does an edge it stretches, in both
  pieces where it is cut (a block's foot pushed past the edge of the slab under it), and so does a face it cuts in two
  along edges that were there (the slab's top, where that foot is pushed right across it), Layer0 too; a part of a face a
  push turns round (the bottom of a block hanging over) is new. A face made from another (the Solid Tools, Follow Me, Offset,
  Add Detail, a shape drawn on a face) is on that face's layer; other new faces go on the current layer. What a Solid
  Tool makes is on the layer of the solid it is made from (the first one picked; for Subtract and Trim the one cut), as
  in SketchUp; made from solids on Layer0, it goes on the current layer as other new things do. What
  Explode and Mirror bring out keeps its layer, Layer0 too, and its colour, and so do both pieces of a line cut in two;
  a copy of something on a layer other than Layer0 stays on that layer. Scenes (View > Scenes) save the camera, the layers that are on and the display style under a name, and show as
  tabs along the top of the view: click one (a tab or a row) to go to it, Update saves the present view over it (also on a
  tab's right-click menu), Rename and Delete. Every one of these is an undo step but going to a scene, which, as in
  SketchUp, is not: undo and redo leave the layers as the scene set them, and a step that only switched layers, which
  would now change nothing, is dropped.
- Mirror (SketchUp's Flip; the Mirror tool in the toolbar and the Tools menu, or Edit > Mirror): select faces, loose lines,
  groups or components, then click any face to flip them across its plane (a face of what is being edited, of a closed group,
  or outside the open group), or press the Right, Left or Up arrow key, or pick Edit > Mirror > Flip or Copy, for the red,
  green or blue plane through the middle of the selection. Ctrl copies; with nothing selected the tool's first click selects.
  The faces' winding is turned round with the flip, so a mirrored solid is still a closed solid facing outward; a group or
  component is flipped by its transform, so its copies elsewhere do not change, and a flipped Dynamic Component stays flipped
  when its attributes place it again (RotZ turns it, the mirror image kept).
- Chamfer and Fillet (Tools menu and toolbar): click the edges of a closed solid (flat faces; Select picks edges too; a click
  on a picked edge lets it go), then type the distance across the faces, or the radius, and press Enter: one undo step. A
  chamfer is one flat cut; a fillet is a rounded strip of equal segments (the Measurements box takes `12s` for the
  segments, 8 to start), recognised as an arc on the end faces, with soft edges across it so it shades smooth. Convex edges lose
  material, concave edges gain it. Faces may have openings (the cut must stay clear of them), and the rim of an opening
  rounds like any edge. Two picked edges that meet at a corner join where their strips cross: in a mitre where the corner
  looks the same from both (a block's corner, a prism's top, the inside corner of an L), and where it does not (a
  hexagonal prism's top edge with the upright edge under its end) the taller strip runs on across the other's face to the
  edge left sharp; two that run straight on through a corner (a face split by a line there) are one strip. An edge that
  ends on a strip made before meets it in a mitre when the size and segments match. All three edges at a corner, picked
  together, end in a triangle (chamfer) or a piece of a ball of the fillet's radius that bulges out all over, so filleting
  every edge of a block makes a rounded box. One edge ending where more than three edges meet (a pyramid's apex, a corner
  with a line drawn from it across a face) ends on all the faces across its end, and the edges between them are cut back
  where it crosses them; so a third edge chamfered after two were mitred one at a time ends in a point where the three
  cuts meet (a fillet there is refused: pick all three together for the ball corner). The strips and corners take the
  paint, layer and Hide state of the faces beside them, and an edge cut back where a strip begins keeps its own layer,
  colour, Hide state and softness. Several edges ending where more than three meet, edges at a corner that do not all
  stick out or all go in, faces that are not flat and a size too large for the faces are refused with the reason.
- Trim and Extend (Tools menu and toolbar), on lines and on the edges of faces: Trim takes the stretch of a line or edge
  between the crossings either side of your click away (back to the line's end where nothing crosses that side) as the
  Eraser takes it: an edge takes the faces it bounded with it, or joins the two faces either side when they lie in one
  plane (the rest of a line that split a face stays on it as a line), and what is left keeps the line's colour, layer and
  Hide state. Extend lengthens the end of a line or edge nearest your click to the first line or edge it would meet,
  drawn as a line is: across a face it splits it, and it closes the face that completes. A line drawn in two goes counts
  as one; both are one undo step, and say why when there is nothing to trim back to or nothing ahead, or when the faces
  either side of an edge could not become one face.
- Move copies when Ctrl is tapped during the move; type `x5` right after for five copies in a row, or `/5` to divide the
  distance.
- Text: click what it points at, then where it goes, and type; Enter starts a new line, and a click away (or Ctrl+Enter)
  finishes. Clicked in empty space it makes screen text, fixed to the view. Drag either kind with Select or Move to move it,
  or click it with Move and click where it goes (one undo step; Esc puts it back); text with a leader moves its words and
  keeps its point, and its words stay by the mouse when the view is turned or zoomed meanwhile. With nothing selected, Move
  lights the text under the mouse, not the face or group behind it; with a selection, Move moves the selection from
  wherever it is clicked, text or not. 3D Text: type the words, height and depth, then click a face or the ground. Axes:
  pick a new origin, red and green direction; Tools > Reset Axes.

## Solid inspector
Checks whether a model is a valid solid (open borders, non-manifold edges, flipped or inverted
faces, duplicate and zero-area faces, tangled faces (a face crossing or folding back on itself, or an opening crossing or
outside its outline or inside another opening; a sliver thinner than the tolerance is not one), short edges, stray
vertices, stray lines) and repairs what it can: welds
vertices within the tolerance, fills holes (including two holes meeting at a corner and holes that are not flat),
takes out fins and internal faces that make an edge non-manifold, and keeps loose lines (they may be a drawing not finished
yet), paint, hidden faces and layers. Where only real solid faces meet at an edge (two solids touching along it) nothing is
guessed away: the inspector reports it. A tangled face is left as it is too (no fix is clear), and reported.
```sh
cargo run -p daedalus-app -- inspect model.stl                 # report; exit code 1 if not a solid
cargo run -p daedalus-app -- inspect model.stl --fix fixed.stl # repair and write
```
In the viewer press `I` to inspect (problem faces turn red) and use Tools > Repair Solid to repair. Entity Info shows the
volume and surface area of a selected group or component that is a closed solid (`daedalus_core::props` also gives its
centre of mass and, at a density, its mass).

## Sheet metal flat patterns
Tools > Sheet Metal makes a part of a face; the Sheet Metal panel lists its flanges, folds, jogs and holes, shows it bent or
flat in the model, and its Flat pattern tab shows the blank with its bend lines and bend table.

![A 2 mm steel tray made in Daedalus: a jog across one end, a flange up on each long side and a round hole, with the Sheet Metal panel listing those steps](docs/images/sheet-metal.png)

![The same tray shown flat in the model, with the Flat pattern tab: the blank's size, its bend lines and the bend table](docs/images/sheet-metal-flat.png)

From the command line:
```sh
# L-bracket: 50 and 30 outside flanges, one 90 degree bend with 2.0 inside radius, 2 mm sheet
cargo run -p daedalus-app -- flatten bracket.dxf --thickness 2 --k 0.44 --width 40 50 90:2 30
```
Writes a 1:1 DXF with the outline on layer `CUT` and a line at the centre of each bend on layer
`BEND`. K-factor and bend radius come from your fabricator for the material and thickness.
Flange lengths are outside dimensions; use a negative angle for a bend down.

## Building on Arch Linux
```sh
sudo pacman -S --needed base-devel git rustup vulkan-icd-loader mesa libxkbcommon wayland libx11 libxcursor libxrandr libxi
# plus a Vulkan driver for your GPU: vulkan-radeon, vulkan-intel or nvidia-utils
rustup default stable
cargo run -p daedalus-viewer
```
**On Labyrinth OS** Daedalus CAD is in Agora, the app store (Create > 3D & CAD): one click installs the signed build from
Labyrinth's package repository (`daedalus-cad-git`: `daedalus` and `daedalus-cli`, with the application-menu entry and icon from
`packaging/`), and Agora's updates keep it current.

To install it for your user (binary in `~/.local/bin/daedalus`, plus an application-menu entry and icon):
```sh
packaging/install.sh              # run again after `git pull` to update
packaging/install.sh --uninstall
```
winit loads the X11/Wayland libraries at runtime, so the viewer runs on either session type.
The workspace is pure Rust with no C build dependencies beyond a linker (`base-devel`).
CI (`.github/workflows/ci.yml`) builds and tests on Arch and Windows.

## What it does
Behavior targets come from the publicly documented feature set of other free modelers
(for example IngeTrazo, GPL-3.0). Daedalus is designed and written independently;
no source from those projects is used.

- Drawing: line, rectangle, circle, polygon, arc; edge splitting of faces; inference and axis locks
- Value-box entry of exact lengths; repeat-last-command
- Modify: move, rotate, scale, offset, follow-me, eraser
- Groups and components (shared definitions)
- Materials and styles, edge rendering, section planes
- Solid operations (Solid Tools; Outer Shell, Union and Intersect take a selection of any number of solids; Subtract, Trim and Split take two at a time) and a watertightness guard (Solid Inspector)
- Native save format; SKP read through `skp-convert` instead of the SDK
- Sheet metal in the model and STEP export; flat patterns to DXF
- Text tool: text pointing at a place in the model, or, clicked in empty space, screen text fixed to the view (kept in the `.ddls`, drawn over the view, in no exported geometry, moved by dragging it); either may run over several lines
- 3D printing: 3MF export and a print check (bed size, filament, overhangs, thin walls), then on to OrcaSlicer
- Stress testing (linear static FEA): solid parts of cubes, flat sheets and thin plates of shell elements, and several load cases per run with a picker to show each; the study (of a part in the top level or inside groups) and each case's last result are saved in the `.ddls`, the results' surfaces compactly, and drawn again on opening (marked old when the part has changed; the faces picked are found again by their identities). When CalculiX (`ccx`) is installed, the panel also runs the same cubes in it (Run in CalculiX, its result shown like our own) and exports the study as a CalculiX input deck to run elsewhere (both with Run's limits on the number of cubes); without it those buttons are not there
- Constraints and dimensions (in the core so far; the modeler has no sketch tools for them yet, and a `.ddls` does not keep sketches): sketches of points, lines, circles and arcs on a workplane, held in shape by coincident, horizontal, vertical, parallel, perpendicular, equal, tangent, point-on-a-line or circle and fixed constraints and by driving dimensions (distance, length, radius, angle) whose values may be formulas of named parameters (`width/2`, with the Dynamic Components' formulas). Every edit (a dimension or parameter changed, a point dragged) solves the sketch again with the least movement, by our own damped least-squares solver; a constraint that conflicts is refused and named, with the sketch left as it was, and a report says how many degrees of freedom are left, what is still free to move and which constraints are redundant. A solved sketch gives loose lines, its arcs and circles as segments that are recognised as arcs and circles again
- 3D scans (in the core so far; the modeler does not show point clouds or offer these steps yet): point clouds read from PLY, XYZ and PTS files, cropped to a box, cleared of the table the object stood on (the plane holding the most points, found by RANSAC) and of outliers (points much farther from their nearest neighbours than the rest), thinned to one point per cell of a voxel grid, given normals (fitted to each point's neighbours and turned to agree across the surface) and made a mesh by ball pivoting (Bernardini et al. 1999), our own implementation from the paper; lined up with a model from three or more matching points picked on each (Horn's closed form) and then closely by iterating closest points (ICP, point to plane); compared with the model to check a printed or machined part against its design (each point's signed distance to it, coloured by tolerance bands: within, above, below, out of range; with the max, min, mean, median, RMS and the share within tolerance); and a plane, a sphere or a cylinder fitted to chosen points and made a face or a solid to start a model from

Known limitations: no sheet layouts with vector PDF/DXF output.

![An angle bracket in Stress Test: held under its base, pushed on the front of its upright, coloured from blue to red with the stress, the Stress Test panel showing the result and its colour scale](docs/images/stress-test.png)

Tools > Stress Test: here a steel angle bracket is held under its base and pushed back on its upright with 2000 N. The
highest stress is at the foot of the upright, and the bend is drawn larger so it can be seen.

## Format status
| Format | Status | Notes |
|---|---|---|
| STL, OBJ | import + export | hand-written parsers; neither says which way is up, so File > Up axis for OBJ and STL turns a Y-up file to Z-up on opening (Z up is the default), and Save writes a file opened that way back Y-up; STL's corners closer than a millionth of the model's size are welded into one vertex on import (a triangle that collapses is left out) |
| DXF | import + export | ASCII and binary. Reads `3DFACE`, polyface and polygon meshes, `SOLID`, `TRACE` and `HATCH` (its boundary as a face, islands as holes), `LINE`, `ARC`, `CIRCLE`, `ELLIPSE`, `SPLINE` (control points, knots and weights, or fit points: the cubic through them that CAD programs draw, its knots at the lengths of the chords, along the end tangents when given, else with no bend at its ends), `LWPOLYLINE` and `POLYLINE` (bulges too; curves as segments, which are one arc or circle again where they are one), and `BLOCK`s placed by `INSERT` (scale, rotation, extrusion direction, and rows and columns of copies) as components (anonymous ones, `*`, as groups); `TEXT`, `MTEXT` and shown `ATTRIB`s as text, aligned and linear `DIMENSION`s as dimensions (other kinds, and one with its own text, drawn from their block), `POINT` as a guide point and `XLINE` and `RAY` as guide lines; `$INSUNITS` sets the scale and the units shown; a drawing that names none follows `$MEASUREMENT` (inches or millimetres), and one with neither opens in metres and says so. Points closer than a billionth of the size of what the lines and faces span (far from the origin, a hundred-billionth of their distance from it) are one, so the end of an arc meets the line drawn to it. Faces and lines take their colour: the true colour (420), else the colour number (62) by the AutoCAD Colour Index (7, white or black by the background, is none), BYLAYER the layer's, BYBLOCK the colour of the `INSERT` placing the block (each copy shows its own: a block taking a colour from what places it, by BYBLOCK or by BYLAYER on layer 0, opens as one component, each copy painted the colour it gives it, which what takes it shows, as a painted component in SketchUp; a nested block's copy that takes its colour from the copy around it shows that one's paint, and an `INSERT`'s own colour on a block that takes none is its copy's paint too when nothing in the block is of no colour, though nothing shows it. Only where a copy takes two different colours, or the block also holds lines or faces of no colour that the paint would cover, does the block open as one component for each set of colours, `B`, `B#2` and so on, and a note says why; up to a million vertices, faces, lines and copies placed in all, past which a copy shows the first one's and a note says so); a polyface mesh's face record with a colour of its own gives its face that colour. Every entity goes on the layer it names, as a layer of the model (layer `0`, or one named Layer0 in any case, is Layer0; layers frozen or off in the LAYER table come in switched off), and written back on it, with a layer table (a layer switched off is written off, with what is on it; each layer's colour as its true colour, read back too). Faces are joined again across invisible edges (`3DFACE` edge flags, a polyface mesh's negative indices): pieces in one plane become one face, holes too, and an edge between faces at an angle is a soft edge. Every other entity (ACIS solids such as `3DSOLID` and `REGION`, leaders, images...) is named in a message on opening, with how many, and a line lying on one on another layer is read once, on the first one's layer, and noted. Writes each face as one `3DFACE` (a triangle or a convex quad) or as triangles whose edges inside it are invisible (soft and hidden edges invisible too), in its colour (the true colour, 420, and the nearest colour number, 62, a grey's the nearest grey; a face with no paint is colour 7, not its layer's), so a DXF saved and opened again has the same faces; loose arcs and circles as `ARC` and `CIRCLE` with their own centre, radius and angles, each number to the digits rounding leaves it (an arc of three segments that a line meets at an end is placed from that end, its centre to the last digit when no tidier one puts the end there), and the same numbers when saved again (they open again with a segment every 7.5 degrees, at least three), other loose lines as `LINE`, each line, arc and circle in its colour (one with none is colour 7, not its layer's; a face edge's own colour is left out, and named); components as named `BLOCK`s and groups as anonymous ones placed by `INSERT`s, each `INSERT` in its copy's paint and what has no colour in a block BYBLOCK, so each copy shows its paint in other programs too and opens again as the same painted component (each opens as what it was; one placed with a shear or an uneven scale, and a Dynamic Component, as its geometry, its paint on what has none); text notes as `TEXT`, one per line (without the leader) and dimensions as aligned `DIMENSION`s with their `*D` block, text 1/50 of the model's largest side high; what Hide hides is left out, and named. Save writes the lengths in the units shown (feet and inches as feet) with their `$INSUNITS` line, so a drawing in inches stays in inches |
| GLB, glTF (glTF 2.0 binary, and the JSON form with the buffer embedded as a data URI) | export | triangles, one primitive per paint colour (`baseColorFactor`), loose lines as lines (in one colour); flat normals, except that faces joined by soft edges share the average of their face normals at those vertices (smooth shading along soft edges only); Y-up and metres, as glTF is (the model is turned from Z-up on the way out); textures are not written |
| DAE | import + export | triangles, polylist, polygons; nodes place each geometry (`matrix`, `translate`, `rotate`, `scale`, `lookat`, `skew`, nested nodes, `instance_node`); an `instance_controller` shows a skin's mesh in the pose it was bound in (its bind shape matrix) and a morph's base mesh; a face takes its material's diffuse colour, or the average colour of its diffuse texture's image when that is a PNG, JPEG, TIFF, BMP, TGA, DDS (DXT1, DXT3 or DXT5) or PSD (an 8-bit RGB or greyscale composite) file in the model's folder or a folder inside it (a file with no visual scene is read geometry by geometry, painted by the first `instance_geometry` that binds materials to it); `<unit meter>` scales to metres and `<up_axis>` (Y_UP, the COLLADA default, or X_UP) is turned to Z-up. Opening one names what is not read: joints and weights, morph targets, animation, the textures themselves, and textures in other slots than diffuse (specular, bump and so on) |
| JPEG/PNG/TIFF/BMP/DIB/TGA/DDS | load | `image` crate (DDS: DXT1, DXT3 and DXT5 blocks) |
| PSD | load | flattened composite only, 8-bit RGB or greyscale, with its transparency when the layer count says the composite has one (`psd` crate, the file checked first) |
| PDF | not supported | `pdfium-render` needs the pdfium library at runtime |
| FBX | import (optional) | meshes, FBX 7.x binary or text, behind the cargo feature `fbx` (`cargo build -p daedalus-viewer --features fbx`; off by default so the plain build stays lean). Reads each mesh's vertices and polygons, placed by every model it is connected to and that model's parents (translation, rotation in its rotation order, scaling, pre- and post-rotation, pivots and offsets as the FBX SDK documents them, the parent's scale taken the way the model's `InheritType` says (RrSs, the default, RSrs or Rrs, as the SDK's documentation computes them; a model taking the scale of a sheared or negatively scaled parent (a mirrored one, say) by RrSs or Rrs is named on opening, as the documentation does not say how the SDK takes such a parent's turn apart from its scale), and the geometric offset), scaled to metres by the file's unit; a face takes the diffuse colour of the material its polygon names, or the average colour of its diffuse texture's image when that is a PNG, JPEG, TIFF, BMP, TGA, DDS (DXT1, DXT3 or DXT5) or PSD (an 8-bit RGB or greyscale composite) embedded in the file, or a file in the model's folder or a folder inside it (a TGA, whose bytes do not say what they are, known by its file's name; an image several textures show is read once). The file's own axes (`UpAxis`, `FrontAxis`, `CoordAxis` of its global settings, left-handed ones mirrored) turn it to Z up when it names them, and File > Up axis ("The file's own" to start with, or Z up or Y up) overrides it, as it does for OBJ and STL. Opening one names what is not read: animation (the model is read as it stands), skins and blend shapes, the textures themselves, layered textures and textures on other properties than the diffuse colour (of the materials a model shows), NURBS and other geometry. The installer (`packaging/install.sh`) builds with it, and so does Labyrinth OS's package (`daedalus-cad-git`, in Agora). The binary form is read with the pure-Rust `fbxcel` crate (MIT or Apache-2.0), the text form by our own reader |
| Daedalus (`.ddls`) | open + save | native, keeps everything: plain text, versioned (version 6 holds sheet-metal parts; version 7 records the units lengths are shown in when they are not metres, and opening the file shows them again; version 8 records what is hidden; version 11 records layers, what is on them and the saved scenes; version 12 records each face's identity, which stays with it through edits; version 13 records a layer's colour when it is not the one it was given; version 14 the colour of a line that has one of its own, as one read from a DXF; version 15 the paint of a group or component); `.daedalus`, its earlier name, still opens and saves under its own name |
| SKP | import | through `tools/skp-convert` (OpenSKP, installed apart), which writes `.dskp` for Daedalus to read |
| STEP (`.step`, `.stp`) | read (flat and curved faces) + write | what new models are saved as. AP214, our own reader and writer (`daedalus-io/src/step.rs`, from the standard): every face a plane with its holes, closed shells as solids and the rest as surfaces, loose lines as wireframe, soft edges in an invisible "Soft edges" layer, groups and components as an assembly (each written once; a painted copy a part of its own for each paint, the paint on its faces with none, and named), colours, units, and the model's layers as STEP's own (each a presentation layer listing its faces, edges, loose lines and copies, a copy by where it is placed so copies of one part can be on different layers; its colour in its description; a layer that is off made invisible, with what is on it, and read back so; a layer with nothing on it is left out, and named); scenes are left out, and named, and what Hide hides is left out. Layers from other programs are read too (one named Layer0 is Layer0). Faces on cylinders, cones, spheres, tori, surfaces of revolution and extrusion, B-spline surfaces (rational too) and offset surfaces are read as triangles on the true surface with soft edges between them (circles stay circles, B-spline edges in as many segments); whole spheres and tori, holes across a surface's seam, rings round a torus's tube, B-spline patches gathered to a point, faces on trimmed surfaces and the larger side of a sphere with one hole (when the shell round it closes facing out) are read too, and loose B-spline curves of any degree, their corners kept. A B-spline face that cannot be made on its surface is made from its outline only, and other surfaces are named, not read yet. File > Export STEP for Fabrication writes sheet-metal parts exact (AP242, `daedalus-sheet`) |
| PLY | import | ASCII and binary (little and big endian), read from Paul Bourke's description of the format: a file with faces opens as a mesh, each face painted its own colour or the mean of its corners' colours (vertex normals, and elements other than vertices and faces, are not kept); a PLY of points only is a point cloud, which the core reads with its colours and normals (`daedalus_io::read_point_cloud`) and the modeler does not open yet. Save writes a scan opened as a mesh beside it as STEP |
| XYZ, PTS | read as a point cloud | text, a point per line: `x y z`, then a colour (`r g b`, 0 to 255 or 0 to 1) or a normal, or (PTS) `intensity r g b`, a count line before each scan; in metres; decimal commas are read too. Read by the core (`daedalus_io::read_point_cloud`); the modeler does not open point clouds yet |
| CalculiX input deck (`.inp`) | export (Stress Test panel, when `ccx` is installed) | the study's cubes as C3D8I bricks (nodes numbered from 1 in the grid's order), the material, the support faces' nodes held (`*BOUNDARY` on the set SUPPORTS) and a static step for each load case: its loads as forces at the nodes (`*CLOAD`), the part's own weight as `*DLOAD` `GRAV`; units m, N, Pa, °C. A study's sliding supports and temperatures, which the panel does not set yet, are written too: a sliding support's nodes held only in the direction across its face, a temperature (one for the whole part, or a heat study's at each node) as `*TEMPERATURE` with the material's expansion (`*EXPANSION`) and the part starting at the study's reference temperature (`*INITIAL CONDITIONS`). Run in CalculiX reads `ccx`'s text results (`.frd`: displacements and stresses at the nodes, the stress the part carries, its thermal strain taken off, as our own) back onto the part |
| DWG | not supported | LibreDWG is GPLv3, so isolate in an optional crate |
| F3D/F3Z/CAM360 | blocked | no public spec; use STEP instead |
| RBZ | not supported | needs a reimplementation of the public SketchUp Ruby API |

## Coplanar faces
As in SketchUp, neighbouring faces that lie in one plane are one face: pushing a face of a solid again leaves no seam, and
Repair (Tools > Repair Solid) turns an imported mesh's triangle pairs back into the faces they were drawn as; a face that was
hidden, painted or on a layer stays so. Tools > Merge Coplanar Faces does
it by hand. Faces that together go round an opening become one face with that opening (a block's wall pushed out past the
slab's edge and back again leaves the slab's top one face round the block's foot). Faces of different paint, Hide or layer
stay apart, and a group whose border passes a corner twice is left as it is. Erasing the edge between two faces in one
plane joins them, as in SketchUp, round any opening the two make together and whatever their paint, Hide or layer (the
joined face keeps one face's).

## Toolbar
Icons in SketchUp's manner (a pencil for Line, a red box with an arrow for Push/Pull, the red and green orbit arrows), each
with its name and shortcut on hover. View > Toolbar puts the toolbar across the top or down the left side; the choice is
remembered.

## Units
The Units menu shows and takes lengths in millimetres, centimetres, metres, inches, or feet and inches (to 1/16"). A bare number
is in the chosen unit; a unit written after it always wins, so `300mm`, `1.2m`, `6"`, `4'` or `4' 6 1/2"` work whatever is shown.
The choice is remembered (`~/.config/daedalus/settings.conf`). The model itself is kept in metres.

![The same house with a section plane cutting away its front half (taken before the cut was filled; the house is one solid, so the cut is now filled whole)](docs/images/section.png)

A section plane cuts the model open to look inside; the cut is outlined and filled (closed loops filled in a colour chosen
under View > Section Fill). Placed inside an open group or component it cuts only that group (every copy of a component);
at the top level it cuts everything. Select takes a plane by its outline: Erase removes it, a double-click turns its cut on
or off, and its right-click menu has Reverse, Active Cut, Align View (looking square at it) and Create Group from Slice (a
group of the lines where it cuts). View > Section Planes and Section Cuts show or hide the outlines and the cutting, and
View > Active Cut picks which plane of the open context cuts; these display choices are remembered in settings.conf.

![The demo house in brick with a tiled roof, in the Shaded with Textures style](docs/images/textured.png)

Paint Bucket paints colours or textures (any JPEG, PNG or BMP image, tiled across the face at a size set in Entity Info);
View > Shaded with Textures shows them. As in SketchUp, it paints a group or component too: its faces and loose lines with
no colour of their own show that paint (the nearest painted group's round them, when groups sit inside groups), while
what has a colour keeps it; copies of one component can each be painted their own, Explode puts the paint on what showed
it, and a file format that has no paint for a group writes it on those faces. Entity Info shows a selected group's or
component's paint and changes it (a colour, or one of the model's textures) or takes it off, and Alt+click picks up the
colour that shows under the mouse, inside a group or component too.

## SketchUp files
SketchUp models (`.skp`) open with File > Open, groups and components kept (a painted one keeps its paint), through the
`skp-convert` helper (see the notices below). Here a house modelled in SketchUp, opened in Daedalus:

![A two-part house modelled in SketchUp, opened in Daedalus with its walls, rooms and roof](docs/images/sketchup-import.png)

## Saving
Files are meant to be shared, so they should not need Daedalus to be opened. File > Save (Ctrl+S) keeps the format a model
was opened in when Daedalus writes it (STEP, `.ddls`, OBJ, STL, DAE, DXF) and saves over the file, with no dialog: the new
file is written beside the old one and takes its place only when it is whole and on the disk, so a full disk, a crash or a
power cut never costs the model saved before. A `.daedalus` file is saved back under its own name. A new model asks where,
with STEP chosen to start with; `.ddls` (keeps everything), OBJ, STL, DAE, DXF, glTF and 3MF are offered too. A SketchUp
model (`.skp`, or `.dskp`) is saved beside itself as STEP,
never over the `.skp`, and so are a PLY scan and a STEP file Daedalus read only in part (surfaces it does not read); after that, Save goes to the file
chosen. When the format cannot hold everything, a notice says what was left out (STEP: notes, textures, Dynamic Component
formulas, sheet-metal steps, scenes, empty layers; STL: groups and components, colours, lines, the faces' shapes, the unit, and so on), with a
button to save a full `.ddls` copy beside it too. File > Export STEP for Fabrication is something else: exact solids for a
shop (sheet-metal parts with true bends), leaving out what is not a closed solid.

`.ddls` is Daedalus's own file: plain text (`v x y z` per vertex, `f` and vertex numbers per face) with a version on the
first line, so it is readable, diffable and kept bit-exact. It holds lines, colours (of faces, and of lines that have their
own), groups and components, guides, dimensions, text, the section plane, the drawing axes, textures, Dynamic Components and
sheet-metal parts. Opening a STEP file takes its length unit; what Daedalus does not read yet (some surfaces) is named in a notice. Open, Save As, Import
(STEP, STL, OBJ, DXF, DAE, PLY) and Export use the desktop's own file dialog (Minos on the Yggdrasil desktop), or a file browser
built into the window where there is none. The title shows a dot while there are unsaved changes, and New, Open, Import or
closing the window asks before throwing them away.

The demo models in these pictures are drawn by `cargo run -p daedalus-io --example demo_models -- FOLDER`, and the bracket
and the tray by `cargo run -p daedalus-sheet --example feature_models -- FOLDER`, with the same calls the tools make.

## 3D printing
File > 3D Print opens a panel that checks the model for a 3D printer, as it prints (what is shown, groups and components in
place, its lowest point on the bed):
- the bed: a short list of common printers' build sizes, or another size typed in; the model fits it as it lies, turned a
  quarter, or not at all;
- its volume, and for a filament (PLA, PETG, ABS, ASA or TPU, 1.75 mm) its mass and the length of filament it takes, printed
  solid (a slicer's infill makes both less);
- overhangs: faces looking down that lean out further than an angle from upright (45 degrees to start with), except those
  lying all over on the bed or on the top of another group or component;
- thin walls: faces where the part behind them is thinner than a size (0.8 mm to start with, two lines of a 0.4 mm nozzle),
  measured by casting rays into the part from points spread over each face.

Each group or component is checked as a part of its own, not joined to the others. A part standing on another does not
overhang where it stands, but where two overlap the overlap counts twice in the volume, mass and filament, a face inside the
other part is found as an overhang or a thin wall as it would be on its own, and a wall made of two parts side by side is
measured part by part.

While the panel is open and Show on the model is ticked, overhangs are painted orange on the model and thin walls violet;
that paint is only shown, never part of the model. After an edit the panel says the model changed, and Check again checks
it anew. When OrcaSlicer is installed (`orca-slicer` or `OrcaSlicer` in the PATH, or its flatpak
`io.github.softfever.OrcaSlicer`), Open in OrcaSlicer writes the model as 3MF in millimetres into `~/.cache/daedalus/print`
and opens it there; without OrcaSlicer the button is not shown. OrcaSlicer (AGPL-3.0) is a program of its own that Daedalus
only starts with a file: none of its code is in Daedalus. File > Save As and File > Export write 3MF too (see Format status).

## Version

`VERSION` is Daedalus's own version (1.1.0 since 2026-12-16; 1.0.0, its first numbered release, came on 2026-11-11); its package is `daedalus-cad-git` `VERSION-<build number>`. How the numbers work and how to make a release: [Labyrinth_OS docs/VERSIONING.md](https://github.com/Artifex-Technologies/Labyrinth_OS/blob/main/docs/VERSIONING.md).

## Artifex Ecosystem

| Repository | What it is |
| --- | --- |
| [Labyrinth_OS](https://github.com/Artifex-Technologies/Labyrinth_OS) | privacy- and security-first Linux distribution (CachyOS-based), made for gaming too |
| [LykanOS](https://github.com/Artifex-Technologies/LykanOS) | the security edition, built on the same desktop and tools |
| [Yggdrasil](https://github.com/Artifex-Technologies/Yggdrasil) | the desktop environment both systems use (panel, Settings, Agora, Minos, the compositor) |
| [Sarina](https://github.com/Artifex-Technologies/Sarina) | optional local AI assistant that runs on this computer |
| [Heimdall](https://github.com/Artifex-Technologies/Heimdall) | the security agent: watches the computer, its network and Sarina |
| [Limbo](https://github.com/Artifex-Technologies/Limbo) | disposable sandboxes for apps, Windows programs and untrusted files |
| [Kairos](https://github.com/Artifex-Technologies/Kairos) | frame generation for games (a Vulkan layer) |
| [Argus_App](https://github.com/Artifex-Technologies/Argus_App) | desktop console for the Flipper Zero (a qFlipper fork) |
| [Argus_Firmware](https://github.com/Artifex-Technologies/Argus_Firmware) | Flipper Zero firmware fork |
| [Daedalus_CAD](https://github.com/Artifex-Technologies/Daedalus_CAD) | **this repository**: 3D modelling and CAD (SketchUp-style) |
| [Icarus](https://github.com/Artifex-Technologies/Icarus) | vehicle diagnostics and tuning |

## Notices

SketchUp models (`.skp`) open through the `skp-convert` helper (`tools/skp-convert`), which reads them with
[OpenSKP](https://github.com/iamahsanmehmood/openskp) (MIT, Ahsan Mehmood); OpenSKP is installed apart from Daedalus and
not part of its build.

3D Text draws its letters from Ubuntu Light, the font the egui toolkit already carries (via `epaint_default_fonts`), under
the Ubuntu Font Licence 1.0, which allows it to be embedded and shipped with a program; its outlines are read with
`ttf-parser` (MIT/Apache-2.0).
