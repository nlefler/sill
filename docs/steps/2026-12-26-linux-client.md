**Linux client: what upstream added since pull request #299, built in the Rust client; nothing tried with a real Mac (2026-12-26, branch `linux-client`, upstream merged at 8ac07f8d).**
The merge took upstream's lean `CLAUDE.md`; the `LinuxClient/` entry is in `docs/LAYOUT.md`. The Swift
`Sources/StreamProtocol` was the source for every new message, `docs/COMPATIBILITY.md` for who may be sent what.

## What it adds

- **Desktop:** the button steps through the Mac's displays (dots, the Virtual Desktop among them); Bring Windows to
  the Desktop with Fill the Desktop; Start on the Virtual Desktop; the settings Virtual Desktop and Fill the Picture.
- **Windows and apps:** minimized and full screen marks and their buttons' other names, window counts, favorites, order by
  last used or updated.
- **Files both ways:** Send Files (the desktop's own dialog, or a drop on X11), Get Files, ask before saving, progress,
  cancel; checked by SHA-256, never over a file that is there; into `Downloads/Sill`.
- **Clipboard images,** off by default; **game controllers** (gilrs), off by default; the Mac's function-row keys; pinch
  with Ctrl and the wheel; ISO, Eisu and Kana keys.
- **Record:** the stream as it came, into `Videos/Sill` as MP4 (`sill-media/src/record.rs`), not encoded again
  and without sound. The Mac hears `recording` in the stats.
- **Stats** from the Mac, its battery and Sill version, F11 for full screen.
- **Privacy:** this computer's name, files and the clipboard go only to a Mac it is paired with, whose key the session is
  pinned to; any other sees "Linux PC".

## Decisions

- The Mac may stop its picture while the window is out of sight, but not while it is recorded.
- A recording is written in fragments until it is closed, so a crash leaves a file that plays; quitting waits for it.
- Settings and This Computer are one window that scrolls: two no longer fit a 720-line screen.
- `sill --mock` plays a newer Mac; `SILL_MOCK_OLD=1` one from before these messages.

## Not built

Sound, camera, microphone, HDR, the Sill Folder, Connection Test, native touch, Pencil. File drops on Wayland (winit 0.30
has none).

## Checked

The workspace's tests and `clippy -D warnings`; the mock host headless, and in a window over X11. Not checked: a real Mac, a
real controller, the file dialog by hand, a Wayland window (the session was locked), CI.
