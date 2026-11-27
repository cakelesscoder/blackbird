import { useApp } from "../lib/store";
import { camelot, compatibility, keyColor, keyName, KeyLike } from "../lib/music";

/** A key in Camelot notation, coloured like the Camelot wheel. Dimmed if it clashes with `against`. */
export function KeyChip({ k, against, big }: { k: KeyLike; against?: KeyLike | null; big?: boolean }) {
  const fit = against ? compatibility(k, against) : null;
  return (
    <span
      className={`kchip ${fit ?? ""} ${big ? "big" : ""}`}
      style={{ color: keyColor(k), background: keyColor(k, 0.16), borderColor: keyColor(k, fit === "perfect" ? 0.9 : 0.28) }}
      title={`${keyName(k)} (${camelot(k)})${fit ? ` · ${fit === "clash" ? "clashes with" : fit === "perfect" ? "same key as" : "mixes well with"} what's playing` : ""}. Click for the key wheel.`}
      onClick={(e) => { e.stopPropagation(); useApp.setState({ keyWheel: true }); }}
    >
      {camelot(k)}
    </span>
  );
}
