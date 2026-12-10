//! Unicode-aware text normalization for memory search.
//!
//! Every fact is indexed under *terms*: each word of its subject, predicate and object
//! is case-folded with full Unicode lowercasing, stripped of Latin diacritics
//! (`Grüße` → `grusse`), and expanded with a light English stem and a German
//! [CISTEM] stem. A query word matches a fact when any of its terms equals (or, for
//! terms of four or more characters, prefixes) one of the fact's terms. Indexing both
//! stems keeps search language-agnostic: no language detection is needed and mixed
//! English/German memories work out of the box.
//!
//! [CISTEM]: https://aclanthology.org/E17-2043/ (Weissweiler & Fraser, 2017)

use std::collections::BTreeSet;

/// Minimum characters for a term to be used as a prefix (`"deploy"*`) or substring
/// (trigram) pattern; shorter words only ever match whole words.
pub const MIN_PREFIX_CHARS: usize = 4;

/// Unicode lowercase + Latin diacritic folding (`Ärger` → `arger`, `ß` → `ss`).
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            match fold_char(lower) {
                Some(rep) => out.push_str(rep),
                None => out.push(lower),
            }
        }
    }
    out
}

/// Folded, whitespace-collapsed key used for exact entity comparisons
/// (deduplication, contradiction lookup, spreading activation).
pub fn fold_key(text: &str) -> String {
    fold(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Folded words of `text` (split on every non-alphanumeric character).
pub fn words(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// All index terms of one folded word: the word itself plus its English and German stems.
pub fn word_terms(word: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(3);
    for term in [word.to_owned(), stem_en(word), stem_de(word)] {
        if term.chars().count() >= 2 && !out.contains(&term) {
            out.push(term);
        }
    }
    if out.is_empty() && !word.is_empty() {
        out.push(word.to_owned());
    }
    out
}

/// Space-separated index terms of a fact (FTS5 `memory_search.terms`).
pub fn fact_terms(subject: &str, predicate: &str, object: &str) -> String {
    let mut terms = BTreeSet::new();
    for field in [subject, predicate, object] {
        for word in words(field) {
            terms.extend(word_terms(&word));
        }
    }
    terms.into_iter().collect::<Vec<_>>().join(" ")
}

/// Folded plain text of a fact for substring (trigram) search.
pub fn fact_body(subject: &str, predicate: &str, object: &str) -> String {
    [subject, predicate, object]
        .iter()
        .map(|field| words(field).join(" "))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// One content word of a recall query with its alternative index terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryToken {
    /// Folded surface form.
    pub word: String,
    /// Alternative terms (surface form, English stem, German stem).
    pub terms: Vec<String>,
}

impl QueryToken {
    /// FTS5 expression matching any of the token's terms (prefix match from
    /// [`MIN_PREFIX_CHARS`] characters on).
    pub fn fts_expr(&self) -> String {
        let parts: Vec<String> = self
            .terms
            .iter()
            .map(|t| {
                if t.chars().count() >= MIN_PREFIX_CHARS {
                    format!("\"{t}\"*")
                } else {
                    format!("\"{t}\"")
                }
            })
            .collect();
        if parts.len() == 1 {
            parts.into_iter().next().unwrap_or_default()
        } else {
            format!("({})", parts.join(" OR "))
        }
    }

    /// Whether the token is long enough for a substring (trigram) match.
    pub fn allows_substring(&self) -> bool {
        self.word.chars().count() >= MIN_PREFIX_CHARS
    }
}

/// Upper bound on query words considered (keeps the FTS work per recall bounded).
const MAX_QUERY_TOKENS: usize = 16;

/// Content words of a query (deduplicated, English/German stop words dropped unless
/// the query consists of stop words only).
pub fn query_tokens(query: &str) -> Vec<QueryToken> {
    let mut all: Vec<String> = Vec::new();
    for word in words(query) {
        if word.chars().count() >= 2 && !all.contains(&word) {
            all.push(word);
        }
    }
    let content: Vec<String> = all.iter().filter(|w| !is_stop_word(w)).cloned().collect();
    let chosen = if content.is_empty() { all } else { content };
    chosen
        .into_iter()
        .take(MAX_QUERY_TOKENS)
        .map(|word| QueryToken {
            terms: word_terms(&word),
            word,
        })
        .collect()
}

/// Small English + German stop word list (folded forms).
fn is_stop_word(word: &str) -> bool {
    const STOP: &[&str] = &[
        // English
        "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from",
        "has", "have", "how", "i", "in", "is", "it", "its", "me", "my", "of", "on", "or", "our",
        "should", "that", "the", "their", "there", "this", "to", "was", "we", "were", "what",
        "when", "where", "which", "who", "why", "will", "with", "you", "your",
        // German (folded)
        "aber", "als", "am", "an", "auf", "aus", "bei", "bin", "bis", "das", "dass", "dem", "den",
        "der", "des", "die", "du", "ein", "eine", "einem", "einen", "einer", "er", "es", "fur",
        "hat", "ich", "ihr", "im", "in", "ist", "mein", "meine", "mit", "nach", "nicht", "oder",
        "sie", "sind", "uber", "um", "und", "uns", "von", "was", "welche", "welcher", "wer", "wie",
        "wir", "wo", "zu", "zum", "zur",
    ];
    STOP.contains(&word)
}

fn fold_char(c: char) -> Option<&'static str> {
    Some(match c {
        // Combining diacritical marks (left over from decomposed input or `İ`).
        '\u{300}'..='\u{36f}' => "",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'þ' => "th",
        _ => return None,
    })
}

fn is_vowel(c: char) -> bool {
    matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// Light English stemmer (plural, `-ing`/`-ed`, a few derivational suffixes, final `e`).
///
/// Deliberately conservative: it only has to map inflected forms of one word onto the
/// same key (`deployments`/`deploying`/`deployed` → `deploy`), not produce real roots.
pub fn stem_en(word: &str) -> String {
    let mut w: Vec<char> = word.chars().collect();
    if w.len() < 4 || !w.iter().all(char::is_ascii_alphabetic) {
        return word.to_owned();
    }
    let ends = |w: &[char], suffix: &str| {
        let s: Vec<char> = suffix.chars().collect();
        w.len() > s.len() && w[w.len() - s.len()..] == s[..]
    };

    // Plurals and third person singular.
    if ends(&w, "sses") {
        w.truncate(w.len() - 2);
    } else if ends(&w, "ies") && w.len() > 4 {
        w.truncate(w.len() - 3);
        w.push('y');
    } else if ends(&w, "s") && !ends(&w, "ss") && !ends(&w, "us") && !ends(&w, "is") {
        w.pop();
    }

    // Progressive / past tense, only when a vowel remains in the stem.
    for suffix in ["ing", "ed"] {
        let n = suffix.len();
        if ends(&w, suffix) && w.len() - n >= 3 && w[..w.len() - n].iter().any(|&c| is_vowel(c)) {
            w.truncate(w.len() - n);
            // `running` → `runn` → `run`, but keep `ll`, `ss`, `zz` (`installed` → `install`).
            let len = w.len();
            if len >= 2 && w[len - 1] == w[len - 2] && !matches!(w[len - 1], 'l' | 's' | 'z') {
                w.pop();
            }
            break;
        }
    }

    // A few derivational suffixes.
    for (suffix, replacement) in [
        ("ization", "ize"),
        ("ation", "ate"),
        ("ness", ""),
        ("ment", ""),
        ("fully", ""),
        ("ful", ""),
        ("ly", ""),
    ] {
        let n = suffix.len();
        if ends(&w, suffix) && w.len() - n >= 3 {
            w.truncate(w.len() - n);
            w.extend(replacement.chars());
            break;
        }
    }

    if w.len() > 3 && w.last() == Some(&'e') {
        w.pop();
    }
    w.into_iter().collect()
}

/// German CISTEM stemmer (case-insensitive variant) on a folded word.
pub fn stem_de(word: &str) -> String {
    // Placeholders for `sch`, `ei`, `ie` and the doubled-letter marker. Private-use code
    // points never occur in folded alphanumeric words.
    const SCH: char = '\u{E000}';
    const EI: char = '\u{E001}';
    const IE: char = '\u{E002}';
    const DOUBLE: char = '\u{E003}';

    let mut w: Vec<char> = word.chars().collect();
    if w.is_empty() {
        return String::new();
    }
    // `ge` prefix of participles (`gebaut` → `baut`), only for longer words.
    if w.len() >= 6 && w[0] == 'g' && w[1] == 'e' {
        w.drain(..2);
    }
    // Digraph substitution, left to right.
    let mut sub: Vec<char> = Vec::with_capacity(w.len());
    let mut i = 0;
    while i < w.len() {
        if i + 2 < w.len() && w[i] == 's' && w[i + 1] == 'c' && w[i + 2] == 'h' {
            sub.push(SCH);
            i += 3;
        } else if i + 1 < w.len() && w[i] == 'e' && w[i + 1] == 'i' {
            sub.push(EI);
            i += 2;
        } else if i + 1 < w.len() && w[i] == 'i' && w[i + 1] == 'e' {
            sub.push(IE);
            i += 2;
        } else {
            sub.push(w[i]);
            i += 1;
        }
    }
    // Doubled letters `xx` → `x*` (non-overlapping, left to right).
    let mut w: Vec<char> = Vec::with_capacity(sub.len());
    let mut i = 0;
    while i < sub.len() {
        if i + 1 < sub.len() && sub[i] == sub[i + 1] {
            w.push(sub[i]);
            w.push(DOUBLE);
            i += 2;
        } else {
            w.push(sub[i]);
            i += 1;
        }
    }

    let ends2 =
        |w: &[char], a: char, b: char| w.len() >= 2 && w[w.len() - 2] == a && w[w.len() - 1] == b;
    while w.len() > 3 {
        if w.len() > 5 && (ends2(&w, 'e', 'm') || ends2(&w, 'e', 'r') || ends2(&w, 'n', 'd')) {
            w.truncate(w.len() - 2);
            continue;
        }
        if matches!(w.last(), Some('t' | 'e' | 's' | 'n')) {
            w.pop();
            continue;
        }
        break;
    }

    let mut out = String::with_capacity(w.len() + 4);
    let mut prev: Option<char> = None;
    for c in w {
        match c {
            DOUBLE => {
                if let Some(p) = prev {
                    push_restored(&mut out, p);
                }
            }
            other => push_restored(&mut out, other),
        }
        prev = Some(c);
    }
    out
}

fn push_restored(out: &mut String, c: char) {
    match c {
        '\u{E000}' => out.push_str("sch"),
        '\u{E001}' => out.push_str("ei"),
        '\u{E002}' => out.push_str("ie"),
        other => out.push(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_lowercases_unicode_and_strips_latin_diacritics() {
        assert_eq!(fold("Grüße aus MÜNCHEN"), "grusse aus munchen");
        assert_eq!(fold("Ærøskøbing Œuvre"), "aeroskobing oeuvre");
        assert_eq!(fold("ΣΟΦΙΑ"), "σοφια");
        assert_eq!(fold("İstanbul"), "istanbul");
        assert_eq!(fold_key("  New   York "), "new york");
    }

    #[test]
    fn english_stems_unify_inflections() {
        for w in [
            "deploy",
            "deploys",
            "deploying",
            "deployed",
            "deployment",
            "deployments",
        ] {
            assert_eq!(stem_en(w), "deploy", "{w}");
        }
        assert_eq!(stem_en("running"), "run");
        assert_eq!(stem_en("installed"), "install");
        assert_eq!(stem_en("tests"), stem_en("testing"));
        assert_eq!(stem_en("databases"), stem_en("database"));
        assert_eq!(stem_en("libraries"), "library");
        // Short or non-ASCII words stay untouched.
        assert_eq!(stem_en("bus"), "bus");
        assert_eq!(stem_en("thing"), "thing");
        assert_eq!(stem_en("straße"), "straße");
    }

    #[test]
    fn german_cistem_stems_unify_inflections() {
        assert_eq!(stem_de(&fold("Häuser")), stem_de(&fold("Haus")));
        assert_eq!(stem_de("kaffeemaschinen"), stem_de("kaffeemaschine"));
        assert_eq!(stem_de("buchern"), stem_de("bucher"));
        assert_eq!(stem_de(&fold("Bücher")), stem_de("buch"));
        assert_eq!(stem_de("gebaut"), stem_de("bauen"));
        assert_eq!(stem_de("schnelle"), stem_de("schnell"));
        assert_eq!(stem_de("kaffeemaschine"), "kaffeemaschi");
    }

    #[test]
    fn query_tokens_drop_stop_words_but_keep_stop_word_only_queries() {
        let tokens = query_tokens("Which editor does the user prefer?");
        let words: Vec<&str> = tokens.iter().map(|t| t.word.as_str()).collect();
        assert_eq!(words, ["editor", "user", "prefer"]);
        let only_stop = query_tokens("is it");
        assert_eq!(only_stop.len(), 2);
        assert_eq!(query_tokens("Grüne Tees")[0].word, "grune");
    }

    #[test]
    fn fts_expressions_use_prefixes_only_for_long_terms() {
        let t = &query_tokens("is")[0];
        assert_eq!(t.fts_expr(), "\"is\"");
        let t = &query_tokens("deployments")[0];
        assert_eq!(
            t.fts_expr(),
            "(\"deployments\"* OR \"deploy\"* OR \"deploym\"*)"
        );
    }

    #[test]
    fn fact_terms_cover_words_and_both_stems() {
        let terms = fact_terms("Häuser", "has_feature", "fast deployments");
        for expected in [
            "hauser", "hau", "has", "feature", "featur", "fast", "deploy",
        ] {
            assert!(
                terms.split(' ').any(|t| t == expected),
                "missing `{expected}` in `{terms}`"
            );
        }
    }
}
