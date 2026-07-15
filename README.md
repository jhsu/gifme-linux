# Gifme Linux

A Linux/Wayland port of [Gifme](https://github.com/R44VC0RP/gifme): capture a short camera clip, speed it up 2×, encode it as a looping GIF, and copy the GIF to the Wayland clipboard.

## Current baseline

- GTK4/libadwaita desktop UI.
- Camera capture through GStreamer and V4L2 (`/dev/video*`).
- 640×480 capture at 10 FPS.
- 2× playback speed and infinite GIF looping.
- Copies the GIF using `wl-copy` and stores the latest file under `$XDG_CACHE_HOME/gifme-linux/latest.gif` (or `~/.cache/gifme-linux/latest.gif`).
- Works from the app window today.

The next platform-specific piece is the global shortcut. Wayland intentionally prevents arbitrary applications from reading every keyboard event. The port should use the XDG GlobalShortcuts portal when the compositor supports it, with an optional evdev/F13–F24 fallback for users who explicitly grant input-device access.

## Arch Linux dependencies

```sh
sudo pacman -S --needed gtk4 libadwaita gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad v4l-utils wl-clipboard
```

For a development build:

```sh
cargo run --manifest-path gifme-linux/Cargo.toml
```

The current implementation enumerates `/dev/video*`, so the user running it must be allowed to read the camera device (normally via the `video` group):

```sh
sudo usermod -aG video "$USER"
```

Log in again after changing group membership.

## Porting map

| macOS Gifme | Linux/Wayland direction |
| --- | --- |
| AVFoundation | GStreamer + V4L2/PipeWire camera source |
| CoreGraphics/ImageIO | Rust `image`/GIF encoder |
| NSPasteboard | `wl-copy` with `image/gif` MIME type |
| CGEvent event tap | XDG GlobalShortcuts portal |
| MenuBarExtra | StatusNotifierItem/AppIndicator integration |

