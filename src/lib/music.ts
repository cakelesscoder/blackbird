/** Small music-theory helpers for the DJ view. */
const NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

export interface KeyLike {
  tonic: number;
  minor: boolean;
}

export const camelotNum = (k: KeyLike) => {
  const p = k.minor ? (k.tonic + 3) % 12 : k.tonic;
  return (((7 * p) % 12 + 7) % 12) + 1;
};
export const camelot = (k: KeyLike) => `${camelotNum(k)}${k.minor ? "A" : "B"}`;
export const keyName = (k: KeyLike) => `${NAMES[k.tonic]}${k.minor ? "m" : ""}`;

/** Varispeed shifts pitch: the key you actually hear at a given playback rate. */
export function shiftedKey(k: KeyLike, rate: number): { key: KeyLike; semis: number } {
  const semis = Math.round(12 * Math.log2(rate));
  return { key: { tonic: (((k.tonic + semis) % 12) + 12) % 12, minor: k.minor }, semis };
}

/** Camelot-wheel compatibility: same, relative (A<->B), or one step around the wheel. */
export function compatibility(a: KeyLike, b: KeyLike): "perfect" | "good" | "clash" {
  const na = camelotNum(a), nb = camelotNum(b);
  if (na === nb && a.minor === b.minor) return "perfect";
  if (na === nb) return "good";
  const step = Math.min((na - nb + 12) % 12, (nb - na + 12) % 12);
  if (step === 1 && a.minor === b.minor) return "good";
  return "clash";
}

export const compatibleKeys = (k: KeyLike) => {
  const n = camelotNum(k), l = k.minor ? "A" : "B", o = k.minor ? "B" : "A";
  return [`${((n + 10) % 12) + 1}${l}`, `${n}${o}`, `${(n % 12) + 1}${l}`];
};

/** Standard Camelot wheel colours: hue by wheel position (1 aqua … 4 yellow … 7 pink … 10 violet … 12 cyan). */
const WHEEL_HUE = [0, 168, 135, 95, 58, 36, 16, 350, 322, 290, 258, 225, 192];
export const camelotHue = (n: number) => WHEEL_HUE[((n - 1) % 12) + 1];
/** Major (B, outer ring) is lighter; minor (A, inner ring) deeper. */
export const keyColor = (k: KeyLike, alpha = 1) =>
  `hsl(${camelotHue(camelotNum(k))} ${k.minor ? 70 : 78}% ${k.minor ? 58 : 68}% / ${alpha})`;
export const camelotColor = (n: number, minor: boolean, alpha = 1) =>
  `hsl(${camelotHue(n)} ${minor ? 70 : 78}% ${minor ? 58 : 68}% / ${alpha})`;

/** The key at a Camelot position. */
export function fromCamelot(n: number, minor: boolean): KeyLike {
  // Inverse of camelotNum: p = 7 * (n - 1 - 7) mod 12 (7 is its own inverse mod 12).
  const p = (((7 * (n - 8)) % 12) + 12) % 12;
  return { tonic: minor ? (p + 9) % 12 : p, minor };
}
