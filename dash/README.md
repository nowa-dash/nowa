# dash

The car UI: a Slint app at the top level, feature crates in `crates/`.

| Path | What |
|---|---|
| `ui/`, `assets/` | Slint UI, fonts and icons |
| `src/` | `nowa-dash` binary: glue per page |
| `crates/android-auto` | wired Android Auto, no UI |
| `crates/music` | local music library and playback |

Build with `cargo build --release`. Runs under Wayland/X11 for development and directly on KMS in the car
(`SLINT_BACKEND=linuxkms`). `AA_RES=720|1080` raises the Android Auto resolution (default 480).
The accent color, shuffle and loop are remembered in `/storage/dash.toml`.

