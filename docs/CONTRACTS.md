# Contracts

What other projects may rely on from Daedalus CAD, and what it uses from them. One section per contract.

## Provided by Daedalus CAD

### The build for packages

`cargo build --release --locked -p daedalus-viewer -p daedalus-app --features daedalus-viewer/fbx` gives the modeller
(`daedalus-viewer`, installed as `daedalus`, with FBX import) and the command line (`daedalus-app`, installed as
`daedalus-cli`); `cargo test --release --locked --workspace --features daedalus-viewer/fbx` must pass without a GPU. `packaging/` holds the desktop entry (`daedalus.desktop`), the icon (`daedalus.svg`) and the file
types (`daedalus-mime.xml`). `VERSION` is Daedalus's own version; the package version is `VERSION-<build number>`.
Used by: Labyrinth OS's `daedalus-cad-git` recipe (and through it Agora's catalog).

### The native file (`.ddls`)

Plain text, versioned (version 6 holds sheet-metal parts, 8 what is hidden, 9 a Stress Test study with its results, 10 screen text, 11 layers and saved scenes, 16 section planes inside groups and components), keeps everything; `.daedalus`, its earlier name, still opens.
A newer Daedalus reads every older version. The Stress Test study inside it has a version of its own (2: a part inside groups,
result surfaces with shared corners and values to four significant digits; 3: the picked faces by their identities; a study
is still written in the oldest version that holds it); a Daedalus that does not know a study's version opens the model without the study and says so. Written and read by `crates/daedalus-io/src/native.rs`.
Used by: Daedalus itself; nothing else reads it yet.

### `.dskp` (from `tools/skp-convert`)

The text form `tools/skp-convert` writes from a SketchUp `.skp` (through OpenSKP, installed apart) and
`crates/daedalus-io/src/skp.rs` reads. Both sides are in this repository; the converter is not part of the build.

## Used by Daedalus CAD (provided elsewhere)

| Contract | Provider | Used here by |
| --- | --- | --- |
| XDG FileChooser portal (open and save dialogs) | the desktop's portal (on Yggdrasil: `yggdrasil-portal`, Minos) | `crates/daedalus-viewer/src/portal.rs`; the built-in `filedlg.rs` when there is no portal |
| XDG Settings portal (`color-scheme`) | the desktop's portal | `crates/daedalus-viewer/src/theme.rs` (light or dark chrome) |
| SolidCraft's kernel (git dependency pinned to commit 871014f) | SolidCraft (MIT/Apache) | `crates/daedalus-sheet` |
| CalculiX's solver, optional: `ccx -i job` on an input deck (`.inp`), its results as text (`.frd`) | CalculiX (GPL: only run as a separate program, never linked) | `crates/daedalus-fea/src/calculix.rs`; the Stress Test panel's Run in CalculiX and Export for CalculiX, hidden when `ccx` is not on the `PATH` |
