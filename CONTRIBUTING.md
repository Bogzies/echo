# Helping with Echo

Thanks for wanting to help! Echo is a small project, and every bug report, fix and idea counts.

## Reporting a bug

[Open a bug report](https://github.com/Echocapture/echo/issues/new?template=bug_report.yml) and fill in
the form. The most useful things to include:

- Your Echo version (Settings → System, at the bottom).
- Your Windows version and graphics card.
- What you did, what you expected, and what happened instead.
- The end of Echo's log: press **Win + R**, type `%LOCALAPPDATA%\Echo`, open `log.txt` and copy
  the last 30 or so lines. Have a quick look first: it can contain your folder names.

## Suggesting an idea

[Open an idea](https://github.com/Echocapture/echo/issues/new?template=feature_request.yml) and
describe what you'd like Echo to do, and why.

## Working on the code

Echo is written in Rust and uses ffmpeg for capture and video. (Up to Beta V56 it was written in
Python; that code is in the history, under the tag `Beta-V56`.)

### Run Echo from source

1. Install [Rust](https://rustup.rs) with Microsoft's C++ build tools, and ffmpeg (`winget install Gyan.FFmpeg`).
2. In the `echo-rust` folder:

```powershell
cargo run --release
```

This runs as **Echo Rust**: a test version with its own settings, folders and shortcut
(**Ctrl + Alt + R**), so it never touches the Echo you have installed. Quit the installed Echo
while you test, or both will capture. The tests run with `cargo test --release`.

### Build the installer

Install [Inno Setup 6](https://jrsoftware.org/isinfo.php), then:

```powershell
.\echo-rust\build.ps1 -Ship
```

The installer ends up in `echo-rust\dist\ship\Echo-Setup.exe`. Without `-Ship` it builds the
test version's installer.

### Where things are

| File | What it is |
|---|---|
| `echo-rust/src/app.rs` | The app: ties everything together, saving, shortcuts, updates |
| `echo-rust/src/recorder.rs` | The capture buffer: records with ffmpeg and joins the pieces into clips |
| `echo-rust/src/audio.rs` | Game sound, microphone, mixing |
| `echo-rust/src/overlay.rs`, `shelf.rs` | The menu, the preview, See all |
| `echo-rust/src/edit.rs`, `media.rs` | Editing, playing and saving videos and pictures |
| `echo-rust/src/settings.rs`, `theme.rs` | Settings and the looks |
| `echo-rust/installer/Echo.iss` | Inno Setup script for `Echo-Setup.exe` |
| `installer/README.txt` | The user guide that's installed next to the app |
| `installer/make_art.py` | Draws the installer artwork into `installer/art/` |

Settings and the log live in `%LOCALAPPDATA%\Echo`. The save folder is stored in
`HKCU\Software\Echo`.

### Before you send a change

- Keep the change focused on one thing, and describe what it fixes or adds.
- Run the tests: `cargo test --release` in `echo-rust`.
- Try it for real: run Echo from source, save a clip, take a screenshot, start and stop a
  recording, and open Settings.
- Echo should never delete a user's captures by itself, and never update without the user clicking.

### Versions and releases

Versions are named **Beta V** + a build number (Beta V60, then V61, ...). For a new release the
number goes up in two places: `VERSION` in `echo-rust/src/config.rs` and the title of
`installer/README.txt`.

Releases are published on GitHub with the tag `Beta-V40` (no spaces) and the installer attached
as `Echo-Setup.exe`. Each `- ` line in the release text becomes a line in the "What's new" card
that Echo shows before updating, so keep them short and written for players.

## Licence

Echo is licensed under the [GNU GPL v3](LICENSE) (or any later version). By sending a change, you
agree that it's shared under the same licence, with the credit terms in [NOTICE.md](NOTICE.md).
