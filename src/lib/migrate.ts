// Skylark was called Deckify: its saved UI state (stored under "deckify-…" keys) carries over
// to the new names. Imported first in main.tsx, before anything reads the storage.
try {
  for (let i = localStorage.length - 1; i >= 0; i--) {
    const k = localStorage.key(i);
    if (!k?.startsWith("deckify-")) continue;
    const nk = "skylark-" + k.slice("deckify-".length);
    if (localStorage.getItem(nk) == null) localStorage.setItem(nk, localStorage.getItem(k)!);
    localStorage.removeItem(k);
  }
} catch {
  /* storage unavailable: nothing to carry over */
}
export {};
