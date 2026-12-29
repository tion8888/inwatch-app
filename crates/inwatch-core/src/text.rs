//! How words are compared in searches and rules. It touches neither the database nor the network.
//!
//! Text is folded before it is compared or indexed: upper and lower case are the same, accents are
//! left out, and invisible characters are gone. Index and comparison share this code, so they agree.
use std::ops::Range;
use unicode_normalization::{UnicodeNormalization, char::decompose_compatible, is_nfc};

/// Separates the pages of a file.
pub const PAGE: char = '\x0c';

/// Scripts written without spaces between words. Each character counts as a word of its own.
fn stands_alone(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' | '\u{0e00}'..='\u{0eff}')
}
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\0')
}
/// The name of a person or a file without characters that cannot be seen. Some of them turn the text around, so that
/// `invoice\u{202e}fdp.exe` looks like a PDF. Two that Persian, Hindi and emoji need stay.
pub fn plain_name(s: &str) -> String {
    let hides = |c: char| (is_invisible(c) || matches!(c, '\u{2066}'..='\u{2069}')) && !matches!(c, '\u{200c}' | '\u{200d}');
    s.chars().filter(|c| !hides(*c)).collect()
}
fn is_accent(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

/// The composed form. Highlights are positions in this form, so show this one.
pub fn compose(s: &str) -> String {
    if is_nfc(s) { s.into() } else { s.nfc().collect() }
}

fn fold_into(composed: &str, mut push: impl FnMut(char, usize)) {
    let mut space = true;
    for (at, c) in composed.char_indices() {
        if c.is_ascii() && !c.is_ascii_whitespace() && c != '\0' {
            push(c.to_ascii_lowercase(), at);
            space = false;
            continue;
        }
        if c == PAGE {
            push(PAGE, at);
            space = true;
            continue;
        }
        if is_invisible(c) {
            continue;
        }
        let mut one = |c: char| {
            if c.is_whitespace() {
                if !space {
                    push(' ', at);
                }
                space = true;
            } else if !is_accent(c) {
                c.to_lowercase().filter(|c| !is_accent(*c)).for_each(|c| push(c, at));
                space = false;
            }
        };
        // Taking these apart would let one letter match a different one.
        if ('\u{ac00}'..='\u{d7a3}').contains(&c) || stands_alone(c) { one(c) } else { decompose_compatible(c, one) }
    }
}

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    fold_into(&compose(s), |c, _| out.push(c));
    out
}

/// Folded text that remembers where each piece came from.
pub struct Mapped {
    pub folded: String,
    from: Vec<u32>,
    composed: String,
}
impl Mapped {
    pub fn new(s: &str) -> Self {
        let composed = compose(s);
        let (mut folded, mut from) = (String::with_capacity(s.len()), Vec::with_capacity(s.len()));
        fold_into(&composed, |c, at| {
            folded.push(c);
            from.resize(folded.len(), at as u32);
        });
        Mapped { folded, from, composed }
    }
    pub fn composed(&self) -> &str {
        &self.composed
    }
    /// The same place in the composed text.
    pub fn origin(&self, r: &Range<usize>) -> Range<usize> {
        let start = self.from.get(r.start).map_or(self.composed.len(), |x| *x as usize);
        let last = self.from.get(r.end.saturating_sub(1)).map_or(start, |x| *x as usize);
        // Accents that follow belong to the last letter.
        let mut rest = self.composed[last..].char_indices();
        rest.next();
        let end = rest.find(|(_, c)| !is_accent(*c)).map_or(self.composed.len(), |(i, _)| last + i);
        start..end
    }
}

/// Puts spaces around characters that count as words of their own, for the index of whole words.
pub fn spaced(folded: &str) -> String {
    if folded.is_ascii() {
        return folded.into();
    }
    let mut out = String::with_capacity(folded.len());
    for c in folded.chars() {
        if stands_alone(c) {
            out.extend([' ', c, ' ']);
        } else {
            out.push(c);
        }
    }
    out
}

/// The words of folded text and where they are.
pub fn words(folded: &str) -> impl Iterator<Item = Range<usize>> {
    let mut chars = folded.char_indices().peekable();
    std::iter::from_fn(move || {
        loop {
            let (start, c) = chars.next()?;
            if stands_alone(c) {
                return Some(start..start + c.len_utf8());
            }
            if !c.is_alphanumeric() {
                continue;
            }
            let mut end = start + c.len_utf8();
            while let Some((i, c)) = chars.next_if(|(_, c)| c.is_alphanumeric() && !stands_alone(*c)) {
                end = i + c.len_utf8();
            }
            return Some(start..end);
        }
    })
}

/// One thing a person looks for. All text in it is folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// These whole words, in this order.
    Phrase(String),
    /// These characters anywhere, also inside a word.
    Part(String),
    /// A word that starts like this. Used for one or two characters, which would match almost anything.
    Start(String),
}

impl Term {
    /// What was typed without quotation marks. Nothing if there is nothing to look for.
    pub fn typed(s: &str) -> Option<Self> {
        let s = fold(s);
        let s = s.trim();
        if s.chars().any(stands_alone) {
            return words(s).next().is_some().then(|| Term::Phrase(s.into()));
        }
        match s.chars().count() {
            0..3 => (words(s).next()? == (0..s.len())).then(|| Term::Start(s.into())),
            _ => Some(Term::Part(s.into())),
        }
    }
    pub fn phrase(s: &str) -> Option<Self> {
        let s = fold(s);
        words(&s).next().is_some().then(|| Term::Phrase(s.trim().into()))
    }

    /// The first match at or after `from`.
    pub fn find(&self, folded: &str, from: usize) -> Option<Range<usize>> {
        let text = folded.get(from..)?;
        match self {
            Term::Part(p) => text.find(p.as_str()).map(|i| from + i..from + i + p.len()),
            Term::Start(p) => {
                let before = folded[..from].chars().next_back();
                text.match_indices(p.as_str())
                    .find(|(i, _)| !text[..*i].chars().next_back().or(before).is_some_and(char::is_alphanumeric))
                    .map(|(i, _)| from + i..from + i + p.len())
            }
            Term::Phrase(p) => {
                let wanted: Vec<&str> = words(p).map(|r| &p[r]).collect();
                let rare = wanted.iter().max_by_key(|w| w.len())?;
                text.find(*rare)?; // Almost always settles it without looking at every word.
                let mut last: std::collections::VecDeque<Range<usize>> = Default::default();
                // A word that `from` falls into does not count.
                let begins = |r: &Range<usize>| {
                    r.start > 0
                        || stands_alone(text[r.clone()].chars().next().unwrap_or(' '))
                        || !folded[..from].chars().next_back().is_some_and(char::is_alphanumeric)
                };
                for r in words(text).filter(begins) {
                    if last.len() == wanted.len() {
                        last.pop_front();
                    }
                    last.push_back(r);
                    if last.len() == wanted.len() && last.iter().zip(&wanted).all(|(r, w)| text[r.clone()] == **w) {
                        return Some(from + last[0].start..from + last[last.len() - 1].end);
                    }
                }
                None
            }
        }
    }
    pub fn is_in(&self, folded: &str) -> bool {
        self.find(folded, 0).is_some()
    }
}

/// Splits what was typed at spaces, except inside quotation marks of any style. The second value says
/// whether it was quoted. A quotation that was not closed yet reaches to the end.
pub fn pieces(typed: &str) -> Vec<(&str, bool)> {
    let mut out = vec![];
    for (i, piece) in typed.split(['"', '“', '”', '„', '«', '»']).enumerate() {
        if i % 2 == 1 {
            out.extend(Some((piece.trim(), true)).filter(|p| !p.0.is_empty()));
        } else {
            out.extend(piece.split_whitespace().map(|p| (p, false)));
        }
    }
    out
}

/// What was typed as things to look for, all of which have to be there.
pub fn terms(typed: &str) -> Vec<Term> {
    let one = |(p, quoted)| if quoted { Term::phrase(p) } else { Term::typed(p) };
    let mut out: Vec<Term> = pieces(typed).into_iter().filter_map(one).collect();
    let mut seen = vec![];
    out.retain(|t| {
        !seen.contains(t) && {
            seen.push(t.clone());
            true
        }
    });
    out
}

/// The readable text of a message.
pub fn readable(text: Option<&str>, html: Option<&str>) -> String {
    let shown = html.map(mail_parser::decoders::html::html_to_text).filter(|h| !h.trim().is_empty());
    shown.or_else(|| text.map(Into::into)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_what_looks_the_same() {
        assert_eq!(fold("Zürich\u{a0} \n CAFÉ  cafe\u{301} ﬁle"), "zurich cafe cafe file");
        assert_eq!(fold("in\u{ad}vo\u{200b}ice İstanbul"), "invoice istanbul");
        assert_eq!(fold("한글 ガ ñ"), "한글 ガ n");
        assert_eq!(fold("a\x0cb"), "a\x0cb");
    }

    #[test]
    fn a_name_looks_like_what_it_is() {
        assert_eq!(plain_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(plain_name("\u{2067}Bank\u{2069}\u{200b} \u{feff}Zürich"), "Bank Zürich");
        assert_eq!(plain_name("👩\u{200d}💻 می\u{200c}خواهم"), "👩\u{200d}💻 می\u{200c}خواهم");
    }

    #[test]
    fn typed_words_match_parts_and_quotes_match_whole_words() {
        let t = fold("Please pay the Quarterly   Invoice-2026 to bob.smith@example.com");
        let hit = |q: &str| terms(q).iter().all(|x| x.is_in(&t));
        for q in [
            "voic",
            "invoice",
            "QUART smith@ex",
            "\"quarterly invoice\"",
            "“invoice 2026”",
            "\"bob smith\"",
            "pa",
            "to \"example.com\"",
            "\"pay the",
        ] {
            assert!(hit(q), "{q}");
        }
        for q in ["\"quarter invoice\"", "\"invoice quarterly\"", "\"voice\"", "ay", "mith2", "\"pay invoice\""] {
            assert!(!hit(q), "{q}");
        }
        assert_eq!(terms("  \"\" ! ... ab \"  "), vec![Term::Part("...".into()), Term::Start("ab".into())]);
    }

    #[test]
    fn scripts_without_spaces() {
        let t = fold("明日の東京会議について");
        assert!(terms("東京").iter().all(|x| x.is_in(&t)) && terms("\"会議\"").iter().all(|x| x.is_in(&t)));
        assert!(!terms("京東").iter().all(|x| x.is_in(&t)));
        assert_eq!(spaced("a東京"), "a 東  京 ");
    }

    #[test]
    fn a_match_points_into_the_original() {
        let m = Mapped::new("Große  CAFE\u{301}S in Zürich…");
        let at = |q: &str| {
            let r = terms(q)[0].find(&m.folded, 0).unwrap();
            &m.composed()[m.origin(&r)]
        };
        assert_eq!(at("cafes"), "CAFÉS");
        assert_eq!(at("rich"), "rich");
        assert_eq!(at("zur"), "Zür");
        assert_eq!(at("\"große cafes\""), "Große  CAFÉS");
    }

    #[test]
    fn later_matches_start_after_the_first() {
        let t = "ab cab ab";
        let ab = Term::phrase("ab").unwrap();
        assert_eq!(ab.find(t, 0), Some(0..2));
        assert_eq!(ab.find(t, 1), Some(7..9));
        assert_eq!(Term::Start("ab".into()).find(t, 4), Some(7..9));
    }

    #[test]
    fn html_is_read_as_it_looks() {
        let h = "<style>p{color:red}</style><script>var hidden=1</script><table><tr><td>Total</td><td>12&nbsp;EUR</td></tr></table><p>One</p><p>T<b>w</b>o &amp; three</p>";
        let t = fold(&readable(Some("plain"), Some(h)));
        assert!(t.contains("two & three"), "{t}");
        assert!(terms("\"total 12 eur\"").iter().all(|x| x.is_in(&t)), "{t}");
        assert!(!t.contains("color") && !t.contains("hidden"), "{t}");
        assert_eq!(readable(Some("plain"), Some("<img src=x>")), "plain");
    }
}
