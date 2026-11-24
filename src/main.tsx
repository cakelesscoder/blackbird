import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initStore } from "./lib/store";
import { initTheme } from "./lib/theme";
import "./styles.css";

initTheme();
if (import.meta.env.DEV) {
  // Test hook driven by DECKIFY_CTL (debug builds only).
  Promise.all([import("@tauri-apps/api/event"), import("./lib/api"), import("./lib/store"), import("./lib/theme"), import("./lib/layout")]).then(
    ([ev, api, store, theme, layout]) => {
      (window as any).__dd = { ...api, ...store, ...theme, ...layout };
      ev.listen<string>("dev-eval", async (e) => {
        try {
          await new Function("dd", `return (async () => { ${e.payload} })()`)((window as any).__dd);
        } catch (err) {
          console.error("dev-eval", err);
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
