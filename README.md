<p align="center"><img src="docs/icon.png" width="112" alt="Daedalus CAD icon"></p>

<h1 align="center">Daedalus CAD</h1>

<p align="center">Draw it like in SketchUp, bend it out of sheet metal, test whether it holds, and print it.</p>

<p align="center">
  <a href="#try-it">Try it</a> ·
  <a href="docs/GUIDE.md">Every tool</a> ·
  <a href="docs/FORMATS.md">Files and formats</a> ·
  <a href="docs/BUILDING.md">Build it</a>
</p>

<p align="center">
  <a href="https://github.com/Artifex-Technologies/Daedalus_CAD/actions/workflows/ci.yml"><img src="https://github.com/Artifex-Technologies/Daedalus_CAD/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-blue.svg" alt="License"></a>
</p>

<p align="center"><img src="docs/images/window.png" width="860" alt="A house and a shed drawn in Daedalus, with windows and a door cut into the walls, a dimension, and a text label"></p>

One tool for buildings, layouts, and parts for a workshop. If you know SketchUp, you know the tools and the keys.
**Your files open elsewhere:** a new model is saved as STEP, not in a format only Daedalus reads.

## What it does

- **Draws in 3D:** lines, shapes, push/pull, follow me, groups and components, layers, scenes, colors, and textures.
- **Exact sizes.** Type a length while you draw, in millimeters, meters, inches, or feet.
- **Sheet metal.** Flanges, folds, jogs, and holes, with the flat pattern for the laser cutter.
- **Stress tests.** Hold a part, push on it, and see where it bends and whether it holds.
- **3D printing.** Checks size, overhangs, and thin walls, then hands the model to OrcaSlicer.
- **Finds and repairs** what is broken in a model from elsewhere.

## What it looks like

<p align="center"><img src="docs/images/sheet-metal.png" width="860" alt="A steel tray with flanges, a jog, and a round hole, and the Sheet Metal panel listing the steps"></p>
<p align="center"><sub>A tray out of 2 mm steel. The flat pattern and its bend table are one tab further.</sub></p>

<p align="center"><img src="docs/images/stress-test.png" width="860" alt="An angle bracket colored from blue to red with the stress, and the Stress Test panel with the result"></p>
<p align="center"><sub>A bracket pushed with 2000 N: it holds, with the bend drawn larger so it can be seen.</sub></p>

## Files

| | |
| --- | --- |
| Opens and saves | STEP, STL, OBJ, DXF, DAE, and `.ddls`, its own format that keeps everything |
| Opens | PLY, and SketchUp's SKP with a [helper](docs/FORMATS.md#sketchup-files) |
| Saves | glTF, GLB, and 3MF |

What each one keeps is in [Files and formats](docs/FORMATS.md).

## Try it

On Labyrinth OS, Daedalus is in Agora under Create > 3D & CAD. On another Arch system:

```sh
sudo pacman -S --needed base-devel git rustup vulkan-icd-loader mesa libxkbcommon wayland libx11 libxcursor libxrandr libxi
rustup default stable
packaging/install.sh        # for your account only; --uninstall takes it out again
```

You also need the Vulkan driver of your graphics card. The first five keys to know: `L` line, `R` rectangle, `P` push/pull, `M` move,
and the space bar to select. Drag with the middle mouse button to look around.

## Good to know

- There are no drawing sheets (vector PDF or DXF pages) yet.
- A stress test is for a part of one material, in the range where it springs back. It does not replace an engineer's judgment.
- DWG, F3D, and RBZ files are not read.

## More

| | |
| --- | --- |
| The tools, one by one | [Using Daedalus](docs/GUIDE.md) |
| How it is tested, and its parts | [Building](docs/BUILDING.md) |
| For other programs | [Contracts](docs/CONTRACTS.md) |

<details>
<summary><b>The Artifex Ecosystem</b></summary>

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

</details>

## Notices

SketchUp models (`.skp`) open through the `skp-convert` helper (`tools/skp-convert`), which reads them with
[OpenSKP](https://github.com/iamahsanmehmood/openskp) (MIT, Ahsan Mehmood); OpenSKP is installed apart from Daedalus and
not part of its build.

3D Text draws its letters from Ubuntu Light, the font the egui toolkit already carries (via `epaint_default_fonts`), under
the Ubuntu Font Licence 1.0, which allows it to be embedded and shipped with a program; its outlines are read with
`ttf-parser` (MIT/Apache-2.0).

The code is written from first principles: none of it comes from another modeler.
