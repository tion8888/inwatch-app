//! Prepares a message's text for reading aloud: sentences, words and how each word is said.
//!
//! Every platform uses this, whatever voice it has. Positions count UTF-16 units, as Swift,
//! JavaScript, Kotlin and C# do, and always point into the text that was given.
//!
//! In that text, an empty line separates paragraphs and a single line break is a break the sender
//! made. Mail programs also break long lines, so a sentence may continue after a single break.

/// Speech is made one phrase at a time. A longer one would delay the first sound.
const LONGEST: usize = 45;

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub start: u32,
    pub end: u32,
    /// For voices that read figures and abbreviations by themselves. Empty if nothing is said.
    pub text: String,
    /// The same in plain English words, for voices that only know words.
    pub spelled: String,
}

/// A sentence, or part of a long one.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub words: Vec<Word>,
    /// Followed by a longer pause.
    pub ends_paragraph: bool,
}

struct Token<'a> {
    text: &'a str,
    start: u32,
    end: u32,
    /// Line breaks after it.
    breaks: usize,
    /// Units since the last line break, to tell a break the sender made from a wrapped line.
    column: u32,
}

pub fn phrases(text: &str) -> Vec<Phrase> {
    let tokens = tokens(text);
    let (mut out, mut words, mut said) = (Vec::new(), Vec::new(), 0);
    for (i, t) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1);
        let paragraph = next.is_none() || t.breaks > 1 || (t.breaks == 1 && !continues(t, next.unwrap()));
        let say = said_as(t.text);
        said += usize::from(!say.is_empty());
        words.push(Word { start: t.start, end: t.end, spelled: spell(&say, next.map(|n| n.text)), text: say });
        let ends = paragraph
            || ends_sentence(t.text, next.map(|n| n.text))
            || (said >= LONGEST && t.text.ends_with([',', ';', ':']))
            || said >= 2 * LONGEST;
        if ends {
            let words = std::mem::take(&mut words);
            if said > 0 {
                out.push(Phrase { words, ends_paragraph: paragraph });
            } else if paragraph && let Some(last) = out.last_mut() {
                // Such as a line of dashes: nothing to say, but still a break.
                last.ends_paragraph = true;
            }
            said = 0;
        }
    }
    out
}

fn tokens<'a>(text: &'a str) -> Vec<Token<'a>> {
    let mut out: Vec<Token> = Vec::new();
    let (mut at, mut line, mut open) = (0u32, 0u32, None::<(usize, u32)>);
    let close = |open: &mut Option<(usize, u32)>, byte: usize, at: u32, line: u32, out: &mut Vec<Token<'a>>| {
        if let Some((b, start)) = open.take() {
            out.push(Token { text: &text[b..byte], start, end: at, breaks: 0, column: at - line });
        }
    };
    let mut before = None;
    for (byte, c) in text.char_indices() {
        if c.is_whitespace() {
            close(&mut open, byte, at, line, &mut out);
            if c == '\n' {
                line = at + 1;
                if let Some(t) = out.last_mut() {
                    t.breaks += 1;
                }
            }
        } else {
            // Chinese, Japanese and Thai do not put spaces between words.
            if (unspaced(c) && !is_closing(c)) || (before.is_some_and(unspaced) && !is_closing(c)) {
                close(&mut open, byte, at, line, &mut out);
            }
            open.get_or_insert((byte, at));
        }
        before = Some(c);
        at += c.len_utf16() as u32;
    }
    close(&mut open, text.len(), at, line, &mut out);
    out
}

fn unspaced(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}' | '\u{3000}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FF9F}' | '\u{20000}'..='\u{3FFFF}')
}
fn is_closing(c: char) -> bool {
    // Thai vowels and tone marks belong to the letter before them, as do small and long kana.
    matches!(c, '。' | '、' | '！' | '？' | '，' | '；' | '：' | '」' | '』' | '）' | '】' | '》' | 'ー' | '\u{0E30}'..='\u{0E3A}' | '\u{0E45}'..='\u{0E4E}')
        || matches!(
            c,
            'ぁ' | 'ぃ'
                | 'ぅ'
                | 'ぇ'
                | 'ぉ'
                | 'っ'
                | 'ゃ'
                | 'ゅ'
                | 'ょ'
                | 'ァ'
                | 'ィ'
                | 'ゥ'
                | 'ェ'
                | 'ォ'
                | 'ッ'
                | 'ャ'
                | 'ュ'
                | 'ョ'
        )
        || ")]}.,!?;:\"'”’…".contains(c)
}

/// Whether a single line break only wraps a long line.
fn continues(t: &Token, next: &Token) -> bool {
    let first = next.text.chars().next().unwrap();
    let listed = matches!(first, '-' | '*' | '•' | '–' | '>' | '·') || (first.is_ascii_digit() && next.text.ends_with(['.', ')']));
    // A line under 50 was not full, unless it plainly stops in the middle.
    !listed && !ends_sentence(t.text, None) && (t.column >= 50 || (t.column >= 30 && first.is_lowercase())) && !t.text.ends_with(':')
}

const ABBREVIATIONS: &[(&str, &str)] = &[
    ("mr.", "mister"),
    ("mrs.", "missus"),
    ("ms.", "miz"),
    ("dr.", "doctor"),
    ("prof.", "professor"),
    ("st.", "saint"),
    ("vs.", "versus"),
    ("vs", "versus"),
    ("e.g.", "for example"),
    ("eg.", "for example"),
    ("i.e.", "that is"),
    ("ie.", "that is"),
    ("approx.", "approximately"),
    ("dept.", "department"),
    ("est.", "estimated"),
    ("fig.", "figure"),
    ("incl.", "including"),
    ("w/", "with"),
    ("w/o", "without"),
    ("&", "and"),
    ("+", "plus"),
    ("=", "equals"),
    ("@", "at"),
    ("%", "percent"),
    ("->", "to"),
    ("→", "to"),
    ("fwd:", "forwarded:"),
    ("fw:", "forwarded:"),
];
/// These can also end a sentence, so what follows decides.
const OPEN_ABBREVIATIONS: &[(&str, &str)] = &[
    ("etc.", "et cetera"),
    ("inc.", "incorporated"),
    ("ltd.", "limited"),
    ("co.", "company"),
    ("corp.", "corporation"),
    ("jr.", "junior"),
    ("sr.", "senior"),
    ("a.m.", "A M"),
    ("p.m.", "P M"),
    ("u.s.", "U S"),
    ("u.k.", "U K"),
];
const DATE_WORDS: &[(&str, &str)] = &[
    ("jan.", "January"),
    ("feb.", "February"),
    ("mar.", "March"),
    ("apr.", "April"),
    ("jun.", "June"),
    ("jul.", "July"),
    ("aug.", "August"),
    ("sep.", "September"),
    ("sept.", "September"),
    ("oct.", "October"),
    ("nov.", "November"),
    ("dec.", "December"),
    ("mon.", "Monday"),
    ("tue.", "Tuesday"),
    ("tues.", "Tuesday"),
    ("wed.", "Wednesday"),
    ("thu.", "Thursday"),
    ("thurs.", "Thursday"),
    ("fri.", "Friday"),
];
fn look(list: &[(&str, &'static str)], word: &str) -> Option<&'static str> {
    list.iter().find(|(a, _)| a.eq_ignore_ascii_case(word)).map(|(_, b)| *b)
}

fn starts_sentence(word: &str) -> bool {
    word.chars().find(|c| c.is_alphanumeric()).is_none_or(|c| !c.is_lowercase())
}
fn ends_sentence(word: &str, next: Option<&str>) -> bool {
    let bare = word.trim_end_matches(['"', '\'', ')', ']', '”', '’', '»', '」', '』', '）', '*', '_']);
    if bare.ends_with(['。', '！', '？']) {
        return true;
    }
    if !bare.ends_with(['.', '!', '?', '…']) || next.is_some_and(|n| !starts_sentence(n)) {
        return false;
    }
    let bare = bare.trim_start_matches(['(', '[', '"', '\'', '“', '‘']);
    if !bare.ends_with('.') {
        return true;
    }
    // "A. Smith" is one name, "1." starts a list item.
    let stem = &bare[..bare.len() - 1];
    let single = stem.chars().count() == 1 && stem != "I" && stem.chars().all(char::is_alphanumeric);
    look(ABBREVIATIONS, bare).is_none() && !(look(DATE_WORDS, bare).is_some() && next.is_some()) && !(single && next.is_some())
}

/// What a token is read as in any language. Addresses are shortened, because nobody wants to hear them in full.
fn said_as(token: &str) -> String {
    let core = token.trim_matches(['<', '>', '(', ')', '[', ']', '"', '“', '”', '*', '_', '|', '~', '`', '{', '}']);
    let tail: String = core.chars().rev().take_while(|c| ".,!?;:".contains(*c)).collect::<Vec<_>>().into_iter().rev().collect();
    let body = &core[..core.len() - tail.len()];
    let lower = body.to_ascii_lowercase();
    let address = ["https://", "http://", "www.", "mailto:"].iter().find(|p| lower.starts_with(**p));
    if let Some(p) = address {
        let rest = if *p == "www." { body } else { &body[p.len()..] };
        let host = rest.split(['/', '?', '#']).next().unwrap_or("").trim_start_matches("www.");
        return format!("{host}{tail}");
    }
    if !core.chars().any(|c| c.is_alphanumeric()) {
        // Punctuation alone, except the signs that are words.
        return if look(ABBREVIATIONS, core).is_some() { core.into() } else { String::new() };
    }
    // Reference numbers, tracking codes and keys.
    if body.chars().count() > 40 && !body.contains(['-', '/']) && body.is_ascii() {
        return tail;
    }
    core.chars()
        .filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}' | '\u{034F}' | '\u{FE0F}'))
        .collect()
}

/// Writes figures, signs and abbreviations as English words. Ends with the token's own punctuation.
fn spell(token: &str, next: Option<&str>) -> String {
    if token.is_empty() {
        return String::new();
    }
    let known = look(ABBREVIATIONS, token).or_else(|| look(DATE_WORDS, token));
    if let Some(w) = known {
        return w.into();
    }
    let mut body = token.trim_end_matches(['.', ',', '!', '?', ';', ':', '…']);
    let mut tail = token[body.len()..].to_string();
    if let Some(w) = look(OPEN_ABBREVIATIONS, &format!("{body}.")).filter(|_| tail.starts_with('.')) {
        let more = if next.is_none_or(starts_sentence) && tail.len() == 1 && next.is_none() { "." } else { &tail[1..] };
        return format!("{w}{more}");
    }
    if let Some(w) = look(ABBREVIATIONS, body) {
        return format!("{w}{tail}");
    }
    body = body.trim_start_matches(['\'', '‘']);
    if tail.starts_with("..") || tail.starts_with('…') {
        tail = "…".into();
    }
    let words = spell_body(body, next);
    if words.is_empty() { words } else { format!("{words}{}", tail.chars().next().map(String::from).unwrap_or_default()) }
}

fn spell_body(s: &str, next: Option<&str>) -> String {
    if !s.bytes().any(|b| b.is_ascii_digit()) {
        return spell_letters(s);
    }
    money(s, next)
        .or_else(|| clock(s))
        .or_else(|| date(s))
        .or_else(|| phone(s))
        .or_else(|| range(s))
        .or_else(|| figure(s))
        .unwrap_or_else(|| mixed(s))
}

/// Names, addresses and words joined by signs.
fn spell_letters(s: &str) -> String {
    let address = s.contains('@') || domain(s);
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '@' if s.len() > 1 && !s.starts_with('@') => out.push_str(" at "),
            '.' if address => out.push_str(" dot "),
            '_' | '/' | '\\' | '-' | '–' | '—' | '|' | '(' | ')' | '[' | ']' | '#' | '@' | '"' | '“' | '”' | '…' | ',' | ';' | ':'
            | '=' | '*' | '<' | '>' | '^' | '~' => out.push(' '),
            '&' => out.push_str(" and "),
            '+' => out.push_str(" plus "),
            '’' | '‘' => out.push('\''),
            // Pictures such as emoji are not read.
            c if c.is_alphanumeric() || c == '\'' || c == '.' || c == '!' || c == '?' => out.push(c),
            _ => {}
        }
    }
    // "e.g" and "U.S.A" are letters, not the ends of sentences.
    let out = if address { out } else { out.replace(['.', '!', '?'], " ") };
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn domain(s: &str) -> bool {
    let Some((name, end)) = s.rsplit_once('.') else { return false };
    name.chars().filter(|c| c.is_alphabetic()).count() > 1 && end.len() >= 2 && end.bytes().all(|b| b.is_ascii_lowercase())
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn number(n: u64) -> String {
    let join = |head: String, rest: u64| if rest == 0 { head } else { format!("{head} {}", number(rest)) };
    match n {
        0..20 => ONES[n as usize].into(),
        20..100 => join(TENS[n as usize / 10].into(), n % 10),
        100..1000 => join(format!("{} hundred", ONES[n as usize / 100]), n % 100),
        _ => {
            let (size, name) = [(1_000_000_000_000, "trillion"), (1_000_000_000, "billion"), (1_000_000, "million"), (1000, "thousand")]
                .into_iter()
                .find(|(s, _)| n >= *s)
                .unwrap();
            join(format!("{} {name}", number(n / size)), n % size)
        }
    }
}
fn ordinal(n: u64) -> String {
    let all = number(n);
    let (head, last) = all.rsplit_once(' ').map_or(("", all.as_str()), |(h, l)| (h, l));
    let last = match last {
        "one" => "first".into(),
        "two" => "second".into(),
        "three" => "third".into(),
        "five" => "fifth".into(),
        "eight" => "eighth".into(),
        "nine" => "ninth".into(),
        "twelve" => "twelfth".into(),
        l if l.ends_with('y') => format!("{}ieth", &l[..l.len() - 1]),
        l => format!("{l}th"),
    };
    format!("{head} {last}").trim().into()
}
fn year(n: u64) -> String {
    match n {
        2000..2010 => number(n),
        _ if n.is_multiple_of(100) => format!("{} hundred", number(n / 100)),
        _ if n % 100 < 10 => format!("{} oh {}", number(n / 100), number(n % 100)),
        _ => format!("{} {}", number(n / 100), number(n % 100)),
    }
}
fn digits(s: &str) -> String {
    s.bytes().filter(u8::is_ascii_digit).map(|b| ONES[usize::from(b - b'0')]).collect::<Vec<_>>().join(" ")
}
/// "1,250" but not "1,2".
fn whole(s: &str) -> Option<u64> {
    let mut groups = s.split(',');
    let first = groups.next()?;
    let mut all = first.to_string();
    let mut grouped = false;
    for g in groups {
        if g.len() != 3 || first.len() > 3 {
            return None;
        }
        grouped = true;
        all.push_str(g);
    }
    let plain = !all.is_empty() && all.len() <= 15 && all.bytes().all(|b| b.is_ascii_digit()) && (!grouped || !first.is_empty());
    plain.then(|| all.parse().ok()).flatten()
}
fn decimal(s: &str) -> Option<String> {
    match s.split_once('.') {
        None => whole(s).map(number),
        Some((a, b)) if !b.is_empty() && b.bytes().all(|b| b.is_ascii_digit()) => {
            Some(format!("{} point {}", if a.is_empty() { "zero".into() } else { number(whole(a)?) }, digits(b)))
        }
        _ => None,
    }
}
fn magnitude(s: &str) -> (&str, &'static str) {
    for (end, name) in [
        ("k", " thousand"),
        ("K", " thousand"),
        ("M", " million"),
        ("m", " million"),
        ("bn", " billion"),
        ("B", " billion"),
        ("T", " trillion"),
    ] {
        if let Some(n) = s.strip_suffix(end) {
            return (n, name);
        }
    }
    (s, "")
}

fn money(s: &str, next: Option<&str>) -> Option<String> {
    let (minus, s) = s.strip_prefix(['-', '−']).map_or(("", s), |s| ("minus ", s));
    let s = ["US", "CA", "AU", "NZ"].iter().find_map(|p| s.strip_prefix(p).filter(|r| r.starts_with('$'))).unwrap_or(s);
    let mark = s.chars().next()?;
    let (one, many, cent) = match mark {
        '$' => ("dollar", "dollars", "cent"),
        '€' => ("euro", "euros", "cent"),
        '£' => ("pound", "pounds", "penny"),
        '¥' => ("yen", "yen", ""),
        '₹' => ("rupee", "rupees", "paisa"),
        _ => return None,
    };
    let rest = &s[mark.len_utf8()..];
    if let Some((a, b)) = rest.split_once(['-', '–']) {
        let b = b.trim_start_matches(mark);
        let (b, size) = magnitude(b);
        return Some(format!("{minus}{} to {}{size} {many}", decimal(magnitude(a).0)?, decimal(b)?));
    }
    let (rest, plus) = rest.strip_suffix('+').map_or((rest, ""), |r| (r, " plus"));
    let (n, size) = magnitude(rest);
    // "$2.5 million" says dollars after the next word, which has its own place, so here it stays short.
    let later = next.is_some_and(|w| {
        ["million", "billion", "trillion", "thousand"].contains(&w.trim_end_matches(['.', ',', ';']).to_ascii_lowercase().as_str())
    });
    if later {
        return Some(format!("{minus}{}", decimal(n)?));
    }
    if !size.is_empty() {
        return Some(format!("{minus}{}{size} {many}{plus}", decimal(n)?));
    }
    match n.split_once('.') {
        Some((a, b)) if b.len() == 2 => {
            let (a, b) = (whole(a)?, b.parse::<u64>().ok()?);
            let main = format!("{} {}", number(a), if a == 1 { one } else { many });
            let cents = match (cent, b) {
                (_, 0) => String::new(),
                ("penny", 1) => " and one penny".into(),
                ("penny", b) => format!(" and {} pence", number(b)),
                ("paisa", b) => format!(" and {} paise", number(b)),
                (c, 1) => format!(" and one {c}"),
                (c, b) => format!(" and {} {c}s", number(b)),
            };
            Some(if a == 0 && b > 0 { format!("{minus}{}{plus}", &cents[5..]) } else { format!("{minus}{main}{cents}{plus}") })
        }
        Some(_) => Some(format!("{minus}{} {many}{plus}", decimal(n)?)),
        None => whole(n).map(|a| format!("{minus}{} {}{plus}", number(a), if a == 1 { one } else { many })),
    }
}

fn clock(s: &str) -> Option<String> {
    if let Some((a, b)) = s.split_once(['-', '–']) {
        // "3:00-4:30pm". Without a colon it is some other range.
        return if s.contains(':') || half(b).1.is_some() { Some(format!("{} to {}", time(a)?, time(b)?)) } else { None };
    }
    if s.contains(':') || half(s).1.is_some() { time(s) } else { None }
}
fn half(s: &str) -> (&str, Option<&'static str>) {
    let l = s.to_ascii_lowercase();
    for (end, say) in [("am", " A M"), ("pm", " P M"), ("a.m", " A M"), ("p.m", " P M")] {
        if l.ends_with(end) && l.len() > end.len() && l.as_bytes()[l.len() - end.len() - 1].is_ascii_digit() {
            return (&s[..s.len() - end.len()], Some(say));
        }
    }
    (s, None)
}
fn time(s: &str) -> Option<String> {
    let (s, day) = half(s);
    let mut parts = s.split(':');
    let hour = parts.next().filter(|h| h.len() <= 2)?.parse::<u64>().ok().filter(|h| *h < 25)?;
    let minute = match parts.next() {
        Some(m) if m.len() == 2 => Some(m.parse::<u64>().ok().filter(|m| *m < 60)?),
        Some(_) => return None,
        None => None,
    };
    let seconds = parts.next().map(|s| s.parse::<u64>().ok()).unwrap_or(Some(0))?;
    let mut out = number(hour);
    match minute {
        None => {}
        Some(0) if day.is_none() && hour <= 12 => out += " o'clock",
        Some(0) if day.is_none() => out += " hundred",
        Some(0) => {}
        Some(m) if m < 10 => out += &format!(" oh {}", number(m)),
        Some(m) => out += &format!(" {}", number(m)),
    }
    if seconds > 0 {
        out += &format!(" and {} seconds", number(seconds));
    }
    Some(out + day.unwrap_or(""))
}

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
fn date(s: &str) -> Option<String> {
    let mark = if s.contains('/') { '/' } else { '-' };
    let p: Vec<&str> = s.split(mark).collect();
    let n: Vec<u64> = p.iter().map(|x| if x.bytes().all(|b| b.is_ascii_digit()) { x.parse().ok() } else { None }).collect::<Option<_>>()?;
    let (y, m, d) = match (n.as_slice(), mark) {
        ([y, m, d], _) if p[0].len() == 4 => (Some(*y), *m, *d),
        // Which comes first differs by country. Above 12, only one reading is possible.
        ([a, b, y], '/') if p[2].len() == 4 || p[2].len() == 2 => {
            let y = if *y < 100 { 2000 + y } else { *y };
            if *a > 12 { (Some(y), *b, *a) } else { (Some(y), *a, *b) }
        }
        _ => return None,
    };
    let month = MONTHS.get(usize::try_from(m).ok()?.checked_sub(1)?)?;
    (1..=31).contains(&d).then(|| format!("{month} {}{}", ordinal(d), y.map(|y| format!(" {}", year(y))).unwrap_or_default()))
}

/// Figure by figure.
fn phone(s: &str) -> Option<String> {
    let n = s.bytes().filter(u8::is_ascii_digit).count();
    let shape = s.bytes().all(|b| b.is_ascii_digit() || b"+-().".contains(&b));
    let split = s.matches(['-', '.', ')']).count() >= 2 || s.starts_with('+') || (s.contains('-') && n == 7 && s.find('-') == Some(3));
    (shape && split && (7..=15).contains(&n)).then(|| {
        let plus = if s.starts_with('+') { "plus " } else { "" };
        format!("{plus}{}", s.split(['-', '.', '(', ')', '+']).filter(|p| !p.is_empty()).map(digits).collect::<Vec<_>>().join(" "))
    })
}

fn range(s: &str) -> Option<String> {
    let (a, b) = s.split_once(['-', '–']).filter(|(a, _)| !a.is_empty())?;
    let (a, b) = (figure(a)?, figure(b)?);
    Some(format!("{a} to {b}"))
}

fn figure(s: &str) -> Option<String> {
    let l = s.to_ascii_lowercase();
    for end in ["st", "nd", "rd", "th"] {
        if let Some(n) = l.strip_suffix(end).and_then(whole) {
            return Some(ordinal(n));
        }
    }
    if let Some(n) = s.strip_prefix('#') {
        return whole(n).map(|n| format!("number {}", number(n)));
    }
    if let Some(n) = s.strip_prefix('~') {
        return Some(format!("about {}", figure(n)?));
    }
    if let Some(n) = s.strip_prefix(['-', '−']) {
        return Some(format!("minus {}", figure(n)?));
    }
    if let Some(n) = s.strip_prefix('+') {
        return Some(format!("plus {}", figure(n)?));
    }
    if let Some(n) = s.strip_suffix('+') {
        return Some(format!("{} plus", figure(n)?));
    }
    if let Some(n) = s.strip_suffix('%') {
        return Some(format!("{} percent", decimal(n)?));
    }
    if let Some(n) = s.strip_suffix(['x', '×']) {
        return Some(format!("{} times", decimal(n)?));
    }
    if let Some((a, b)) = s.split_once('/') {
        return match (whole(a)?, whole(b)?) {
            (1, 2) => Some("one half".into()),
            (24, 7) => Some("twenty four seven".into()),
            (a, b) => Some(format!("{} {}", number(a), number(b))),
        };
    }
    if let Some(n) = whole(s).filter(|n| s.len() == 4 && (1900..2100).contains(n)) {
        return Some(year(n));
    }
    // Long figures without commas are references, and a leading zero is not a quantity either.
    if s.bytes().all(|b| b.is_ascii_digit()) && (s.len() > 6 || (s.len() > 1 && s.starts_with('0'))) {
        return Some(digits(s));
    }
    let (n, size) = magnitude(s);
    decimal(n).map(|n| n + size)
}

/// "Q3", "B2B", "v1.2.3" and "INV-20417": letters and figures in turn.
fn mixed(s: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let figures = c.is_ascii_digit();
        let end = rest.find(|x: char| x.is_ascii_digit() != figures).unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        let part_words = if figures {
            if part.len() > 4 || (part.len() > 1 && part.starts_with('0')) { digits(part) } else { number(part.parse().unwrap_or(0)) }
        } else if part == "." {
            "point".into()
        } else {
            spell_letters(part)
        };
        if !part_words.is_empty() {
            out.push(part_words);
        }
        rest = after;
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<String> {
        phrases(text)
            .iter()
            .map(|p| p.words.iter().filter(|w| !w.spelled.is_empty()).map(|w| w.spelled.as_str()).collect::<Vec<_>>().join(" "))
            .collect()
    }
    fn one(text: &str) -> String {
        read(text).join(" | ")
    }

    #[test]
    fn sentences() {
        assert_eq!(
            read("Hi Dana,\n\nThanks for the call. Is Friday OK? Great!"),
            ["Hi Dana,", "Thanks for the call.", "Is Friday OK?", "Great!"]
        );
        assert_eq!(
            one("Dr. A. Smith met Mrs. Lee at 3 p.m. on Mon. Dec. 7."),
            "doctor A. Smith met missus Lee at three P M on Monday December seven."
        );
        assert_eq!(read("We sell pens, etc. and paper. Bye"), ["We sell pens, et cetera and paper.", "Bye"]);
        assert_eq!(read("He said \"stop.\" Then he left."), ["He said stop.", "Then he left."]);
    }
    #[test]
    fn wrapped_lines_continue_and_short_ones_do_not() {
        let wrapped = "I have attached the full spreadsheet together with the notes\nfrom our meeting on Tuesday.";
        assert_eq!(read(wrapped).len(), 1);
        assert_eq!(read("Best regards,\nDana Example\nHead of Things"), ["Best regards,", "Dana Example", "Head of Things"]);
        assert_eq!(read("Here is what we still need to do before the launch\n- Fix it\n- Ship it").len(), 3);
    }
    #[test]
    fn figures() {
        for (a, b) in [
            ("$1,250.50", "one thousand two hundred fifty dollars and fifty cents"),
            ("$1", "one dollar"),
            ("$0.99", "ninety nine cents"),
            ("$3.5M", "three point five million dollars"),
            ("€20-30", "twenty to thirty euros"),
            ("£5.01", "five pounds and one penny"),
            ("15%", "fifteen percent"),
            ("3:30pm", "three thirty P M"),
            ("9:05", "nine oh five"),
            ("10:00", "ten o'clock"),
            ("2-3pm", "two to three P M"),
            ("12/23/2026", "December twenty third twenty twenty six"),
            ("2026-12-23", "December twenty third twenty twenty six"),
            ("23/12/2026", "December twenty third twenty twenty six"),
            ("2005", "two thousand five"),
            ("1st", "first"),
            ("22nd", "twenty second"),
            ("30th", "thirtieth"),
            ("555-0142", "five five five zero one four two"),
            ("+1-202-555-0142", "plus one two zero two five five five zero one four two"),
            ("3-5", "three to five"),
            ("#12", "number twelve"),
            ("Q3", "Q three"),
            ("INV-20417", "INV two zero four one seven"),
            ("300,000", "three hundred thousand"),
            ("0.5", "zero point five"),
            ("24/7", "twenty four seven"),
            ("1,2", "one two"),
            ("007", "zero zero seven"),
        ] {
            assert_eq!(one(a), b, "{a}");
        }
    }
    #[test]
    fn addresses_are_short() {
        assert_eq!(one("See https://www.example.com/a/b?utm=1."), "See example dot com.");
        assert_eq!(one("Write to dana@example.com, please"), "Write to dana at example dot com, please");
        assert_eq!(phrases("See https://example.com/a.")[0].words[1].text, "example.com.");
    }
    #[test]
    fn nothing_to_say() {
        assert!(phrases("").is_empty());
        assert!(phrases("-----\n\n***  \u{200B}\u{200C} \u{1F600}").is_empty());
        let p = phrases("Hello \u{1F600} there");
        assert_eq!(p[0].words.len(), 3);
        assert_eq!(p[0].words[1].spelled, "");
    }
    #[test]
    fn positions_are_utf16() {
        let text = "Caf\u{e9} \u{1F600} time — “now”";
        let units: Vec<u16> = text.encode_utf16().collect();
        let p = phrases(text);
        let words: Vec<String> = p[0].words.iter().map(|w| String::from_utf16(&units[w.start as usize..w.end as usize]).unwrap()).collect();
        assert_eq!(words, ["Caf\u{e9}", "\u{1F600}", "time", "—", "“now”"]);
    }
    #[test]
    fn languages_without_spaces() {
        let p = phrases("今日は晴れです。明日は雨。");
        assert_eq!(p.len(), 2);
        assert!(p[0].words.len() > 3);
        assert_eq!(p[0].words.last().unwrap().text, "す。");
    }
    /// Mail can contain anything, so no text may cause a panic, and positions stay in order.
    #[test]
    fn any_text_is_safe() {
        let parts = [
            "$",
            "€",
            "1",
            "0",
            ",",
            ".",
            ":",
            "-",
            "–",
            "/",
            "#",
            "%",
            "am",
            "pm",
            "k",
            "é",
            "\u{1F600}",
            " ",
            "\n",
            "@",
            "+",
            "(",
            "’",
            "st",
            "今",
            "99999999999999999999",
            "w/",
            "x",
            "~",
        ];
        let mut seed = 7u64;
        for _ in 0..200_000 {
            let mut s = String::new();
            for _ in 0..6 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s.push_str(parts[(seed >> 33) as usize % parts.len()]);
            }
            let mut last = 0;
            for w in phrases(&s).iter().flat_map(|p| &p.words) {
                assert!(w.start >= last && w.end > w.start, "{s:?}");
                assert!(w.text.is_empty() || !w.spelled.bytes().any(|b| b.is_ascii_digit()), "{s:?} {w:?}");
                last = w.end;
            }
        }
    }
}
