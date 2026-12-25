//! Server-sent events, fed with byte chunks cut anywhere.

#[derive(Debug, Default, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: String,
}

#[derive(Default)]
pub struct Parser {
    line: Vec<u8>,
    event: Event,
    has_data: bool,
    /// The last byte was a CR, so an LF right after it belongs to the same line end.
    after_cr: bool,
}

impl Parser {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut out = vec![];
        for &b in bytes {
            let second_half = std::mem::take(&mut self.after_cr) && b == b'\n';
            match b {
                _ if second_half => {}
                b'\r' | b'\n' => {
                    self.after_cr = b == b'\r';
                    out.extend(self.end_line());
                }
                _ => self.line.push(b),
            }
        }
        out
    }

    /// Some servers close without the blank line that ends the last event.
    pub fn finish(&mut self) -> Option<Event> {
        self.end_line().or_else(|| self.end_line())
    }

    /// Bytes held back until their event is complete.
    pub fn pending(&self) -> usize {
        self.line.len() + self.event.data.len()
    }

    fn end_line(&mut self) -> Option<Event> {
        // Decoded only now, so a character split between chunks is whole again.
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
        let line = line.trim_start_matches('\u{feff}');
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            return std::mem::take(&mut self.has_data).then_some(event);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event.name = value.into(),
            "data" => {
                if self.has_data {
                    self.event.data.push('\n');
                }
                self.event.data.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(chunks: &[&[u8]]) -> Vec<Event> {
        let mut p = Parser::default();
        let mut out: Vec<_> = chunks.iter().flat_map(|c| p.push(c)).collect();
        out.extend(p.finish());
        out
    }

    #[test]
    fn same_events_however_it_is_cut() {
        for end in ["\n", "\r\n", "\r"] {
            let text = "\u{feff}: hello\nevent: a\ndata: {\"x\":\"héé 日本 🦀\"}\n\nid: 3\ndata:one\ndata: two\n\nevent: none\n\ndata: last"
                .replace('\n', end);
            let bytes = text.as_bytes();
            let whole = all(&[bytes]);
            assert_eq!(whole.len(), 3);
            assert_eq!(whole[0].name, "a");
            assert_eq!(whole[0].data, "{\"x\":\"héé 日本 🦀\"}");
            assert_eq!(whole[1].data, "one\ntwo");
            assert_eq!(whole[2].data, "last");
            for i in 0..bytes.len() {
                assert_eq!(all(&[&bytes[..i], &bytes[i..]]), whole, "cut at {i}");
            }
            let single: Vec<_> = bytes.chunks(1).collect();
            assert_eq!(all(&single), whole);
        }
    }
}
