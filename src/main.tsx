import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initStore } from "./lib/store";
import { initTheme } from "./lib/theme";
import "./styles.css";

initTheme();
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
