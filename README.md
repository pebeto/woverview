# woverview

A full-screen overview of every open window for sway, in the spirit of Exposé and Mission Control on macOS. Windows zoom out into a grid of live thumbnails, including the ones on other workspaces, in the scratchpad, or hidden behind others. Click one to jump to it.

![The overview opening from the desktop, then a window on another workspace being picked](docs/overview.gif)

## Requirements

- sway newer than 1.11, which can capture individual windows
- pango and cairo
- Rust, to build it

On Arch: `pacman -S pango rust`.

## Build

```sh
cargo build --release
```

The binary ends up at `target/release/woverview`.

## Sway config

```
bindsym $mod+Tab exec woverview
bindgesture swipe:3:up exec woverview
bindgesture swipe:3:down exec woverview --close
```

Use the full path to the binary if it isn't on sway's `PATH`. Running `woverview` while the overview is open closes it, so one binding works as a toggle.

## Usage

![Six windows from three workspaces in the overview, with the focused one selected](docs/overview.png)

Click a thumbnail to focus that window; sway switches to its workspace. To close a window instead, click the ✕ that shows on its corner when you hover it, or middle-click it. Click the background or press Escape to close without changing anything.

From the keyboard, the arrow keys (or `hjkl`) move the selection, Tab and Shift+Tab step through windows in order, Enter picks the selected one, and Delete or `x` closes it.

Options:

- `--current` shows only the focused workspace.
- `--fps N` limits how often thumbnails refresh (default 30). `--fps 0` keeps them still.
- `--font FONT` sets the font for window titles, written like sway's `font` option: `--font "JuliaMono 15"` (default: Sans at 15 px).
- `--close` closes the overview if it's open.
