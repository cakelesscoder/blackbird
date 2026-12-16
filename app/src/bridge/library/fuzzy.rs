//! Forgiving search (lib/fuzzy.ts): case, accents, punctuation and "&"/"and" don't matter, words
//! can come in any order and from different fields, be half typed, have a typo or two, or be
//! spaced differently ("acdc" / "AC/DC").

/// Lower case, no accents, "&" as "and", apostrophes dropped, other punctuation as spaces.
pub fn norm(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = fold(c);
        if c == '&' {
            out.push_str(" and ");
        } else if c == '\'' || c == '’' || c == '`' {
        } else if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                out.push(l);
            }
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Common accented letters to their base letter.
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' => 'a',
        'ç' | 'Ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
        'ñ' | 'Ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
        'ý' | 'ÿ' | 'Ý' => 'y',
        'ś' | 'š' | 'ß' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        _ => c,
    }
}

#[derive(Clone, Default)]
pub struct Field {
    pub text: String,
    pub words: Vec<String>,
    pub compact: String,
    pub weight: f32,
}

pub fn field(text: &str, weight: f32) -> Field {
    let t = norm(text);
    Field { words: t.split(' ').filter(|w| !w.is_empty()).map(String::from).collect(), compact: t.replace(' ', ""), text: t, weight }
}

/// Edit distance with swaps counted as one edit; gives up (max + 1) past `max`.
fn distance(a: &[char], b: &[char], max: usize) -> usize {
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut prev2: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        let mut best = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            cur.push(v);
            best = best.min(v);
        }
        if best > max {
            return max + 1;
        }
        prev2 = prev;
        prev = cur;
    }
    prev[b.len()]
}

fn typos(len: usize) -> usize {
    if len <= 2 {
        0
    } else if len <= 6 {
        1
    } else {
        2
    }
}

fn word_score(q: &str, w: &str) -> f32 {
    if w == q {
        return 1.0;
    }
    if w.starts_with(q) {
        return 0.75 + 0.2 * (q.chars().count() as f32 / w.chars().count() as f32);
    }
    let ql = q.chars().count();
    if ql >= 3 && w.contains(q) {
        return 0.6;
    }
    let max = typos(ql);
    if max == 0 || (ql == 3 && q.chars().next() != w.chars().next()) {
        return 0.0;
    }
    let qc: Vec<char> = q.chars().collect();
    let wc: Vec<char> = w.chars().collect();
    let d = distance(&qc, &wc, max).min(if wc.len() > qc.len() { distance(&qc, &wc[..qc.len()], max) } else { max + 1 });
    if d > max {
        return 0.0;
    }
    (if wc.len() < qc.len() { 0.45 } else { 0.62 }) - 0.12 * d as f32
}

pub struct Query {
    pub words: Vec<String>,
    pub compact: String,
    pub text: String,
}

pub fn query(q: &str) -> Option<Query> {
    let text = norm(q);
    if text.is_empty() {
        return None;
    }
    Some(Query { words: text.split(' ').map(String::from).collect(), compact: text.replace(' ', ""), text })
}

/// Score a record (its fields, most important first), 0 if it doesn't match.
pub fn score(q: &Query, fields: &[Field]) -> f32 {
    let Some(main) = fields.first() else { return 0.0 };
    let mut joined = 0f32;
    let qcl = q.compact.chars().count();
    for f in fields {
        if f.compact.is_empty() {
            continue;
        }
        if f.compact == q.compact {
            joined = joined.max(1.2 * f.weight);
        } else if qcl >= 3 && f.compact.starts_with(&q.compact) {
            joined = joined.max(0.95 * f.weight);
        } else if qcl >= 4 && f.compact.contains(&q.compact) {
            joined = joined.max(0.75 * f.weight);
        }
    }
    let mut total = 0f32;
    let mut in_main = 0;
    for qw in &q.words {
        let mut best = 0f32;
        let mut best_main = 0f32;
        for (fi, f) in fields.iter().enumerate() {
            for w in &f.words {
                let s = word_score(qw, w) * f.weight;
                if s > best {
                    best = s;
                }
                if fi == 0 && s >= 0.5 * f.weight && s > best_main {
                    best_main = s;
                }
            }
        }
        if best == 0.0 {
            total = 0.0;
            break;
        }
        total += best;
        if best_main > 0.0 {
            in_main += 1;
        }
    }
    let mut s = total / q.words.len() as f32;
    if s == 0.0 && joined == 0.0 {
        return 0.0;
    }
    s = s.max(joined);
    if in_main == q.words.len() {
        s += 0.15;
    }
    if main.text == q.text {
        s += 0.5;
    } else if main.text.starts_with(&q.text) {
        s += 0.25;
    }
    s - main.words.len().min(12) as f32 * 0.004
}
