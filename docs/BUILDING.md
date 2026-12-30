# Building, testing and the parts of Daedalus

The short version is the [README](../README.md).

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

## How it is tested

Every push runs CI on Arch Linux (formatting, clippy, then `cargo test` for the whole workspace) and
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

## Version

`VERSION` is Daedalus's own version (1.1.0 since 2026-12-16; 1.0.0, its first numbered release, came on 2026-11-11); its package is `daedalus-cad-git` `VERSION-<build number>`. How the numbers work and how to make a release: [Labyrinth_OS docs/VERSIONING.md](https://github.com/Artifex-Technologies/Labyrinth_OS/blob/main/docs/VERSIONING.md).
