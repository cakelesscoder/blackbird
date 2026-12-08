/**
 * Forgiving search: case, accents, punctuation and "&"/"and" don't matter, words can come in
 * any order and from different fields ("seth vacation"), a word can be half typed ("spiri"),
 * have a typo or two ("aphx twn", "slipnot"), or be spaced differently ("acdc" / "AC/DC").
 */

/** Lower case, no accents, "&" as "and", apostrophes dropped, other punctuation as spaces. */
export function norm(s: string): string {
  return s
    .normalize("NFKD").replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/&/g, " and ")
    .replace(/['’`]/g, "")
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

export interface Field { text: string; words: string[]; compact: string; weight: number }

export function field(text: string | undefined, weight = 1): Field {
  const t = norm(text ?? "");
  return { text: t, words: t ? t.split(" ") : [], compact: t.replace(/ /g, ""), weight };
}

/** Edit distance with swaps counted as one edit; gives up (returns max + 1) past `max`. */
function distance(a: string, b: string, max: number): number {
  if (Math.abs(a.length - b.length) > max) return max + 1;
  let prev2: number[] = [];
  let prev = Array.from({ length: b.length + 1 }, (_, j) => j);
  for (let i = 1; i <= a.length; i++) {
    const cur = [i];
    let best = i;
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      let v = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + cost);
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) v = Math.min(v, prev2[j - 2] + 1);
      cur.push(v);
      if (v < best) best = v;
    }
    if (best > max) return max + 1;
    prev2 = prev;
    prev = cur;
  }
  return prev[b.length];
}

const typos = (len: number) => (len <= 2 ? 0 : len <= 6 ? 1 : 2);

/** How well one typed word matches one word of a field, 0 (not at all) to 1 (exactly). */
function wordScore(q: string, w: string): number {
  if (w === q) return 1;
  if (w.startsWith(q)) return 0.75 + 0.2 * (q.length / w.length);
  if (q.length >= 3 && w.includes(q)) return 0.6;
  const max = typos(q.length);
  // Short words only get a typo past their first letter ("twn" for "twin", not "ewn").
  if (!max || (q.length === 3 && q[0] !== w[0])) return 0;
  // A typo in a whole word, or in the part typed so far.
  const d = Math.min(distance(q, w, max), w.length > q.length ? distance(q, w.slice(0, q.length), max) : max + 1);
  if (d > max) return 0;
  // Typing more than the word has ("spiritbx" against "spirit") is a weaker sign than a slip.
  return (w.length < q.length ? 0.45 : 0.62) - 0.12 * d;
}

export type Query = { words: string[]; compact: string; text: string };

export function query(q: string): Query | null {
  const text = norm(q);
  if (!text) return null;
  return { text, words: text.split(" "), compact: text.replace(/ /g, "") };
}

/**
 * Score a record (its fields, most important first) against the query, or 0 if it doesn't match.
 * Every typed word has to match some word of some field.
 */
export function score(q: Query, fields: Field[]): number {
  const main = fields[0];
  // Spacing and punctuation aside, the whole query is in a field ("acdc" for "AC/DC").
  let joined = 0;
  for (const f of fields) {
    if (!f.compact) continue;
    if (f.compact === q.compact) joined = Math.max(joined, 1.2 * f.weight);
    else if (q.compact.length >= 3 && f.compact.startsWith(q.compact)) joined = Math.max(joined, 0.95 * f.weight);
    else if (q.compact.length >= 4 && f.compact.includes(q.compact)) joined = Math.max(joined, 0.75 * f.weight);
  }
  let total = 0;
  let inMain = 0;
  for (const qw of q.words) {
    let best = 0;
    let bestMain = 0;
    for (const f of fields) {
      for (const w of f.words) {
        const s = wordScore(qw, w) * f.weight;
        if (s > best) best = s;
        if (f === main && s >= 0.5 * f.weight && s > bestMain) bestMain = s;
      }
    }
    if (!best) { total = 0; break; }
    total += best;
    if (bestMain) inMain++;
  }
  let s = total / q.words.length;
  if (!s && !joined) return 0;
  s = Math.max(s, joined);
  // Prefer the thing itself being named, and named from its start.
  if (inMain === q.words.length) s += 0.15;
  if (main.text === q.text) s += 0.5;
  else if (main.text.startsWith(q.text)) s += 0.25;
  // Shorter names win ties: "Tool" over "Toolbox Murders" for "tool".
  return s - Math.min(main.words.length, 12) * 0.004;
}

/** The records that match, best first. */
export function rank<T>(q: Query, items: T[], fieldsOf: (x: T) => Field[], limit: number, bonus?: (x: T) => number): T[] {
  const hits: [number, T][] = [];
  for (const x of items) {
    const s = score(q, fieldsOf(x));
    if (s > 0) hits.push([s + (bonus?.(x) ?? 0), x]);
  }
  hits.sort((a, b) => b[0] - a[0]);
  return hits.slice(0, limit).map((h) => h[1]);
}
