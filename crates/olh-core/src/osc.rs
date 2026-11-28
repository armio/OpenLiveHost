//! Open Sound Control: messages as they travel in UDP packets, and the text
//! form cues and the interface write them in.
//!
//! A message is an address (`/Cue/Recall`), a type tag string (`,is`) and
//! the arguments, each padded to four bytes, big-endian. A bundle holds
//! messages (or bundles) with a time tag; its time tag is ignored here and
//! its messages handled at once, as a show controller expects.

use std::fmt;

/// One argument of a message.
#[derive(Clone, Debug, PartialEq)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    String(String),
    Blob(Vec<u8>),
    Long(i64),
    Double(f64),
    Bool(bool),
    Nil,
}

impl OscArg {
    /// As a number, if it is one (a bool is 0 or 1).
    pub fn number(&self) -> Option<f64> {
        match self {
            OscArg::Int(v) => Some(*v as f64),
            OscArg::Float(v) => Some(*v as f64),
            OscArg::Long(v) => Some(*v as f64),
            OscArg::Double(v) => Some(*v),
            OscArg::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    /// As text: a string as it is, a number written out.
    pub fn text(&self) -> Option<String> {
        match self {
            OscArg::String(s) => Some(s.clone()),
            OscArg::Int(v) => Some(v.to_string()),
            OscArg::Long(v) => Some(v.to_string()),
            OscArg::Float(v) => Some(trim_float(*v as f64)),
            OscArg::Double(v) => Some(trim_float(*v)),
            _ => None,
        }
    }
}

/// `1`, `1.5`: a number written without a trailing `.0`.
fn trim_float(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

impl fmt::Display for OscArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OscArg::Int(v) => write!(f, "{v}"),
            OscArg::Long(v) => write!(f, "{v}"),
            OscArg::Float(v) => {
                if v.fract() == 0.0 {
                    write!(f, "{v:.1}")
                } else {
                    write!(f, "{v}")
                }
            }
            OscArg::Double(v) => write!(f, "{v}"),
            OscArg::String(s) => write!(f, "\"{}\"", s.replace('"', "\\\"")),
            OscArg::Blob(b) => write!(f, "<{} bytes>", b.len()),
            OscArg::Bool(v) => write!(f, "{v}"),
            OscArg::Nil => write!(f, "nil"),
        }
    }
}

/// An OSC message.
#[derive(Clone, Debug, PartialEq)]
pub struct OscMessage {
    pub address: String,
    pub args: Vec<OscArg>,
}

impl OscMessage {
    pub fn new(address: impl Into<String>, args: Vec<OscArg>) -> Self {
        Self {
            address: address.into(),
            args,
        }
    }

    /// The bytes of a UDP packet holding just this message.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        write_string(&mut out, &self.address);
        let mut tags = String::from(",");
        for arg in &self.args {
            tags.push(match arg {
                OscArg::Int(_) => 'i',
                OscArg::Float(_) => 'f',
                OscArg::String(_) => 's',
                OscArg::Blob(_) => 'b',
                OscArg::Long(_) => 'h',
                OscArg::Double(_) => 'd',
                OscArg::Bool(true) => 'T',
                OscArg::Bool(false) => 'F',
                OscArg::Nil => 'N',
            });
        }
        write_string(&mut out, &tags);
        for arg in &self.args {
            match arg {
                OscArg::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
                OscArg::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
                OscArg::String(s) => write_string(&mut out, s),
                OscArg::Blob(b) => {
                    out.extend_from_slice(&(b.len() as i32).to_be_bytes());
                    out.extend_from_slice(b);
                    pad(&mut out);
                }
                OscArg::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
                OscArg::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
                OscArg::Bool(_) | OscArg::Nil => {}
            }
        }
        out
    }

    /// Whether its address is `address`, ignoring case: controllers write
    /// LiveProfessor's addresses as `GoToTop` and `Gototop` alike.
    pub fn is(&self, address: &str) -> bool {
        self.address.eq_ignore_ascii_case(address)
    }

    /// Its first argument as a number.
    pub fn number(&self) -> Option<f64> {
        self.args.first().and_then(OscArg::number)
    }
}

impl fmt::Display for OscMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.address)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// An OSC string: its bytes, then NUL, padded to four. OSC strings end at
/// their first NUL, so one inside (a name from a session file, pasted text)
/// is left out: written, it would cut the string short and misalign the
/// rest of the packet, which the receiver would then throw away.
fn write_string(out: &mut Vec<u8>, s: &str) {
    out.extend(s.bytes().filter(|&b| b != 0));
    out.push(0);
    pad(out);
}

/// Why a packet could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscError(pub String);

impl fmt::Display for OscError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], OscError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.data.len())
            .ok_or_else(|| OscError("the packet ends too soon".into()))?;
        let bytes = &self.data[self.at..end];
        self.at = end;
        Ok(bytes)
    }

    fn string(&mut self) -> Result<String, OscError> {
        let rest = &self.data[self.at..];
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| OscError("a string has no end".into()))?;
        let text = String::from_utf8_lossy(&rest[..len]).into_owned();
        let padded = (len + 4) & !3;
        self.take(padded)?;
        Ok(text)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], OscError> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }
}

/// Every message in a packet: the message itself, or each message of a
/// bundle (and of bundles inside it), in order.
pub fn decode(packet: &[u8]) -> Result<Vec<OscMessage>, OscError> {
    let mut out = Vec::new();
    decode_into(packet, &mut out, 0)?;
    Ok(out)
}

fn decode_into(packet: &[u8], out: &mut Vec<OscMessage>, depth: usize) -> Result<(), OscError> {
    if depth > 8 {
        return Err(OscError("bundles nested too deep".into()));
    }
    if packet.starts_with(b"#bundle\0") {
        let mut reader = Reader {
            data: packet,
            at: 16,
        };
        if packet.len() < 16 {
            return Err(OscError("the bundle ends too soon".into()));
        }
        while reader.at < packet.len() {
            let size = i32::from_be_bytes(reader.array()?).max(0) as usize;
            let element = reader.take(size)?;
            decode_into(element, out, depth + 1)?;
        }
        return Ok(());
    }
    if !packet.starts_with(b"/") {
        return Err(OscError("not an OSC message".into()));
    }
    let mut reader = Reader {
        data: packet,
        at: 0,
    };
    let address = reader.string()?;
    // A message without a type tag string has no arguments (old senders).
    if reader.at >= packet.len() {
        out.push(OscMessage::new(address, Vec::new()));
        return Ok(());
    }
    let tags = reader.string()?;
    let tags = tags
        .strip_prefix(',')
        .ok_or_else(|| OscError("the type tags do not start with a comma".into()))?;
    let mut args = Vec::with_capacity(tags.len());
    for tag in tags.chars() {
        args.push(match tag {
            'i' => OscArg::Int(i32::from_be_bytes(reader.array()?)),
            'f' => OscArg::Float(f32::from_be_bytes(reader.array()?)),
            's' | 'S' => OscArg::String(reader.string()?),
            'b' => {
                let len = i32::from_be_bytes(reader.array()?).max(0) as usize;
                let blob = reader.take(len)?.to_vec();
                reader.take((4 - len % 4) % 4)?;
                OscArg::Blob(blob)
            }
            'h' | 't' => OscArg::Long(i64::from_be_bytes(reader.array()?)),
            'd' => OscArg::Double(f64::from_be_bytes(reader.array()?)),
            'c' => OscArg::String(
                char::from_u32(u32::from_be_bytes(reader.array()?))
                    .map(String::from)
                    .unwrap_or_default(),
            ),
            'r' | 'm' => OscArg::Int(i32::from_be_bytes(reader.array()?)),
            'T' => OscArg::Bool(true),
            'F' => OscArg::Bool(false),
            'N' | 'I' => OscArg::Nil,
            '[' | ']' => continue,
            other => return Err(OscError(format!("unknown type tag '{other}'"))),
        });
    }
    out.push(OscMessage::new(address, args));
    Ok(())
}

/// Read a message as it is written in a cue or typed in: an address, then
/// arguments separated by spaces. `1` is an integer, `1.0` a float,
/// `"two words"` a string, `true`/`false` a bool; any other word is a
/// string.
pub fn parse_message(text: &str) -> Result<OscMessage, String> {
    let text = text.trim();
    let (address, rest) = match text.find(char::is_whitespace) {
        Some(at) => (&text[..at], &text[at..]),
        None => (text, ""),
    };
    if !address.starts_with('/') {
        return Err("an OSC address starts with /".into());
    }
    if text.contains('\0') {
        return Err("an OSC message cannot hold a NUL character".into());
    }
    let mut args = Vec::new();
    let mut chars = rest.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&first) = chars.peek() else {
            break;
        };
        if first == '"' {
            chars.next();
            let mut word = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(next) = chars.next() {
                            word.push(next);
                        }
                    }
                    '"' => {
                        closed = true;
                        break;
                    }
                    c => word.push(c),
                }
            }
            if !closed {
                return Err("a quoted string has no closing quote".into());
            }
            args.push(OscArg::String(word));
            continue;
        }
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            word.push(c);
            chars.next();
        }
        args.push(word_arg(&word));
    }
    Ok(OscMessage::new(address, args))
}

fn word_arg(word: &str) -> OscArg {
    if let Ok(v) = word.parse::<i32>() {
        return OscArg::Int(v);
    }
    if word.contains('.') || word.contains('e') || word.contains('E') {
        if let Ok(v) = word.parse::<f32>() {
            if v.is_finite() {
                return OscArg::Float(v);
            }
        }
    }
    match word {
        "true" => OscArg::Bool(true),
        "false" => OscArg::Bool(false),
        _ => OscArg::String(word.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_goes_to_bytes_and_back() {
        let message = OscMessage::new(
            "/Cue/Recall",
            vec![
                OscArg::String("1".into()),
                OscArg::Int(7),
                OscArg::Float(0.5),
                OscArg::Bool(true),
                OscArg::Blob(vec![1, 2, 3]),
                OscArg::Double(2.25),
                OscArg::Long(-3),
                OscArg::Nil,
            ],
        );
        let bytes = message.encode();
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(&bytes[..12], b"/Cue/Recall\0");
        assert_eq!(decode(&bytes).unwrap(), vec![message]);
    }

    #[test]
    fn known_bytes_are_read() {
        // "/a" ",if" 1 0.5, as any OSC library writes them.
        let bytes = [
            b'/', b'a', 0, 0, b',', b'i', b'f', 0, 0, 0, 0, 1, 0x3f, 0, 0, 0,
        ];
        assert_eq!(
            decode(&bytes).unwrap(),
            vec![OscMessage::new(
                "/a",
                vec![OscArg::Int(1), OscArg::Float(0.5)]
            )]
        );
        // No type tags at all.
        assert_eq!(decode(b"/Init\0\0\0").unwrap()[0].args, vec![]);
    }

    #[test]
    fn bundles_give_their_messages_in_order() {
        let a = OscMessage::new("/one", vec![]).encode();
        let b = OscMessage::new("/two", vec![OscArg::Int(2)]).encode();
        let mut inner = b"#bundle\0".to_vec();
        inner.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        inner.extend_from_slice(&(b.len() as i32).to_be_bytes());
        inner.extend_from_slice(&b);
        let mut bundle = b"#bundle\0".to_vec();
        bundle.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        bundle.extend_from_slice(&(a.len() as i32).to_be_bytes());
        bundle.extend_from_slice(&a);
        bundle.extend_from_slice(&(inner.len() as i32).to_be_bytes());
        bundle.extend_from_slice(&inner);
        let addresses: Vec<_> = decode(&bundle)
            .unwrap()
            .into_iter()
            .map(|m| m.address)
            .collect();
        assert_eq!(addresses, ["/one", "/two"]);
    }

    #[test]
    fn broken_packets_are_refused_not_trusted() {
        assert!(decode(b"").is_err());
        assert!(decode(b"hello").is_err());
        assert!(decode(b"/a\0\0,i\0\0\0").is_err());
        assert!(decode(b"/a\0\0,q\0\0").is_err());
        let mut bundle = b"#bundle\0\0\0\0\0\0\0\0\x01".to_vec();
        bundle.extend_from_slice(&[0, 0, 0, 99]);
        assert!(decode(&bundle).is_err());
    }

    #[test]
    fn messages_are_written_as_text_the_way_cues_hold_them() {
        let message = parse_message(r#"/eos/fader 1 0.5 "two words" go true"#).unwrap();
        assert_eq!(message.address, "/eos/fader");
        assert_eq!(
            message.args,
            vec![
                OscArg::Int(1),
                OscArg::Float(0.5),
                OscArg::String("two words".into()),
                OscArg::String("go".into()),
                OscArg::Bool(true),
            ]
        );
        assert_eq!(
            message.to_string(),
            r#"/eos/fader 1 0.5 "two words" "go" true"#
        );
        assert_eq!(parse_message("/go").unwrap().args, vec![]);
        assert!(parse_message("go").is_err());
        assert!(parse_message(r#"/a "open"#).is_err());
        assert_eq!(
            parse_message("/a 1.0").unwrap().args,
            vec![OscArg::Float(1.0)]
        );
    }

    #[test]
    fn a_nul_never_reaches_the_wire() {
        // Typed, it is refused; from anywhere else, it is left out, so the
        // packet still reads as what was meant.
        assert!(parse_message("/eos\0/fader 1").is_err());
        let named = OscMessage::new(
            "/GlobalSnapshots/Name",
            vec![OscArg::String("Ver\0se".into()), OscArg::Int(2)],
        );
        let decoded = decode(&named.encode()).unwrap();
        assert_eq!(
            decoded,
            vec![OscMessage::new(
                "/GlobalSnapshots/Name",
                vec![OscArg::String("Verse".into()), OscArg::Int(2)],
            )]
        );
    }

    #[test]
    fn arguments_read_as_numbers_and_text() {
        assert_eq!(OscArg::Float(3.0).text().as_deref(), Some("3"));
        assert_eq!(OscArg::String("Verse".into()).number(), None);
        assert_eq!(OscArg::Int(2).number(), Some(2.0));
        assert!(
            OscMessage::new("/Command/CueLists/Gototop", vec![]).is("/Command/CueLists/GoToTop")
        );
    }
}
