# Using Daedalus

The short version is the [README](../README.md).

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

![A 2 mm steel tray made in Daedalus: a jog across one end, a flange up on each long side and a round hole, with the Sheet Metal panel listing those steps](images/sheet-metal.png)

![The same tray shown flat in the model, with the Flat pattern tab: the blank's size, its bend lines and the bend table](images/sheet-metal-flat.png)

From the command line:
```sh
# L-bracket: 50 and 30 outside flanges, one 90 degree bend with 2.0 inside radius, 2 mm sheet
cargo run -p daedalus-app -- flatten bracket.dxf --thickness 2 --k 0.44 --width 40 50 90:2 30
```
Writes a 1:1 DXF with the outline on layer `CUT` and a line at the centre of each bend on layer
`BEND`. K-factor and bend radius come from your fabricator for the material and thickness.
Flange lengths are outside dimensions; use a negative angle for a bend down.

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

![An angle bracket in Stress Test: held under its base, pushed on the front of its upright, coloured from blue to red with the stress, the Stress Test panel showing the result and its colour scale](images/stress-test.png)

Tools > Stress Test: here a steel angle bracket is held under its base and pushed back on its upright with 2000 N. The
highest stress is at the foot of the upright, and the bend is drawn larger so it can be seen.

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

![The same house with a section plane cutting away its front half (taken before the cut was filled; the house is one solid, so the cut is now filled whole)](images/section.png)

A section plane cuts the model open to look inside; the cut is outlined and filled (closed loops filled in a colour chosen
under View > Section Fill). Placed inside an open group or component it cuts only that group (every copy of a component);
at the top level it cuts everything. Select takes a plane by its outline: Erase removes it, a double-click turns its cut on
or off, and its right-click menu has Reverse, Active Cut, Align View (looking square at it) and Create Group from Slice (a
group of the lines where it cuts). View > Section Planes and Section Cuts show or hide the outlines and the cutting, and
View > Active Cut picks which plane of the open context cuts; these display choices are remembered in settings.conf.

![The demo house in brick with a tiled roof, in the Shaded with Textures style](images/textured.png)

Paint Bucket paints colours or textures (any JPEG, PNG or BMP image, tiled across the face at a size set in Entity Info);
View > Shaded with Textures shows them. As in SketchUp, it paints a group or component too: its faces and loose lines with
no colour of their own show that paint (the nearest painted group's round them, when groups sit inside groups), while
what has a colour keeps it; copies of one component can each be painted their own, Explode puts the paint on what showed
it, and a file format that has no paint for a group writes it on those faces. Entity Info shows a selected group's or
component's paint and changes it (a colour, or one of the model's textures) or takes it off, and Alt+click picks up the
colour that shows under the mouse, inside a group or component too.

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
only starts with a file: none of its code is in Daedalus. File > Save As and File > Export write 3MF too (see [Format status](FORMATS.md#format-status)).
