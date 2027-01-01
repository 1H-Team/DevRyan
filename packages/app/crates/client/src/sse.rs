//! Server-sent events off the wire: bytes in, whole events out.

/// More than this in one event is no event of ours.
const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Event {
    /// The `event:` field; empty for a plain message.
    pub name: String,
    pub id: Option<String>,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    Event(Event),
    /// A comment: the server's heartbeat.
    Beat,
}

/// An event without its end, or one that never ends.
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

#[derive(Default)]
pub struct Parser {
    line: Vec<u8>,
    event: Event,
    has_data: bool,
}

impl Parser {
    /// Takes the next bytes and hands over what they complete. What is cut off by the end of a connection
    /// stays here and goes with the parser: half an event is none.
    pub fn read(&mut self, mut bytes: &[u8], mut out: impl FnMut(Part)) -> Result<(), TooLong> {
        while let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
            self.line.extend_from_slice(&bytes[..end]);
            bytes = &bytes[end + 1..];
            let mut line = std::mem::take(&mut self.line);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(part) = self.take(&line) {
                out(part);
            }
            line.clear();
            self.line = line;
        }
        self.line.extend_from_slice(bytes);
        if self.line.len() + self.event.data.len() > LIMIT {
            Err(TooLong)
        } else {
            Ok(())
        }
    }

    fn take(&mut self, line: &[u8]) -> Option<Part> {
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            return std::mem::take(&mut self.has_data).then_some(Part::Event(event));
        }
        let colon = line.iter().position(|byte| *byte == b':');
        let (field, value) = match colon {
            Some(0) => return Some(Part::Beat),
            Some(at) => (&line[..at], &line[at + 1..]),
            None => (line, &[][..]),
        };
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"data" => {
                if self.has_data {
                    self.event.data.push(b'\n');
                }
                self.event.data.extend_from_slice(value);
                self.has_data = true;
            }
            b"event" => self.event.name = String::from_utf8_lossy(value).into_owned(),
            b"id" => self.event.id = Some(String::from_utf8_lossy(value).into_owned()),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: &str = ":heartbeat\n\nid: 7\ndata: {\"a\":\ndata: 1}\n\nevent: devryan.replay-gap\r\ndata: {}\r\n\r\nretry: 5\n\ndata: cut";

    fn parts(chunk: usize) -> Vec<Part> {
        let (mut parser, mut parts) = (Parser::default(), vec![]);
        for bytes in STREAM.as_bytes().chunks(chunk) {
            parser.read(bytes, |part| parts.push(part)).unwrap();
        }
        parts
    }

    #[test]
    fn events_are_whole_however_the_bytes_are_cut_and_half_an_event_is_none() {
        let expected = vec![
            Part::Beat,
            Part::Event(Event {
                name: String::new(),
                id: Some("7".into()),
                data: b"{\"a\":\n1}".to_vec(),
            }),
            Part::Event(Event {
                name: "devryan.replay-gap".into(),
                id: None,
                data: b"{}".to_vec(),
            }),
        ];
        for chunk in 1..STREAM.len() + 1 {
            assert_eq!(parts(chunk), expected, "in pieces of {chunk}");
        }
    }
}
