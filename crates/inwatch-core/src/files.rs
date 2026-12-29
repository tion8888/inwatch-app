//! Reads the text inside attachments, so that searches find it.
//!
//! Attachments come from strangers. Each file is read on a thread of its own, with limits on size and
//! time, and a file whose reader gives up is only a file without text. A reader that runs out of stack would still end
//! the whole app, so readers must have a limit on nesting. `survives_deep_nesting` checks that.
use crate::text::{PAGE, readable};
use encoding_rs::{UTF_8, WINDOWS_1252};
use office_oxide::{
    Document, DocumentFormat,
    options::{OnIncomplete, ParseOptions},
};
use std::{io::Cursor, sync::mpsc, time::Duration};

/// Larger files are not downloaded for searching.
pub const LARGEST: i64 = 30_000_000;
/// The most text kept from one file.
const MOST_TEXT: usize = 2_000_000;
const TIME: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Office(DocumentFormat),
    Text,
    Html,
    Message,
}

/// How to read a file, going by its name and then by its type. Nothing if it holds no text we can read.
pub fn kind(name: &str, mime: &str) -> Option<Kind> {
    use DocumentFormat::*;
    let ending = name.rsplit_once('.').map(|(_, e)| e.trim().to_ascii_lowercase()).unwrap_or_default();
    Some(match ending.as_str() {
        "pdf" => Kind::Pdf,
        "docx" | "docm" | "dotx" => Kind::Office(Docx),
        "xlsx" | "xlsm" | "xltx" => Kind::Office(Xlsx),
        "pptx" | "pptm" | "ppsx" => Kind::Office(Pptx),
        "doc" | "dot" => Kind::Office(Doc),
        "xls" => Kind::Office(Xls),
        "ppt" | "pps" => Kind::Office(Ppt),
        "txt" | "text" | "csv" | "tsv" | "md" | "log" | "json" | "xml" | "yaml" | "yml" | "ics" | "vcf" => Kind::Text,
        "htm" | "html" => Kind::Html,
        "eml" => Kind::Message,
        _ => match mime.to_ascii_lowercase().as_str() {
            "application/pdf" => Kind::Pdf,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Kind::Office(Docx),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Kind::Office(Xlsx),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => Kind::Office(Pptx),
            "application/msword" => Kind::Office(Doc),
            "application/vnd.ms-excel" => Kind::Office(Xls),
            "application/vnd.ms-powerpoint" => Kind::Office(Ppt),
            "text/html" => Kind::Html,
            "message/rfc822" => Kind::Message,
            m if m.starts_with("text/") => Kind::Text,
            _ => return None,
        },
    })
}

/// What a file says, and why that is not all of it, if so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    pub problem: Option<String>,
}
fn nothing(why: impl Into<String>) -> Text {
    Text { text: String::new(), problem: Some(why.into()) }
}

/// Blocks until the file is read or its time is up.
pub fn read(kind: Kind, data: Vec<u8>) -> Text {
    let (done, wait) = mpsc::channel();
    // It says nothing if it crashes. The thread cannot be stopped, but it can be left behind.
    let work = move || drop(done.send(cut(read_now(kind, data))));
    if std::thread::Builder::new().name("inwatch-file".into()).stack_size(16 << 20).spawn(work).is_err() {
        return nothing("This computer is too busy to read it");
    }
    wait.recv_timeout(TIME).unwrap_or_else(|e| match e {
        mpsc::RecvTimeoutError::Timeout => nothing("Reading it took too long"),
        mpsc::RecvTimeoutError::Disconnected => nothing("The file is damaged"),
    })
}

fn cut(mut t: Text) -> Text {
    if t.text.len() > MOST_TEXT {
        t.text.truncate(t.text.floor_char_boundary(MOST_TEXT));
        t.problem = Some("Only the first part could be read".into());
    }
    t
}

fn read_now(kind: Kind, data: Vec<u8>) -> Text {
    match kind {
        Kind::Pdf => pdf(data),
        Kind::Office(f) => office(f, data),
        Kind::Text => decode(&data).into(),
        Kind::Html => readable(None, Some(&decode(&data))).into(),
        Kind::Message => message(&data),
    }
}
impl From<String> for Text {
    fn from(text: String) -> Self {
        Text { text, problem: None }
    }
}

fn decode(data: &[u8]) -> String {
    // A mark at the start says which it is. Without one, old files are most often Windows text.
    let e = encoding_rs::Encoding::for_bom(data).map_or(UTF_8, |(e, _)| e);
    let (s, _, bad) = e.decode(data);
    if bad { WINDOWS_1252.decode(data).0.into() } else { s.into() }
}

fn message(data: &[u8]) -> Text {
    let Some(m) = mail_parser::MessageParser::default().parse(data) else { return nothing("The file is damaged") };
    let names = m.attachments().filter_map(|a| a.attachment_name()).collect::<Vec<_>>().join("\n");
    let body = readable(m.body_text(0).as_deref(), m.body_html(0).as_deref());
    format!("{}\n{body}\n{names}", m.subject().unwrap_or("")).into()
}

fn office(f: DocumentFormat, data: Vec<u8>) -> Text {
    let mut o = ParseOptions::strict();
    o.on_incomplete = OnIncomplete::Report;
    match Document::from_reader_with(Cursor::new(data), f, &o) {
        Ok(d) => d.plain_text().into(),
        Err(_) => nothing("The file is damaged or has a password"),
    }
}

fn pdf(data: Vec<u8>) -> Text {
    let Ok(d) = pdf_oxide::PdfDocument::from_bytes(data) else { return nothing("The file is damaged") };
    if d.is_encrypted() && !d.authenticate(b"").unwrap_or(false) {
        return nothing("The file has a password");
    }
    let Ok(pages) = d.page_count() else { return nothing("The file is damaged") };
    let (mut text, mut bad) = (String::new(), 0);
    for i in 0..pages {
        if i > 0 {
            text.push(PAGE);
        }
        match d.extract_text(i) {
            // A page break inside a page would shift the numbers of all that follow.
            Ok(t) => text.push_str(&t.replace(PAGE, "\n")),
            Err(_) => bad += 1,
        }
        if text.len() > MOST_TEXT {
            break;
        }
    }
    let problem = if bad > 0 {
        Some(format!("{bad} of {pages} pages could not be read"))
    } else if text.chars().all(|c| c.is_whitespace()) {
        Some("It has no text, only pictures".into())
    } else {
        None
    };
    Text { text, problem }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{fold, terms};
    use office_oxide::DocumentFormat::*;

    const PDF: &[u8] = include_bytes!("../tests/data/two-pages.pdf");
    const DOCX: &[u8] = include_bytes!("../tests/data/letter.docx");
    const XLSX: &[u8] = include_bytes!("../tests/data/table.xlsx");
    const PPTX: &[u8] = include_bytes!("../tests/data/slides.pptx");

    fn says(t: &Text, what: &str) -> bool {
        terms(what).iter().all(|x| x.is_in(&fold(&t.text)))
    }

    #[test]
    fn knows_what_it_can_read() {
        assert_eq!(kind("Report.PDF", "application/octet-stream"), Some(Kind::Pdf));
        assert_eq!(kind("", "message/rfc822"), Some(Kind::Message));
        assert_eq!(kind("notes", "text/plain"), Some(Kind::Text));
        assert_eq!(kind("photo.jpg", "image/jpeg"), None);
        assert_eq!(kind("archive.zip", "application/zip"), None);
    }

    #[test]
    fn reads_each_kind_of_file() {
        let p = read(Kind::Pdf, PDF.into());
        assert_eq!(p.problem, None);
        let pages: Vec<Text> = p.text.split(PAGE).map(|t| Text::from(t.to_string())).collect();
        assert_eq!(pages.len(), 2);
        assert!(says(&pages[0], "\"quarterly invoice\" zurich") && says(&pages[1], "zebrafinch"));
        assert!(says(&read(Kind::Office(Docx), DOCX.into()), "\"warranty agreement\" zurich"));
        assert!(says(&read(Kind::Office(Xlsx), XLSX.into()), "\"consulting march\" 1250"));
        assert!(says(&read(Kind::Office(Pptx), PPTX.into()), "roadmap \"second slide\""));
        assert!(says(&read(Kind::Text, b"\xff\xfeh\0i\0t\0".to_vec()), "hit"));
        assert!(says(&read(Kind::Text, b"caf\xe9".to_vec()), "cafe"));
        assert!(says(&read(Kind::Html, b"<p>One<br>two".to_vec()), "\"one two\""));
        let m = b"Subject: Old thread\r\nContent-Type: text/plain\r\n\r\nSee you there".to_vec();
        assert!(says(&read(Kind::Message, m), "\"old thread\" \"see you\""));
    }

    fn page(contents: &str, more: &str) -> Vec<u8> {
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>{more}>>"),
            format!("<</Length {}>>stream\n{contents}\nendstream", contents.len()),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into(),
        ];
        let (mut pdf, mut places) = ("%PDF-1.7\n".to_string(), String::new());
        for (i, o) in objects.iter().enumerate() {
            places += &format!("{:010} 00000 n \n", pdf.len());
            pdf += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let at = pdf.len();
        pdf += &format!("xref\n0 6\n0000000000 65535 f \n{places}trailer<</Size 6/Root 1 0 R>>\nstartxref\n{at}\n%%EOF");
        pdf.into_bytes()
    }

    /// Without a limit, each of these uses up the stack, which ends the process and with it this test.
    #[test]
    fn survives_deep_nesting() {
        const N: usize = 200_000;
        let text = "BT /F1 12 Tf 10 10 Td (hello) Tj ET";
        assert!(says(&read(Kind::Pdf, page(text, "")), "hello"));
        let nested = |open: &str, close: &str| open.repeat(N) + "1" + &close.repeat(N);
        for (open, close) in [("[", "]"), ("<</A ", ">>"), ("[<</A ", ">>]")] {
            read(Kind::Pdf, page(text, &format!("/X {}", nested(open, close))));
            read(Kind::Pdf, page(&format!("BT /F1 12 Tf {} TJ ET", nested(open, close)), ""));
            read(Kind::Pdf, page(&format!("/A {} BDC {text} EMC", nested(open, close)), ""));
        }
        read(Kind::Html, "<div>".repeat(N).into_bytes());
        read(Kind::Message, b"Content-Type: message/rfc822\r\n\r\n".repeat(N));
    }

    /// Damaged files must end in an answer, never in a crash or a wait.
    #[test]
    fn survives_damaged_files() {
        let mut x = 7u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as usize
        };
        for (k, good) in [
            (Kind::Pdf, PDF),
            (Kind::Office(Docx), DOCX),
            (Kind::Office(Xlsx), XLSX),
            (Kind::Office(Pptx), PPTX),
            (Kind::Office(Doc), DOCX),
        ] {
            for n in 0..60 {
                let mut d = good.to_vec();
                for _ in 0..1 + n % 20 {
                    let at = next() % d.len();
                    d[at] = next() as u8;
                }
                if n % 5 == 0 {
                    d.truncate(next() % d.len());
                }
                let t = read(k, d);
                assert_ne!(t.problem.as_deref(), Some("Reading it took too long"));
            }
            assert!(read(k, vec![]).problem.is_some());
        }
    }
}
