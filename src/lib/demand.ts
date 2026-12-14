import { getCurrentWindow } from "@tauri-apps/api/window";
import { cmd } from "./api";

/** Tells the engine what the UI needs: it slows its updates while the window is hidden or
 *  minimised, and skips the spectrum unless a visualiser is on screen. */
let vizCount = 0;
let minimised = false;
let sent = "";

function report() {
  const visible = document.visibilityState !== "hidden" && !minimised;
  const key = `${visible}${vizCount > 0}`;
  if (key === sent) return;
  sent = key;
  cmd.uiDemand(visible, vizCount > 0).catch(() => { sent = ""; });
}

/** A visualiser mounted; call the returned function when it goes. */
export function wantViz(): () => void {
  vizCount++;
  report();
  return () => { vizCount--; report(); };
}

document.addEventListener("visibilitychange", report);
const win = getCurrentWindow();
const checkMin = () => win.isMinimized().then((m) => { minimised = m; report(); }).catch(() => {});
win.onResized(checkMin);
win.onFocusChanged(checkMin);
report();
