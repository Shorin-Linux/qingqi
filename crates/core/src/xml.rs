//! Reads XML from start to end without keeping it. It takes what others would refuse, never looks anything up elsewhere,
//! and knows no entities but the five everyone has. Names come without what's before the colon, which each program chooses.

use std::io::Read;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event { Start, End, Text, Over }

pub struct Reader<'a> {
    from: Box<dyn Read + 'a>, buf: Vec<u8>, at: usize,
    pub name: String, attrs: Vec<(String, String)>, pub text: String,
    /// The start before had its end in it. How many are open. Whether a "<" was read already.
    empty: bool, depth: usize, tag: bool,
}

/// The longest tag and the longest piece of text that are kept. The rest of either is passed over.
const LONG: usize = 256 << 10;

impl<'a> Reader<'a> {
    pub fn new(from: impl Read + 'a) -> Self {
        let mut r = Reader { from: Box::new(from), buf: vec![], at: 0, name: String::new(), attrs: vec![], text: String::new(), empty: false, depth: 0, tag: false };
        r.fill();
        let one: Option<fn([u8; 2]) -> u16> = match r.buf[..] { [0xff, 0xfe, ..] => Some(u16::from_le_bytes), [0xfe, 0xff, ..] => Some(u16::from_be_bytes), _ => None };
        if let Some(one) = one {
            let mut all = std::mem::take(&mut r.buf);
            (&mut r.from).take(8 << 20).read_to_end(&mut all).ok();
            r.buf = String::from_utf16_lossy(&all.chunks_exact(2).map(|c| one([c[0], c[1]])).collect::<Vec<_>>()).into_bytes();
            r.from = Box::new(std::io::empty());
        }
        r
    }
    fn fill(&mut self) -> bool {
        self.buf.resize(32 << 10, 0);
        let n = loop { match self.from.read(&mut self.buf) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {} r => break r.unwrap_or(0) } };
        self.buf.truncate(n);
        self.at = 0;
        n > 0
    }
    fn byte(&mut self) -> Option<u8> { if self.at == self.buf.len() && !self.fill() { return None; } self.at += 1; Some(self.buf[self.at - 1]) }
    /// Everything up to `end`, which is passed over. False if that never comes.
    fn until(&mut self, end: u8, to: &mut Vec<u8>) -> bool {
        loop {
            if self.at == self.buf.len() && !self.fill() { return false; }
            let b = &self.buf[self.at..];
            let n = b.iter().position(|c| *c == end);
            let some = &b[..n.unwrap_or(b.len())];
            to.extend(&some[..some.len().min(LONG.saturating_sub(to.len()))]);
            self.at += some.len() + n.is_some() as usize;
            if n.is_some() { return true; }
        }
    }
    /// The same for more than one byte. The last of `end` can't be anywhere else in it.
    fn past(&mut self, end: &[u8], mut to: Option<&mut Vec<u8>>) -> bool {
        let mut last = vec![];
        loop {
            let Some(b) = self.byte() else { return false };
            last.push(b);
            if last.ends_with(end) { last.truncate(last.len() - end.len()); if let Some(t) = &mut to { t.extend(last); } return true; }
            if last.len() > 4096 { let rest = last.split_off(last.len() - end.len()); if let Some(t) = &mut to && t.len() < LONG { t.extend(&last); } last = rest; }
        }
    }

    pub fn next(&mut self) -> Event {
        if self.empty { self.empty = false; self.depth = self.depth.saturating_sub(1); return Event::End; }
        let mut b = vec![];
        loop {
            if !self.tag {
                self.tag = self.until(b'<', &mut b);
                if !b.is_empty() { self.text = plain(&String::from_utf8_lossy(&b)); return Event::Text; }
                if !self.tag { return Event::Over; }
            }
            self.tag = false;
            let Some(first) = self.byte() else { return Event::Over };
            match first {
                b'?' => if !self.past(b"?>", None) { return Event::Over; },
                b'!' => {
                    let mut open = vec![];
                    // As much as tells what it is.
                    while open.len() < 7 && !(open.starts_with(b"--")) && let Some(c) = self.byte() { open.push(c); if c == b'>' { break; } }
                    if open.starts_with(b"--") { if !self.past(b"-->", None) { return Event::Over; } }
                    else if open == b"[CDATA[" { self.past(b"]]>", Some(&mut b)); if !b.is_empty() { self.text = String::from_utf8_lossy(&b).into_owned(); return Event::Text; } }
                    // What a document type says about itself is of no use here.
                    else if !open.ends_with(b">") { let mut deep = open.contains(&b'[') as i32; loop { match self.byte() { None => return Event::Over, Some(b'[') => deep += 1, Some(b']') => deep -= 1, Some(b'>') if deep <= 0 => break, _ => {} } } }
                }
                b'/' => { if !self.until(b'>', &mut b) { return Event::Over; } self.called(&b); self.depth = self.depth.saturating_sub(1); return Event::End; }
                c => {
                    b.push(c);
                    // There may be a ">" in quotes.
                    let (mut quote, mut last) = (None, c);
                    loop {
                        let Some(c) = self.byte() else { return Event::Over };
                        match quote { Some(q) if q == c => quote = None, None if c == b'"' || c == b'\'' => quote = Some(c), None if c == b'>' => break, _ => {} }
                        last = c;
                        if b.len() < LONG { b.push(c); }
                    }
                    self.empty = last == b'/';
                    if b.ends_with(b"/") { b.pop(); }
                    self.depth += 1;
                    self.called(&b);
                    return Event::Start;
                }
            }
        }
    }
    /// Passes over all that's in what has just started.
    pub fn skip(&mut self) { let d = self.depth; while d > 0 && self.depth >= d && self.next() != Event::Over {} }

    fn called(&mut self, tag: &[u8]) {
        let s = String::from_utf8_lossy(tag);
        let (name, mut rest) = s.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((&s, ""));
        self.name.clear();
        self.name.push_str(name.rsplit(':').next().unwrap_or(""));
        self.attrs.clear();
        while let Some((k, r)) = rest.split_once('=') {
            let r = r.trim_start();
            let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
            let Some((v, r)) = r[1..].split_once(q) else { break };
            self.attrs.push((k.trim().into(), plain(v)));
            rest = r;
        }
    }
    /// An attribute's value, whatever is before the colon. One with nothing there comes first.
    pub fn attr(&self, name: &str) -> Option<&str> { self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str()).or_else(|| self.linked(name)) }
    /// Only one with a colon, as in `r:id` beside `id`.
    pub fn linked(&self, name: &str) -> Option<&str> { self.attrs.iter().find(|a| a.0.rsplit_once(':').is_some_and(|(p, n)| n == name && p != "xmlns")).map(|a| a.1.as_str()) }
}

/// With characters in place of what stands for them. Anything unknown stays as it is.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let c = end.and_then(|n| match &rest[1..n] {
            "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
            n => n.strip_prefix('#').and_then(|n| n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())).and_then(char::from_u32),
        });
        match c { Some(c) => { out.push(c); rest = &rest[end.unwrap() + 1..]; } None => { out.push('&'); rest = &rest[1..]; } }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(b: &[u8]) -> String {
        let mut r = Reader::new(b);
        let mut out = String::new();
        loop { match r.next() { Event::Start => { out.push('<'); out.push_str(&r.name); for a in &r.attrs { out.push_str(&format!(" {}={}", a.0, a.1)); } out.push('>'); } Event::End => out.push_str(&format!("</{}>", r.name)), Event::Text => out.push_str(&r.text), Event::Over => return out } }
    }

    #[test]
    fn xml_is_read() {
        assert_eq!(all(b"<?xml version='1.0'?><w:a x:y=\"1 &gt; 2>\" z='\"'>t&amp;&#x4e2d;<b/><![CDATA[<i>&amp;]]]></w:a><!-- <c> -- -->"), "<a x:y=1 > 2> z=\">t&中<b></b><i>&amp;]</a>");
        // Nothing is made of what a document says entities are.
        assert_eq!(all(b"<!DOCTYPE a [<!ENTITY b \"bbbb\"><!ENTITY c SYSTEM \"file:///etc/passwd\">]><a>&b;&c;&unfinished</a>"), "<a>&b;&c;&unfinished</a>");
        assert_eq!(all("\u{feff}<a>中</a>".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>().as_slice()), "\u{feff}<a>中</a>");
        for b in ["<", "<a", "<a b=", "<a b='", "</", "<!", "<!-", "<!--", "<![CDATA[x", "<!DOCTYPE [", "<?", "a", "", "</a></a>", "<a b c='1'>", "<>", "&#99999999;"] { all(b.as_bytes()); }
    }

    #[test]
    fn it_stays_small() {
        let mut b = b"<a>".to_vec();
        b.extend(vec![b'x'; 3 << 20]);
        b.extend(b"<b c='");
        b.extend(vec![b'y'; 3 << 20]);
        b.extend(b"'/><d>");
        b.extend(b"<e>".repeat(1 << 20));
        let mut r = Reader::new(&b[..]);
        assert_eq!((r.next(), r.next(), r.text.len()), (Event::Start, Event::Text, LONG));
        assert_eq!((r.next(), r.name.as_str(), r.attr("c")), (Event::Start, "b", None));
        assert_eq!((r.next(), r.next(), r.name.as_str()), (Event::End, Event::Start, "d"));
        r.skip();
        assert_eq!(r.next(), Event::Over);
        // Only what's in it is passed over.
        let mut r = Reader::new(&b"<a><b><b/>x</b>y<c id='1' r:id='2'/></a>"[..]);
        (r.next(), r.next());
        r.skip();
        assert!(r.next() == Event::Text && r.text == "y" && r.next() == Event::Start);
        assert_eq!((r.attr("id"), r.linked("id")), (Some("1"), Some("2")));
    }
}
