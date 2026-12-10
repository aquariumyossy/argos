//! Owned XML events so parsers can walk OOXML without holding the reader buffer.

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use quick_xml::Reader;

pub(crate) enum Ev {
    Start(String, Vec<(String, String)>),
    Empty(String, Vec<(String, String)>),
    End(String),
    Text(String),
    Eof,
}

pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    buf: Vec<u8>,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(xml: &'a str) -> Self {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);
        Self {
            reader,
            buf: Vec::new(),
        }
    }

    pub(crate) fn next(&mut self) -> Result<Ev, String> {
        self.buf.clear();
        let ev = self
            .reader
            .read_event_into(&mut self.buf)
            .map_err(|e| e.to_string())?;
        Ok(match ev {
            Event::Start(e) => Ev::Start(qlocal(e.name()), attrs(&e)),
            Event::Empty(e) => Ev::Empty(qlocal(e.name()), attrs(&e)),
            Event::End(e) => Ev::End(qlocal(e.name())),
            Event::Text(e) => Ev::Text(unescape_text(e.as_ref())),
            Event::CData(e) => Ev::Text(String::from_utf8_lossy(e.as_ref()).into_owned()),
            Event::Eof => Ev::Eof,
            _ => Ev::Text(String::new()),
        })
    }

    /// The start tag was already consumed. Read until its matching end.
    pub(crate) fn skip_rest(&mut self) -> Result<(), String> {
        let mut depth = 1u32;
        loop {
            match self.next()? {
                Ev::Start(_, _) => depth += 1,
                Ev::End(_) => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                Ev::Eof => return Ok(()),
                _ => {}
            }
        }
    }
}

pub(crate) fn attr<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn qlocal(name: QName<'_>) -> String {
    String::from_utf8_lossy(name.local_name().as_ref()).into_owned()
}

fn attrs(el: &BytesStart<'_>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for attr in el.attributes().flatten() {
        let key = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
        let value = attr
            .unescape_value()
            .map(|v| v.into_owned())
            .unwrap_or_default();
        out.push((key, value));
    }
    out
}

fn unescape_text(raw: &[u8]) -> String {
    // `BytesText::unescape` needs the event. Decode entities the same way on the bytes.
    match quick_xml::escape::unescape(std::str::from_utf8(raw).unwrap_or("")) {
        Ok(text) => text.into_owned(),
        Err(_) => String::from_utf8_lossy(raw).into_owned(),
    }
}
