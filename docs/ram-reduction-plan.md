# RAM reduction plan

Written 2026-12-16. Pick up from here.

## Where things stand

The webview's web process held about 258 MB of RAM plus 78 MB in swap when measured (7.5 GB machine).
About 143 MB of the resident part is WebKit's own JS/DOM heap (`WKFastMalloc`); the rest is mostly shared libraries.

- **Cause:** WebKit only starts freeing memory near its own limit, which defaults to about a third of system RAM, so on this machine it never cleans up. The limit can only be set when the web context is created, and Tauri (wry 0.57) creates it with no hook.
- **Not the cause:** cover art. Only 19 covers are cached, each 600 px.
- **Main process:** `blackbird` itself had 173 MB resident plus 344 MB in swap (track buffers etc.). That's outside the webview work, but worth a separate look.

Stem separation changes, written and compiling, not yet tested in the app or committed:

- A ✕ stop button on the deck strip while stems fill in; right-click it to stop all separations.
- A `stems_stop_all` command, with a "Stop all" action on the message shown after stopping.
- The separator model (~1 GB) is unloaded immediately when you stop, turn Auto off, or go back to listen mode, followed by `malloc_trim`.

## Step 1: tune the webview (about an hour)

Two settings can be changed from our side; each needs measuring before it ships.

- **JS engine GC tuning:** JavaScriptCore reads `JSC_*` environment variables. Set `JSC_forceRAMSize` (and maybe the heap growth factors) in `main()`, before the webview starts, so the JS heap collects sooner. The web process inherits the environment. Expect a small CPU cost from more frequent GC.
- **Cache model:** switch the web context to `DocumentViewer` through Tauri's `with_webview` and the `webkit2gtk` crate. That turns off the page cache and keeps the in-memory resource cache minimal.
- **Less garbage:** the engine snapshot goes out about 30 times a second while playing, with spectrum and scope arrays when a visualiser is on screen. Trimming what each snapshot carries means less churn.

How to measure:

1. Xvfb isn't installed, so run the `scripts/uitest` harness under `broadwayd` (`GDK_BACKEND=broadway`), with a throwaway test profile. No window appears on the desktop.
2. Use the same steps for each variant: start, open the library, play a track, switch to DJ view, idle 2 minutes.
3. Record the web process's RSS + swap from `/proc/<pid>/status`, and `WKFastMalloc` from `smaps`.
4. Keep only the settings that save a meaningful amount.

## Step 2: close the webview while the window is hidden

This is the biggest win: when Blackbird is in the background, the web process can be closed and almost all of its memory freed. All player state already lives in the Rust backend; the UI rebuilds itself from `player_state` / `engine_state` on start.

- **On hide:** after a short delay (say 30 s, so a quick hide/show stays instant), destroy the webview window. Playback, media keys, MPRIS and casting keep running in the backend.
- **On show:** create the window again; the page reloads and pulls current state. Expect about a second of load.
- **Keep working without a window:** anything that relies on the page being alive must move to the backend or be skipped while hidden, e.g. toasts and update prompts.

To check before building:

- [ ] How hide, close and close-to-tray currently behave on Linux, Windows and macOS.
- [ ] What happens when the last Tauri window is destroyed (the app must not exit).
- [ ] Whether route, scroll position and open panels need saving so the UI comes back where you left it.

## Step 3 (only if still needed): a native UI

Replacing the webview with a native Rust UI is realistic but means rewriting the whole interface, so it waits until steps 1 and 2 are measured. A native UI would likely use 50–150 MB instead of 300–600 MB (estimate, not measured), and would take weeks.

- **Carries over:** the whole Rust backend (audio, DJ engine, stems, library, casting).
- **Rewritten:** about 11,000 lines of React plus the stylesheet.
- **Easy to match:** visualiser, waveforms and lava lamp, which could become GPU shaders.
- **Hard to match:** CSS polish such as blur, `color-mix` theming, transitions, hover states and text layout.

| Toolkit | Fit for Blackbird |
| --- | --- |
| Slint | Best first candidate: declarative, very light, made for polished UIs |
| iced | GPU-drawn with custom shaders; styling is less flexible |
| GPUI | GPU-drawn with Tailwind-like styling; API still changing |
| egui | Easiest to write, but looks like a dev tool |

First move: prototype one screen (Now Playing) in Slint against the real backend, and compare its look and memory with the webview before committing.

Framework details are from memory and approximate; check current versions before choosing.
