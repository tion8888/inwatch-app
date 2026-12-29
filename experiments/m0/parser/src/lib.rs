//! Experiment: does mail-parser cope with malformed mail?
#[cfg(test)]
mod tests {
    use mail_parser::MessageParser;
    use std::time::Instant;

    fn body(raw: &[u8]) -> String {
        let m = MessageParser::default().parse(raw).expect("no message");
        if let Some(t) = m.body_text(0).filter(|t| !t.is_empty()) {
            return t.into_owned();
        }
        // No readable part was found. InWatch needs this fallback: show the raw body.
        println!("raw fallback used: {:?}", m.root_part().kind());
        String::from_utf8_lossy(m.root_part().raw_body()).into_owned()
    }

    #[test]
    fn keeps_text_from_malformed_mail() {
        let cases: &[(&str, &[u8], &str)] = &[
            ("no closing boundary", b"Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhello", "hello"),
            ("missing boundary parameter", b"Content-Type: multipart/mixed\r\n\r\nhello", "hello"),
            ("bare line feeds", b"Subject: x\nContent-Type: text/plain\n\nhello", "hello"),
            ("broken base64", b"Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=!!!!\r\n", "hello"),
            ("unknown encoding", b"Content-Type: text/plain\r\nContent-Transfer-Encoding: x-odd\r\n\r\nhello", "hello"),
            ("unknown charset", b"Content-Type: text/plain; charset=nope-1\r\n\r\nhello", "hello"),
            ("wrong charset", b"Content-Type: text/plain; charset=utf-8\r\n\r\nhello \xff\xfe", "hello"),
            ("broken quoted-printable", b"Content-Type: text/plain\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nhello =ZZ =", "hello"),
            ("junk header line", b"Subject: x\r\nthis is not a header\r\nContent-Type: text/plain\r\n\r\nhello", "hello"),
            ("NUL bytes", b"Subject: a\0b\r\n\r\nhello\0", "hello"),
            ("Japanese charset", b"Content-Type: text/plain; charset=iso-2022-jp\r\n\r\n\x1b$B$3$s\x1b(B", "\u{3053}\u{3093}"),
        ];
        let mut bad = vec![];
        for (name, raw, want) in cases {
            let got = body(raw);
            if !got.contains(want) {
                bad.push(format!("{name}: {got:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn decodes_names_and_subjects() {
        let raw = b"Subject: =?UTF-8?B?w4l0w6k=?= =?ISO-8859-1?Q?caf=E9?=\r\nDate: not a date\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename*0*=UTF-8''r%C3%A9; filename*1=sum.pdf\r\n\r\nx\r\n--b--";
        let m = MessageParser::default().parse(raw).unwrap();
        assert_eq!(m.subject(), Some("\u{c9}t\u{e9}caf\u{e9}"));
        assert_eq!(
            m.attachments().next().unwrap().attachment_name(),
            Some("r\u{e9}sum.pdf")
        );
    }

    #[test]
    fn deep_nesting_and_huge_headers_are_safe() {
        for depth in [50, 1000, 20_000] {
            let mut s = String::new();
            for i in 0..depth {
                s += &format!("Content-Type: multipart/mixed; boundary=b{i}\r\n\r\n--b{i}\r\n");
            }
            s += "Content-Type: text/plain\r\n\r\nhello";
            let t = Instant::now();
            // A small stack, like a background thread's.
            std::thread::Builder::new()
                .stack_size(512 * 1024)
                .spawn(move || {
                    let m = MessageParser::default().parse(s.as_bytes());
                    println!(
                        "nesting {depth}: {} parts in {:?}",
                        m.map_or(0, |m| m.parts().len()),
                        t.elapsed()
                    );
                })
                .unwrap()
                .join()
                .unwrap();
        }
        let t = Instant::now();
        let raw = format!("To: {}\r\n\r\nhello", "a@example.com, ".repeat(200_000));
        assert!(body(raw.as_bytes()).contains("hello"));
        println!("200,000 recipients: {:?}", t.elapsed());
        assert!(t.elapsed().as_secs() < 5);
    }

    #[test]
    fn random_damage_never_panics_or_stalls() {
        let seeds: [&[u8]; 3] = [
            b"From: A <a@example.com>\r\nSubject: =?UTF-8?B?w4l0w6k=?=\r\nDate: Tue, 1 Dec 2026 10:00:00 +0000\r\nContent-Type: multipart/alternative; boundary=\"x\"\r\n\r\n--x\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\ncaf=C3=A9\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>caf&eacute;</p>\r\n--x--\r\n",
            b"Content-Type: multipart/mixed; boundary=y\r\n\r\n--y\r\nContent-Type: message/rfc822\r\n\r\nSubject: in\r\n\r\nhi\r\n--y\r\nContent-Type: application/octet-stream; name=\"a\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAAECAwQ=\r\n--y--\r\n",
            b"Received: from a by b; Tue, 1 Dec 2026 10:00:00 +0000\r\nReferences: <a@b> <c@d>\r\nList-Unsubscribe: <https://example.com>\r\nContent-Type: text/plain; charset=shift_jis\r\n\r\n\x82\xb1\r\n",
        ];
        let mut r = 0x1234_5678_9abc_def1u64;
        let mut next = |n: usize| {
            r ^= r << 13;
            r ^= r >> 7;
            r ^= r << 17;
            r as usize % n
        };
        let (start, mut n, mut slowest) = (Instant::now(), 0, 0u128);
        while start.elapsed().as_secs() < 15 {
            let mut m = seeds[next(3)].to_vec();
            for _ in 0..1 + next(12) {
                if m.is_empty() {
                    break;
                }
                let i = next(m.len());
                match next(5) {
                    0 => m[i] = next(256) as u8,
                    1 => drop(m.remove(i)),
                    2 => m.insert(i, b"\r\n=-;\":<>\0"[next(10)]),
                    3 => m.truncate(i.max(1)),
                    _ => {
                        let j = i + next(m.len() - i);
                        let c = m[i..j].to_vec();
                        m.splice(i..i, c);
                    }
                }
            }
            let t = Instant::now();
            if let Some(p) = MessageParser::default().parse(&m) {
                let _ = (
                    p.body_text(0),
                    p.body_html(0),
                    p.subject(),
                    p.date(),
                    p.has_attachments(),
                );
                for a in p.attachments() {
                    let _ = (a.attachment_name(), a.decoded().len());
                }
            }
            slowest = slowest.max(t.elapsed().as_micros());
            n += 1;
        }
        println!("{n} damaged messages, slowest {slowest} us");
    }
}
