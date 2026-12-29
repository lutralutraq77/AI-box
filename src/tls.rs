//! Reads which site the start of an encrypted connection asks for.

use std::io::{Error, ErrorKind, Read, Result};

const MAX: usize = 65536;

fn unreadable() -> Error {
    Error::new(ErrorKind::InvalidData, "unreadable start of connection")
}

/// Hands out a message piece by piece.
struct Parts<'a>(&'a [u8]);

impl<'a> Parts<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(size).ok_or_else(unreadable)?;
        self.0 = rest;
        Ok(part)
    }

    /// A part with its length in front of it.
    fn block(&mut self, length_size: usize) -> Result<Parts<'a>> {
        let size = number(self.take(length_size)?);
        self.take(size).map(Parts)
    }
}

fn number(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |sum, byte| sum << 8 | usize::from(*byte))
}

/// The first message, which has to be a ClientHello. Returns the bytes as they came, and the message
/// without its header. It can come in several pieces.
pub fn read_hello(from: &mut impl Read) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut raw = Vec::new();
    let mut message = Vec::new();
    loop {
        let mut header = [0; 5];
        from.read_exact(&mut header)?;
        let size = number(&header[3..]);
        if header[0] != 22 || header[1] != 3 || size == 0 {
            return Err(Error::new(ErrorKind::InvalidData, "not an encrypted connection"));
        }
        let mut body = vec![0; size];
        from.read_exact(&mut body)?;
        raw.extend(header);
        raw.extend(&body);
        message.extend(body);
        if message[0] != 1 || raw.len() > MAX {
            return Err(unreadable());
        }
        if let Some(length) = message.get(1..4)
            && let Some(hello) = message.get(4..4 + number(length))
        {
            return Ok((raw, hello.to_vec()));
        }
    }
}

/// The site that a ClientHello asks for. Exactly one, or it is refused.
pub fn server_name(hello: &[u8]) -> Result<String> {
    let mut hello = Parts(hello);
    hello.take(34)?; // version and random number
    hello.block(1)?; // session
    hello.block(2)?; // ciphers
    hello.block(1)?; // compression
    let mut extensions = hello.block(2)?;
    let mut names = Vec::new();
    while !extensions.0.is_empty() {
        let kind = extensions.take(2)?;
        let mut body = extensions.block(2)?;
        if kind == [0, 0] {
            let mut entries = body.block(2)?;
            while !entries.0.is_empty() {
                entries.take(1)?; // kind of name
                names.push(entries.block(2)?.0);
            }
        }
    }
    match names[..] {
        [name] => Ok(String::from_utf8_lossy(name).to_ascii_lowercase()),
        _ => Err(Error::new(ErrorKind::InvalidData, "the connection doesn't say which site it is for")),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn with_length(length_size: usize, body: &[u8]) -> Vec<u8> {
        [&body.len().to_be_bytes()[8 - length_size..], body].concat()
    }

    /// A first message that asks for these sites, cut into pieces of this size.
    pub fn hello(names: &[&str], piece: usize) -> Vec<u8> {
        let mut extensions = [&[0, 43][..], &with_length(2, &[2, 3, 4])].concat();
        if !names.is_empty() {
            let entries: Vec<u8> =
                names.iter().flat_map(|name| [&[0][..], &with_length(2, name.as_bytes())].concat()).collect();
            extensions.extend([&[0, 0][..], &with_length(2, &with_length(2, &entries))].concat());
        }
        extensions.extend([0, 23, 0, 0]);
        let body = [
            &[3, 3][..],
            &[7; 32],
            &with_length(1, &[9; 32]),
            &with_length(2, &[19, 1, 19, 2]),
            &with_length(1, &[0]),
            &with_length(2, &extensions),
        ]
        .concat();
        let message = [&[1][..], &with_length(3, &body)].concat();
        message.chunks(piece).flat_map(|part| [&[22, 3, 1][..], &with_length(2, part)].concat()).collect()
    }

    fn asks_for(raw: &[u8]) -> Result<String> {
        let (same, hello) = read_hello(&mut &raw[..])?;
        assert_eq!(same, raw);
        server_name(&hello)
    }

    #[test]
    fn finds_the_name_whole_or_in_pieces() {
        for piece in [1, 3, 40, 9999] {
            assert_eq!(asks_for(&hello(&["Good.example"], piece)).unwrap(), "good.example", "{piece}");
        }
    }

    #[test]
    fn reads_what_a_real_program_sends() {
        // From OpenSSL, for the site real.example
        let raw = include_bytes!("../tests/data/openssl-hello.bin");
        assert_eq!(asks_for(raw).unwrap(), "real.example");
    }

    #[test]
    fn refuses_no_name_and_two_names() {
        assert!(asks_for(&hello(&[], 9999)).is_err());
        assert!(asks_for(&hello(&["a.example", "b.example"], 9999)).is_err());
    }

    #[test]
    fn refuses_other_things_without_a_crash() {
        for raw in [
            &b"POST / HTTP/1.1\r\n\r\n"[..],
            b"",
            b"\x16\x03\x01\x00\x00",
            b"\x16\x03\x01\x00\x04\x02\x00\x00\x00",
            b"\x16\x02\x01\x00\x04\x01\x00\x00\x00",
            b"\x16\x03\x01\x00\x05\x01\x00\x00\x01\x00",
        ] {
            assert!(asks_for(raw).is_err(), "{raw:?}");
        }
        let whole = read_hello(&mut &hello(&["good.example"], 9999)[..]).unwrap().1;
        for end in 0..whole.len() {
            assert!(server_name(&whole[..end]).is_err(), "{end}");
        }
    }

    #[test]
    fn gives_up_on_an_endless_first_message() {
        let piece = [&[22, 3, 1][..], &with_length(2, &[&[1, 255, 255, 255][..], &[0; 16000]].concat())].concat();
        assert!(read_hello(&mut &piece.repeat(6)[..]).is_err());
    }
}
