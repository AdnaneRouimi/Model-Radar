# Model Radar

A tiny desktop widget for Windows that sits on the desktop and watches
OpenCode's model catalog (`https://models.dev/api.json`) for you.

It answers one question at a glance: **which models in my `opencode.json` are
still free, which are gone/deprecated, which became paid, and what new free or
promotional models showed up today.**

## What it shows

- **Config** – every model referenced by `opencode.json` (`model`,
  `small_model`, `agents.*.model`, and `providers.*.models`), classified as
  `FREE`, `PAID`, `NOW PAID` (was free, now costs money), `DEPRECATED`,
  `MISSING` (not offered by that provider, with a hint when it is free in
  another tracked provider), `REMOVED` (was in the catalog, gone now), or
  custom/unknown.
- **Free** – every active free model (input and output cost = 0 and not
  deprecated) across the tracked providers, with `NEW`, `BETA`, `PROMO` and
  `∞` badges. `∞` means the Go usage endpoint reports no monthly cap for that
  model (it stays visible next to BETA/PROMO, since unlimited models can still
  be promotional or temporary). Promo detection is keyword based (preview / alpha / contributor /
  trial / unlimited / experimental).
- **Usage** (formerly Alerts) – three quota rows: **OpenCode Go · monthly**
  (the subscription), **OpenCode Free · daily**, and **DeepSeek API · balance**
  (topped-up credit), each with a pixel bar.
  Below them, the latest catalog change (new free, now paid, deprecated,
  removed) so the change feed is still visible. The very first fetch only
  stores a baseline and produces no changes.
- **Provider abbreviation blocks** – the first column of every row on the
  Config and Free tabs is the provider abbreviation (`OC`, `GO`, `API`; any
  other provider in the config gets its own two-letter abbreviation). Clicking a
  block moves all rows of that provider to the top of the list (the remaining
  rows follow in their natural order); clicking the same block again, or any
  row of another provider, re-sorts accordingly. The active block is filled in
  its provider colour with a small down-chevron. No chip bar: the block inside
  the row is the sort button.

  About the usage numbers: they come from OpenCode itself, not from
  models.dev. The widget reads OpenCode's local database (`opencode.db`, via
  the SQLite that ships with Windows) for the signed-in token and for today's
  request history, and asks the documented Go endpoint
  (`https://opencode.ai/inference/go/v1/usage`) how much of the monthly
  allowance is used. The Go row shows `% used`, a coloured bar, what is left
  and the real reset time (plus the 5-hour/weekly windows when they are
  non-zero). The free row shows today's free-model request count and the
  00:00 UTC reset: the daily free cap is dynamic and no endpoint exposes it,
  so no percentage is invented. If OpenCode is not signed in, the token has
  expired or the network is down, the rows fall back to `NO DATA` with the
  facts that are known (Go model count, active free models, next reset). The
  balance row asks DeepSeek's own balance endpoint
  (`api.deepseek.com/user/balance`) with the DeepSeek key OpenCode already
  stores, and shows the topped-up credit (granted credit too when there is
  any).
- **Copy prompt for OpenCode** – the strip above the footer copies a plain-text
  "grill me" prompt to the clipboard (see below).

### Copy prompt for OpenCode

Click **COPY PROMPT FOR OPENCODE** (it sits above the footer and works from any
tab). The prompt is built from the live state and the current `opencode.json`
and put on the clipboard; the strip turns cyan with `COPIED! NOW PASTE IN
OPENCODE (19s)` for about 20 seconds. `READY` / `REFRESH FIRST` on the right
tells you whether a catalog snapshot is available or the widget is offline.

Paste it into an OpenCode chat. It asks OpenCode to grill you with a few short
questions (keep or switch the main model, backup when free ends, small model,
promo risk, anything else) and then update `opencode.json` itself:

1. **Your current config** – every role (`model`, `small_model`, agents,
   declared models) with its status and a suggested free replacement when it
   is broken (deprecated, paid, missing; never a BETA model, and it avoids
   duplicating the family of a healthy role).
2. **What is free right now** – the OpenCode free models, the free models your
   OpenCode Go subscription covers, and other tracked providers, with context
   window, vision and a short catalog description.
3. **How long they last** – models.dev has no subscription end date, renewal
   date, quota or "free until" date, so the prompt says so plainly and gives
   the best available guess: promo / BETA / "limited time" flags from the
   catalog and the age of each free model from its release date.
4. **Grill me** – five numbered questions with suggested defaults, plus rules
   for the edit: keep everything else, only use ids from the list, back up the
   file first, show a diff, change only what you confirmed.
5. **Your wish list** – a few blank lines to fill in before pasting.

Known limit: the prompt gives OpenCode the config path and asks it to edit the
file, but whether it may edit a file outside the current project depends on
its permissions; it falls back to printing the exact changes.

Tracked providers: `opencode`, `opencode-go`, plus any provider referenced in
your config. Untracked providers are skipped while streaming the API response,
so the 7 MB catalog costs almost no memory.

## Look & feel

- 8-bit pixel-art card on a deep navy screen, drawn with integer-snapped
  rectangles, a hard pixel shadow and no anti-aliased shapes.
- Logo: pixel homage to the OpenCode mark (two overlapping square frames, warm
  white and green, with a bright notch), also used as the taskbar icon.
- Embedded pixel fonts (SIL OFL, see `assets/fonts/`): Press Start 2P for the
  title, Silkscreen Bold for tabs / pills / badges, VT323 for model names (19 px)
  and secondary text (14–15 px).
- Default size 440 × 400 logical px card (+ 6 px shadow margin); resizable from
  340 × 280 up to 1200 × 1000 (clamped to the screen work area). Drag any edge
  or corner, or the pixel grip in the bottom-right corner.
- Header: pixel radar logo, title, refresh / minimize / close buttons. Drag the
  header to move the widget. Position and size are remembered in `state.json`.
- Three tabs (`CONFIG`, `FREE`, `USAGE`) with count badges; on the Config and
  Free tabs, clicking a row's provider abbreviation block (`OC` / `GO` / `API`)
  sorts the list by that provider, clicking it again clears the sort. Row
  heights are fixed (46 px config, 30 px free); the number of visible rows
  adapts to the window height and mouse-wheel scrolling appears when the list
  is longer than the list area.
- Footer: status pixel + `Updated 17 Dec | 13:09`, stale/offline state, and
  `14 free · 2 issues`.
- Hover states on buttons and tabs. No animations, no timers faster than 60 s.

## Behaviour

- Starts with Windows via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  (value `ModelRadar`, written automatically on launch, pointing at the exe).
- Single instance (named mutex). A second launch exits immediately.
- Desktop widget with a taskbar button (`WS_EX_LAYERED | WS_EX_APPWINDOW`,
  `WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU`, custom frame).
  It is inert until clicked: it sits at the bottom of the z-order and never
  grabs focus on its own. When clicked (or restored from the taskbar) it comes
  to the front while it has focus; as soon as another window is clicked it
  drops back to the desktop.
- Minimize button (or the taskbar button) minimizes it to the taskbar; click
  the taskbar button to restore it. The window cannot be maximized
  (`SC_MAXIMIZE` is ignored); the resize borders, `WM_GETMINMAXINFO` and the
  grip enforce the size limits.
- Fetches once per local day (first run: immediately). Failures retry at most
  every 30 minutes; the last good catalog keeps being shown with an amber
  `Offline · cached …` footer. A config change that adds a provider triggers a
  fetch within a minute. Config edits are picked up on the next minute tick.
- Refresh button forces a fetch (and re-reads `opencode.json`).
- Close button (or `WM_CLOSE`) destroys the window, ends the message loop and
  exits the process. There is no tray icon, background service or watcher.
- Per-monitor DPI aware (v2). WinHTTP with system TLS and system proxy.

## Files

| Path | Purpose |
| --- | --- |
| `model-radar.exe` | The app (single exe, under 1 MB, no runtime, no installer). |
| `%LOCALAPPDATA%\ModelRadar\state.json` | Compact snapshot of tracked providers (names, prices, status, release date, description, context window, vision flag), previous snapshot (for since-first-run warnings), last fetch date/stamp, changes, window position and size. Safe to delete (it will re-baseline). |
| `%USERPROFILE%\.config\opencode\opencode.json` | Read-only input (or `%OPENCODE_CONFIG%` if set). |
| `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ModelRadar` | Autostart entry. |

## Usage

Just run `model-radar.exe`. To remove it:

```powershell
D:\Programs\Custom_Software\ModelRadar\model-radar.exe --uninstall   # removes the Run value
Remove-Item "$env:LOCALAPPDATA\ModelRadar" -Recurse                   # optional: state
```

`--no-autostart` runs without touching the Run key.

## Build & test

Requires Rust (MSVC toolchain) on Windows 10/11.

```powershell
cd D:\Programs\Custom_Software\ModelRadar
cargo test
cargo build --release --bin model-radar
Copy-Item target\release\model-radar.exe . -Force
```

Dev preview (no desktop interaction needed): renders the tabs, simulated
alerts, hover/empty/offline states and the taskbar logo to 24-bit BMP files
using the same renderer and the live state file in
`%LOCALAPPDATA%\ModelRadar\state.json`:

```powershell
cargo run --release --bin preview -- D:\temp\mrprev
```

## Source map

- `src/model.rs` – API parser (serde visitor, ignores untracked providers,
  keeps description / context / vision for the prompt), config parser,
  classification, diff, refresh policy, the OpenCode prompt builder, unit tests.
- `src/pix.rs` – embedded pixel fonts and 12 × 12 sprite maps.
- `src/render.rs` – pixel-art software renderer (tiny-skia only as the RGBA
  buffer, ab_glyph for glyph coverage): layout, icons, logo, pills, tabs,
  lists, empty states, footer, hit-testing, taskbar icon.
- `src/window.rs` – Win32 window, layered presentation via
  `UpdateLayeredWindow`, input handling, timers, refresh thread hand-off.
- `src/platform.rs` – WinHTTP fetch, local time, paths, registry autostart,
  single-instance mutex.
- `src/main.rs` – flags, autostart, single instance, DPI awareness, run.

## Known limits

- Win+D / "Show Desktop" minimizes the widget along with other windows; it no
  longer stays visible during the desktop peek. Click its taskbar button to
  bring it back. Restore is the normal taskbar behaviour: it comes to the front
  while active, then returns to the desktop when focus moves to another app.
- "Free" means listed input and output cost are both 0. Models without cost
  data are treated as unknown rather than free.
- `PROMO` is a keyword heuristic, not catalog metadata; `BETA` and deprecation
  come from the catalog's `status` field.
