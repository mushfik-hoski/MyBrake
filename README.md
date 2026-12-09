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
