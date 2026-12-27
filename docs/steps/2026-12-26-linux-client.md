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
- **Sound** from the Mac when Send Audio is on (`sill-media/src/playout.rs`, `sill-app/src/sound.rs`): FFmpeg decodes
  AAC-ELD, PulseAudio or PipeWire plays it. Mute is this computer's own.
- **Share Microphone and Share Camera** (`sill-app/src/sharing.rs`), off at every start: the device opens only once an app
  on the Mac listens or looks. libfdk-aac encodes the voice, libx265 the picture (V4L2).
- **Connection Test** in Settings (`sill-ui-state/src/conntest.rs`, the rules and words of ConnectionTest.swift;
  `sill-app/src/conntest.rs`, `netlook.rs`): the links, round trips, both speeds, a moving picture, what to do, all
  figures, Copy Results. The last report is kept beside the preferences.
- **The Sill Folder** (`sill-app/src/sync.rs`, the rounds in `files.rs`), off by default: `~/Sill Folder`; what a sync
  removes or replaces goes to `~/Removed from Sill Folder`.
- **Native Touch** from a touchscreen (`sill-input/src/touch.rs`), on by default; with a Mac without it, or with it off, a
  tap clicks, a drag scrolls, a hold drags or right-clicks.
- **HDR** (Color in Settings): 10-bit decode, zero-copy too, PQ in the shader, an scRGB surface on an HDR screen under
  Wayland.
- **Record:** the stream as it came, into `Videos/Sill` as MP4 (`sill-media/src/record.rs`), not encoded again
  and without sound. The Mac hears `recording` in the stats.
- **Stats** from the Mac, its battery and Sill version, F11 for full screen.
- **Privacy:** this computer's name, files and the clipboard go only to a Mac it is paired with, whose key the session is
  pinned to; any other sees "Linux PC".

## Decisions

- The Mac may stop its picture while the window is out of sight, but not while it is recorded.
- A recording is written in fragments until it is closed, so a crash leaves a file that plays; quitting waits for it.
- Settings and This Computer are one window that scrolls: two no longer fit a 720-line screen.
- `libpulse` and `libfdk-aac` are opened at run time: without them the rest works.
- Names a Mac takes as one (`A.txt`, `a.txt`) are one item of the Sill Folder here too; the second is left out and counted.
- The hello says `hdr` only where the compositor describes a screen that goes past its ordinary white
  (`sill-app/src/hdr.rs`), looked at once, at the start; `SILL_HDR=0` or `1` answers in its place. Elsewhere an HDR
  picture is cut off at white. The Mac's white (100 nits) is this screen's ordinary white.
- The Connection Test pings the router with the kernel's unprivileged ICMP sockets; where those are refused, no row.
- `sill --mock` plays a newer Mac; `SILL_MOCK_OLD=1` one from before these messages.

## Not built

Pencil. File drops on Wayland (winit 0.30 has none). Sound in a recording. The Sill Folder's notices over the picture
(SyncNotices.swift): its state is the line under its switch. Of the Connection Test: this computer's firewall, heat and
whether it is online, and the time from the Mac to the screen.

## Checked

The workspace's tests and `clippy -D warnings`; the mock host headless, in a window over X11, and over Wayland, there also
with an scRGB surface (`SILL_HDR=1` on a screen that is not HDR). Sound, microphone, camera, touch, the Connection Test
and the Sill Folder ran end to end against the mock Mac, with a tone, a test picture and a sound card in memory; 10-bit
zero-copy on Intel (Panther Lake).

Not checked: a real Mac; a real speaker, microphone, camera, touchscreen, HDR screen or controller; the file dialog by
hand; CI, whose Ubuntu packages now include `libpulse0` and `libfdk-aac2`.
