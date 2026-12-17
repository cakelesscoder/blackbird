# UI test harness (Linux)

Drives a second, isolated Blackbird on a virtual display with its audio on a silent sink, so
the app can be exercised for real without touching the session you're listening to.

Needs: `Xvfb`, `xdotool`, ImageMagick (`import`, `magick`), `pactl`, `dbus-run-session`.

## Set up a test directory

```sh
T=/tmp/blackbird-test; mkdir -p $T/config $T/data/blackbird $T/shots $T/cache
cp -r ~/.config/blackbird $T/config/                       # login, queue, session
cp ~/.local/share/blackbird/{trackinfo,loudness}.json $T/data/blackbird/
ln -s ~/.local/share/blackbird/models $T/data/blackbird/models
cp scripts/uitest/* $T/ && cp src-tauri/target/release/blackbird $T/blackbird
```

In `$T/config/blackbird/settings.json` set `pause_others`, `inhibit_idle`, `stems_auto` and
`share_on` to `false`, so the test copy leaves the real one (and other players) alone.

## Use

- `./t.sh up` / `./t.sh down`: start / stop the test copy (Xvfb `:99`, null sink
  `blackbird_test`). After `up`, size the window:
  `DISPLAY=:99 xdotool search --name Blackbird` then `windowmove 0 0 windowsize 1700 1300`.
- `./t.sh shot NAME`, `click X Y`, `move X Y`, `drag X Y X2 Y2`, `key K`, `type TEXT`:
  screenshots (into `shots/`) and input.
- `python3 st.py [plan]`: what the backend thinks (decks, tempo, the Auto DJ plan), read
  from the once-a-second dump the app writes when `BLACKBIRD_DEBUG_DIR` is set.
- `BLACKBIRD_NO_SCROBBLE=1` (set by `t.sh`) keeps test plays out of the server's history.

## Running JavaScript in the page

Build without the packaged frontend (`cd src-tauri && cargo build --release`, which loads
the page from the dev server), run `npx vite --port 1420 --strictPort` in the repo, and
start the app with `BLACKBIRD_CTL=$T/ctl` (set by `t.sh`):

- `./js.sh 'dd.log(dd.useApp.getState().route)'` runs code in the page. `dd` has `cmd`,
  `useApp`, `useEngine`, `sleep` and `log`; whatever it logs is printed.
- `./fps.sh LABEL ["body classes"]`: frame rate and slow frames over 4 s.
- `./th.sh LABEL ["body classes"]`: main-thread and compositor CPU of the web process.
- Body classes `dbg-nowave`, `dbg-nobar`, `dbg-nojog`, `dbg-nomixer`, `dbg-nodecks`,
  `dbg-noqueue`, `dbg-nocoach`, `dbg-noambient` hide parts of the interface, to see what
  costs what. (`BLACKBIRD_DEBUG_FLAGS=nowave,nobar` sets them at start-up in any build.)

Don't set `WEBKIT_DISABLE_DMABUF_RENDERER`: it switches WebKit to a mode where any
animation repaints the whole window, and the numbers stop meaning anything.
