# MyBrake

A small Windows video converter with its own design, built on HandBrakeCLI 1.11.2.

- `src/index.html` - the whole app screen (design and logic)
- `src-tauri/` - the engine part that runs HandBrakeCLI (Tauri, Rust)
- `app-icon.svg` - the logo
- `.github/workflows/build.yml` - builds the installer on GitHub

## Get a new installer

Every change pushed to `main` builds a new installer and publishes it as a release (1.0.<build number>).
The app checks for it when it opens and shows an **Update** button.
Open the **Actions** tab, click the newest green run, and download **MyBrake-Setup** under Artifacts.
You can also start a build by hand: Actions > Build MyBrake > Run workflow.

Your HandBrake presets (`%AppData%\HandBrake\presets.json`) are only read, never changed.

## Extract frames

"Extract frames": scrub the video to an exact frame and save it as PNG or JPG (as many as you like), or save every frame.
This uses ffmpeg 9.1 (essentials build by gyan.dev, GPL), bundled in the installer with its license file.
ffmpeg source: https://ffmpeg.org/download.html and https://github.com/GyanD/codexffmpeg

## Tools (Tools button in the app)

Convert any format, HDR to SDR, trim / cut, audio extractor, target-size compressor and image compressor. Each one runs
the bundled ffmpeg (`src-tauri/src/jobs.rs` builds the arguments, `run_passes` in `main.rs` runs them). Output never
overwrites a file: it is saved next to the original as `name_converted.mp4`, `name_cut.mp4`, and so on. CI runs every
tool on test files through the built app (`tests/tools.test.js`) before a release is published.

## AI mode

`mybrake.exe --mcp` is a local MCP server (stdin/stdout, no window, no network; `src-tauri/src/mcp.rs`) that lets Codex, Claude
Code and Claude Desktop use the same tools. The text to paste into each app is in Tools > Connect to AI.

## Screenshot shortcut

`Win+C` (or `Ctrl+Shift+S` if Windows keeps Win+C for itself) works from anywhere while MyBrake is running (it can stay in the tray, and optionally start with Windows).
It copies the real screen pixels with Windows GDI (`src-tauri/src/shot.rs`), shows them in `src/shot.html`, and you drag a
box. The result is a plain PNG by default. Markup (mark, highlight, box, circle, arrow, text, blur) and Beautify
(background, padding, corners, shadow) are optional. Saved in `Pictures\MyBrake` and copied to the clipboard.
Copy text and Hide private info (emails, passwords, long numbers) use Windows' built-in text reader (`Windows.Media.Ocr`),
offline. `Alt+C` or `Win+Shift+C` opens the colour picker; scroll to zoom, arrows to nudge, left click to copy and see HEX/RGB/HSL and recent colours, middle click to copy and close, right click to cancel.
