//! A genre family tree, so mixes can stay inside one subgenre or widen out to its relatives.
//!
//! Tags are messy ("Alt-Rock", "Drum & Bass", "Melodic Deep House", "Rock; Pop"), so each one
//! is normalised and placed on the tree: an exact name or alias, else the longest known name
//! inside it (so "melodic deep house" becomes a child of Deep House), else it's left unplaced
//! and only matches tags that share a word with it.
//!
//! Distance between two genres, which the Focus ↔ Wide slider compares against:
//! 0 the same genre, 1 a close relative (parent, child or sibling subgenre),
//! 2 the same family, 3 a neighbouring family, 4 anything.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Indented: family, style, subgenre. `name | alias, alias`. Aliases are matched after
/// normalising (lower case, '&' → "and", punctuation → spaces).
const TREE: &str = "
Electronic | electronica, electronic music, edm, dance, electro dance
  House
    Deep House
    Tech House
    Progressive House
    Electro House
    Future House
    Bass House
    Acid House
    Afro House
    Tropical House
    Funky House | disco house, nu disco, nu-disco, french house, filter house
    Melodic House
    Big Room | big room house
    Chicago House
    Garage House
  Techno
    Minimal | minimal techno, microhouse
    Melodic Techno
    Hard Techno
    Acid Techno
    Industrial Techno
    Detroit Techno
    Dub Techno
  Trance
    Progressive Trance
    Uplifting Trance | epic trance
    Psytrance | psychedelic trance, psy trance, goa, goa trance, full on
    Vocal Trance
    Hard Trance
  Drum and Bass | dnb, d and b, drum n bass, drumandbass, drum bass
    Liquid | liquid funk, liquid dnb, liquid drum and bass
    Neurofunk | neuro
    Jungle
    Jump Up
    Halftime
  Dubstep
    Brostep
    Riddim
    Melodic Dubstep
    Deep Dubstep
  UK Garage | ukg, garage
    2 Step | two step, 2step
    Speed Garage
    Bassline
    Grime
    Future Garage
  Breaks | breakbeat, breakbeats
    Big Beat
    Nu Skool Breaks
  Hard Dance
    Hardstyle
    Rawstyle
    Hardcore | happy hardcore, uk hardcore
    Gabber
    Breakcore
    Darkcore
    Rave | new rave, new beat
  Bass Music | bass
    Future Bass
    Drumstep
    Trap | edm trap, festival trap
    Moombahton
    Wave
    Phonk
  Downtempo | chill, chillout, chill out
    Ambient
    Drone | dark ambient, ritual ambient
    Trip Hop | triphop, trip-hop
    Lo-Fi | lofi, lo fi, lofi hip hop, chillhop
    Chillwave
    Illbient
    Folktronica
    Leftfield
  Synthwave | retrowave, outrun
    Darksynth
    Vaporwave
  Electro
    Electroclash
    Club | club music
  IDM | intelligent dance music
    Glitch
    Experimental Electronic
    Braindance
    Electroacoustic | experimental, noise, avant-garde
    EBM | electronic body music, electro-industrial
  Electronic Pop
    Synthpop | synth pop, synth-pop
    Electropop | electro pop
    Indietronica
Pop | pop music
  Dance Pop
  Indie Pop
    Dream Pop
    Bedroom Pop
  Teen Pop
  Art Pop
  Hyperpop
  K-Pop | kpop, korean pop
  J-Pop | jpop, japanese pop
  Pop Rock
  Power Pop
  Europop | euro pop, eurodance, euro dance
  Adult Contemporary
Rock | rock music, rock and roll, rock n roll
  Alternative | alternative rock, alt rock, alt-rock, alternative music
    Indie Rock | indie
    Grunge
    Post-Grunge | post grunge
    Shoegaze
    Britpop
    Garage Rock
  Punk | punk rock
    Pop Punk | pop-punk
    Skate Punk
    Hardcore Punk
    Post-Punk | post punk
    Coldwave | cold wave, darkwave, dark wave
    Gothic Rock | gothic, goth, goth rock
    Horror Punk
    Emo
    Ska Punk
  Classic Rock
    Hard Rock
    Blues Rock
    Southern Rock
    Glam Rock | glam
    Psychedelic Rock | psychedelic, psych rock
    Neo-Psychedelia | neo psychedelia, heavy psych, psychedelic pop
    Krautrock
    AOR | arena rock
  Progressive Rock | prog, prog rock, progressive
    Art Rock
    Math Rock
    Post-Rock | post rock
  Soft Rock
Metal | heavy metal
  Classic Metal
    NWOBHM
    Power Metal
    Speed Metal
  Extreme Metal
    Thrash Metal | thrash
    Death Metal
    Black Metal
    Doom Metal | doom, sludge, stoner metal, stoner rock
    Grindcore
  Modern Metal
    Metalcore
    Deathcore
    Nu Metal | nu-metal
    Alternative Metal | alt metal
    Industrial Metal | industrial
    Djent
    Rap Metal | rapcore, rap rock
  Progressive Metal | prog metal
  Symphonic Metal
Hip Hop | hip-hop, hiphop, rap, rap music
  Trap Rap | trap music
  Boom Bap
  Drill | uk drill
  Cloud Rap
  Gangsta Rap | gangsta
  Conscious Hip Hop | conscious rap
  Alternative Hip Hop | alternative rap
  Old School Hip Hop | old school
  Horrorcore
  Turntablism
  Southern Hip Hop | dirty south
  Emo Rap
  Pop Rap
R&B and Soul | rnb, r and b, rhythm and blues
  Contemporary R&B | contemporary rnb
  Neo Soul | neo-soul
  Soul
    Motown
    Northern Soul
  Funk
    P-Funk
  Disco
    Boogie
  Gospel
Jazz
  Bebop
  Smooth Jazz
  Jazz Fusion | fusion
  Swing
  Acid Jazz
  Nu Jazz
  Cool Jazz
Blues
  Delta Blues
  Chicago Blues
  Electric Blues
Country and Folk | country, folk
  Country
    Americana
    Bluegrass
    Alt-Country | alt country
    Country Pop
  Folk
    Indie Folk
    Folk Rock
    Singer-Songwriter | singer songwriter
Reggae and Caribbean | reggae
  Reggae
    Roots Reggae
  Dub
  Dancehall
  Ska
  Soca
Latin
  Reggaeton
  Latin Pop
  Salsa
  Bachata
  Cumbia
  Bossa Nova
World | world music
  Afrobeat | afrobeats
  Amapiano
  Celtic
  Mariachi
  Cabaret | dark cabaret, music hall
Classical | classical music
  Baroque
  Romantic
  Contemporary Classical | modern classical, neoclassical, neo-classical
  Opera
  Impressionism
  Minimalism | post-minimalism, post minimalism
Soundtrack | score, film score, ost, video game music, game soundtrack
  Film Score
  Video Game | vgm, chiptune
Spoken Word | comedy, audiobook, podcast
";

/// Families next to each other (distance 3 at the widest focus before "anything").
const NEIGHBOURS: &[(&str, &str)] = &[
    ("electronic", "pop"),
    ("electronic", "hip hop"),
    ("electronic", "soundtrack"),
    ("pop", "rock"),
    ("pop", "r and b and soul"),
    ("pop", "latin"),
    ("rock", "metal"),
    ("rock", "blues"),
    ("rock", "country and folk"),
    ("hip hop", "r and b and soul"),
    ("hip hop", "reggae and caribbean"),
    ("r and b and soul", "jazz"),
    ("jazz", "blues"),
    ("blues", "country and folk"),
    ("reggae and caribbean", "latin"),
    ("latin", "world"),
    ("world", "reggae and caribbean"),
    ("classical", "soundtrack"),
];

struct Node {
    /// Display name.
    name: String,
    /// Normalised names from the root down to this node.
    path: Vec<String>,
}

struct Tree {
    nodes: Vec<Node>,
    /// Normalised name or alias → node.
    by_name: HashMap<String, usize>,
    /// Families' order in the tree (for sorting).
    order: HashMap<String, usize>,
}

fn tree() -> &'static Tree {
    static T: OnceLock<Tree> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tree { nodes: Vec::new(), by_name: HashMap::new(), order: HashMap::new() };
        let mut stack: Vec<String> = Vec::new();
        let mut aliases_later: Vec<(String, usize)> = Vec::new();
        for line in TREE.lines().filter(|l| !l.trim().is_empty()) {
            let depth = (line.len() - line.trim_start().len()) / 2;
            let (name, aliases) = match line.trim().split_once('|') {
                Some((n, a)) => (n.trim(), a.trim()),
                None => (line.trim(), ""),
            };
            stack.truncate(depth);
            let key = norm(name);
            stack.push(key.clone());
            let id = t.nodes.len();
            t.order.insert(key.clone(), id);
            t.nodes.push(Node { name: name.to_string(), path: stack.clone() });
            t.by_name.entry(key).or_insert(id);
            aliases_later.extend(aliases.split(',').map(norm).filter(|a| !a.is_empty()).map(|a| (a, id)));
        }
        // Real names first, aliases only where no genre has that name ("country" is the Country
        // subgenre, not the Country and Folk family it's also an alias of).
        for (a, id) in aliases_later {
            t.by_name.entry(a).or_insert(id);
        }
        t
    })
}

/// Lower case, '&' / '+' → "and", "'n'" → "and", everything but letters and digits → single spaces.
pub fn norm(s: &str) -> String {
    let s = s.to_lowercase().replace('&', " and ").replace('+', " and ").replace(" n ", " and ").replace("'n'", " and ");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

/// Where a genre sits: its path from the family down (normalised), and whether it's on the tree.
fn place(genre: &str) -> (Vec<String>, bool) {
    let t = tree();
    let g = norm(genre);
    if let Some(&id) = t.by_name.get(&g) {
        return (t.nodes[id].path.clone(), true);
    }
    // A known name inside it, on word boundaries. The last words are the genre and the ones
    // before describe it ("melodic deep house" → deep house, "industrial hip hop" → hip hop),
    // so a name the tag ends with wins; otherwise the longest one anywhere in it.
    let padded = format!(" {g} ");
    let best = t
        .by_name
        .iter()
        .filter(|(name, _)| name.len() >= 3 && padded.contains(&format!(" {name} ")))
        .max_by_key(|(name, id)| (padded.ends_with(&format!(" {name} ")), name.len(), t.nodes[**id].path.len()));
    match best {
        Some((_, &id)) => {
            let mut p = t.nodes[id].path.clone();
            p.push(g);
            (p, true)
        }
        None => (vec![g], false),
    }
}

/// How far apart two genres are (0 same … 4 unrelated); see the module docs.
pub fn distance(a: &str, b: &str) -> u8 {
    let (pa, ka) = place(a);
    let (pb, kb) = place(b);
    if pa == pb {
        return 0;
    }
    if !ka || !kb {
        // Off the tree: related only by a shared (meaningful) word.
        let wa: Vec<&str> = pa.last().map(|s| s.split(' ').filter(|w| w.len() >= 4).collect()).unwrap_or_default();
        let shared = pb.last().is_some_and(|s| s.split(' ').any(|w| wa.contains(&w)));
        return if shared { 2 } else { 4 };
    }
    let common = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
    if common == 0 {
        let (fa, fb) = (pa[0].as_str(), pb[0].as_str());
        return if NEIGHBOURS.iter().any(|&(x, y)| (x == fa && y == fb) || (x == fb && y == fa)) { 3 } else { 4 };
    }
    // Parent/child, or siblings under the same style (not just the same family).
    let (la, lb) = (pa.len(), pb.len());
    let parent_child = common == la.min(lb) && la.abs_diff(lb) == 1;
    let siblings = la == lb && common == la - 1 && common >= 2;
    if parent_child || siblings {
        1
    } else {
        2
    }
}

/// How far `g` is from a genre someone picked. Like [`distance`], except that everything
/// filed under the pick counts as the pick itself: choosing "Rock" (a family) or "Punk"
/// (a style) covers all of its subgenres at 0, so wide genres can be picked as well as
/// narrow ones.
pub fn spread(seed: &str, g: &str) -> u8 {
    let (ps, ks) = place(seed);
    let (pg, kg) = place(g);
    if ks && kg && pg.len() >= ps.len() && pg[..ps.len()] == ps[..] {
        return 0;
    }
    distance(seed, g)
}

/// The style (second level of the tree, e.g. "House" or "Punk") a genre sits under.
pub fn style(genre: &str) -> Option<String> {
    let t = tree();
    let (path, known) = place(genre);
    if !known || path.len() < 2 {
        return None;
    }
    t.by_name.get(&path[1]).filter(|&&id| t.nodes[id].path == path[..2]).map(|&id| t.nodes[id].name.clone())
}

/// A key that sorts genres along the tree, so related ones sit together
/// ("0003/0012/deep house"; off-tree genres after all of it, alphabetically).
pub fn sort_key(genre: &str) -> String {
    let t = tree();
    let (path, known) = place(genre);
    if !known {
        return format!("~/{}", path.join("/"));
    }
    let mut parts = Vec::new();
    for (i, _) in path.iter().enumerate() {
        let key = &path[i];
        match t.order.get(key).filter(|&&id| t.nodes[id].path == path[..=i]) {
            Some(id) => parts.push(format!("{id:04}")),
            None => parts.push(key.clone()),
        }
    }
    parts.join("/")
}

/// The family a genre belongs to (display name), if it's on the tree.
pub fn family(genre: &str) -> Option<String> {
    let t = tree();
    let (path, known) = place(genre);
    known.then(|| t.by_name.get(&path[0]).map(|&id| t.nodes[id].name.clone())).flatten()
}

/// Sort keys and families for a batch of genres (for the UI).
pub fn describe(genres: &[String]) -> BTreeMap<String, (String, Option<String>, Option<String>)> {
    genres.iter().map(|g| (g.clone(), (sort_key(g), family(g), style(g)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_messy_tags() {
        assert_eq!(norm("Drum & Bass"), "drum and bass");
        assert_eq!(norm("Alt-Rock"), "alt rock");
        assert_eq!(distance("DnB", "Drum and Bass"), 0);
        assert_eq!(distance("Hip-Hop", "rap"), 0);
    }

    #[test]
    fn distances_follow_the_tree() {
        assert_eq!(distance("Deep House", "Deep House"), 0);
        assert_eq!(distance("Deep House", "Tech House"), 1, "siblings");
        assert_eq!(distance("Deep House", "House"), 1, "parent");
        assert_eq!(distance("Deep House", "Melodic Techno"), 2, "same family");
        assert_eq!(distance("Deep House", "Synthpop"), 2, "synthpop is filed under electronic");
        assert_eq!(distance("Deep House", "Dance Pop"), 3, "neighbouring family");
        assert_eq!(distance("Deep House", "Death Metal"), 4);
        assert_eq!(distance("Pop Punk", "Emo"), 1);
        assert_eq!(distance("Pop Punk", "Grunge"), 2);
        assert_eq!(distance("Pop Punk", "Nu Metal"), 3);
    }

    #[test]
    fn unknown_tags_hang_off_the_closest_known_name() {
        assert_eq!(distance("Melodic Deep House", "Deep House"), 1);
        assert_eq!(distance("Melodic Deep House", "Tech House"), 2);
        assert_eq!(distance("Zydeco Stomp", "Zydeco Stomp"), 0);
        assert_eq!(distance("Zydeco Stomp", "Zydeco"), 2, "shares a word");
        assert_eq!(distance("Zydeco Stomp", "Polka"), 4);
        assert_eq!(distance("Bubblegum Bass", "Bubblegum Something"), 2);
        // The last words name the genre: these belong with hip hop / R&B, not metal / rock.
        assert_eq!(family("Industrial Hip Hop").as_deref(), Some("Hip Hop"));
        assert_eq!(family("Alternative R&B").as_deref(), Some("R&B and Soul"));
        assert_eq!(family("Experimental Rock").as_deref(), Some("Rock"));
        assert_eq!(family("Gothic").as_deref(), Some("Rock"));
        // Picking a wide genre covers everything under it.
        assert_eq!(spread("Rock", "Grunge"), 0);
        assert_eq!(spread("Rock", "Pop Punk"), 0);
        assert_eq!(spread("Punk", "Pop Punk"), 0);
        assert_eq!(spread("Punk", "Rock"), 1, "its parent");
        assert_eq!(spread("Punk", "Grunge"), 2, "same family, another style");
        assert_eq!(spread("Rock", "Death Metal"), distance("Rock", "Death Metal"));
        assert_eq!(spread("Grunge", "Rock"), 2, "narrow picks don't swallow their family");
        assert_eq!(style("Pop Punk").as_deref(), Some("Punk"));
        assert_eq!(style("Rock"), None);
    }

    #[test]
    fn sorting_groups_relatives() {
        let mut g = vec!["Death Metal", "Tech House", "Pop", "Deep House", "Techno", "House"];
        g.sort_by_key(|x| sort_key(x));
        assert_eq!(g, vec!["House", "Deep House", "Tech House", "Techno", "Pop", "Death Metal"]);
    }
}
