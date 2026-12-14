import "./lib/migrate";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initStore } from "./lib/store";
import { initTheme } from "./lib/theme";
import "./styles.css";

initTheme();
// Pictures and links aren't dragged by the browser engine (its drop would replace the whole app
// with the picture), and a drop nothing handles is cancelled for the same reason.
window.addEventListener("dragstart", (e) => {
  const t = e.target as HTMLElement;
  if (t instanceof HTMLImageElement || t instanceof HTMLAnchorElement) e.preventDefault();
});
window.addEventListener("dragover", (e) => e.preventDefault());
window.addEventListener("drop", (e) => e.preventDefault());
if (import.meta.env.DEV) {
  // Test hook driven by SKYLARK_CTL (debug builds only).
  Promise.all([import("@tauri-apps/api/event"), import("./lib/api"), import("./lib/store"), import("./lib/theme"), import("./lib/layout"), import("./lib/viz")]).then(
    async ([ev, api, store, theme, layout, viz]) => {
      const { invoke } = await import("@tauri-apps/api/core");
      const log = (...a: unknown[]) => invoke("dev_log", { msg: a.map((x) => (typeof x === "string" ? x : JSON.stringify(x))).join(" ") });
      const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
      (window as any).__dd = { ...api, ...store, ...theme, ...layout, ...viz, log, sleep };
      ev.listen<string>("dev-eval", async (e) => {
        try {
          await new Function("dd", `return (async () => { ${e.payload} })()`)((window as any).__dd);
        } catch (err) {
          (window as any).__dd.log("dev-eval error:", String(err));
        }
      });
    },
  );
}
initStore();
document.addEventListener("contextmenu", (e) => {
  // Keep the webview's own menu off everywhere except text fields.
  if (!(e.target as HTMLElement).closest("input, textarea")) e.preventDefault();
});

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
