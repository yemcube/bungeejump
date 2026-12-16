//! Fuzzy matching of spoken or typed names ("crome", "whats app", "the paint app") against the names
//! of installed apps and known websites.

/// Lowercase, keep letters and digits, words separated by one space; drop filler words.
pub fn normalize(s: &str) -> String {
    let lower = s.to_lowercase().replace(['&', '+'], " and ");
    let words: Vec<String> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !matches!(*w, "the" | "app" | "application" | "my" | "a" | "an" | "program" | "website" | "site"))
        .map(String::from)
        .collect();
    words.join(" ")
}

/// Jaro-Winkler similarity in [0, 1].
pub fn jaro_winkler(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() || b.is_empty() {
        return if a == b { 1.0 } else { 0.0 };
    }
    let window = (a.len().max(b.len()) / 2).saturating_sub(1);
    let (mut am, mut bm) = (vec![false; a.len()], vec![false; b.len()]);
    let mut m = 0usize;
    for i in 0..a.len() {
        let lo = i.saturating_sub(window);
        let hi = (i + window + 1).min(b.len());
        for j in lo..hi {
            if !bm[j] && a[i] == b[j] {
                am[i] = true;
                bm[j] = true;
                m += 1;
                break;
            }
        }
    }
    if m == 0 {
        return 0.0;
    }
    let (mut t, mut k) = (0usize, 0usize);
    for i in 0..a.len() {
        if am[i] {
            while !bm[k] {
                k += 1;
            }
            if a[i] != b[k] {
                t += 1;
            }
            k += 1;
        }
    }
    let m = m as f32;
    let jaro = (m / a.len() as f32 + m / b.len() as f32 + (m - t as f32 / 2.0) / m) / 3.0;
    let prefix = a.iter().zip(&b).take(4).take_while(|(x, y)| x == y).count() as f32;
    jaro + prefix * 0.1 * (1.0 - jaro)
}

/// How well `query` names `name` (0..1). 1 = same name; 0.95 = all query words are whole words of the
/// name ("chrome" for "Google Chrome"); lower = spelling-alike.
pub fn score(query: &str, name: &str) -> f32 {
    let (q, n) = (normalize(query), normalize(name));
    if q.is_empty() || n.is_empty() {
        return 0.0;
    }
    if q == n || q.replace(' ', "") == n.replace(' ', "") {
        return 1.0;
    }
    let nw: Vec<&str> = n.split(' ').collect();
    let qw: Vec<&str> = q.split(' ').collect();
    if qw.iter().all(|w| nw.contains(w)) {
        // Fewer extra words in the name = better ("chrome" -> "Google Chrome" before "Web Server for Chrome").
        return 0.95 - 0.02 * (nw.len() - qw.len()) as f32;
    }
    let jw = jaro_winkler(&q.replace(' ', ""), &n.replace(' ', ""));
    // Also compare against the name's most distinctive word ("crome" vs "google chrome").
    let best_word = nw.iter().map(|w| jaro_winkler(&q.replace(' ', ""), w)).fold(0.0f32, f32::max) - 0.03;
    jw.max(best_word).min(0.94)
}

/// Best match among `names` with its score.
pub fn best<'a, I: IntoIterator<Item = &'a str>>(query: &str, names: I) -> Option<(&'a str, f32)> {
    names
        .into_iter()
        .map(|n| (n, score(query, n)))
        .fold(None, |acc: Option<(&str, f32)>, (n, sc)| match acc {
            Some((_, b)) if b >= sc => acc,
            _ => Some((n, sc)),
        })
}

/// Score at or above which a name is taken without asking.
pub const SURE: f32 = 0.9;
/// Score at or above which a name is offered as "Did you mean ...?".
pub const MAYBE: f32 = 0.78;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_names() {
        let apps = ["Google Chrome", "Web Server for Chrome", "WhatsApp", "Paint", "Figma", "Spotify", "Notion Calendar", "Notion"];
        assert_eq!(best("chrome", apps).unwrap().0, "Google Chrome");
        assert!(best("chrome", apps).unwrap().1 >= SURE);
        assert_eq!(best("whats app", apps).unwrap().0, "WhatsApp");
        assert_eq!(best("the paint app", apps).unwrap(), ("Paint", 1.0));
        assert_eq!(best("notion", apps).unwrap(), ("Notion", 1.0));
        let (n, s) = best("crome", apps).unwrap();
        assert!(n == "Google Chrome" && s >= MAYBE, "{n} {s}");
        let (n, s) = best("notes", ["Notion", "Sticky Notes"]).unwrap();
        assert!(n == "Sticky Notes" && s >= SURE, "{n} {s}");
        let (n, s) = best("figmaa", apps).unwrap();
        assert!(n == "Figma" && s >= MAYBE, "{s}");
        assert!(best("jim", apps).unwrap().1 < MAYBE);
        assert!(best("first lick", apps).unwrap().1 < MAYBE);
    }
}
