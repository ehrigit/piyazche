//! RFC 6455 client handshake and frame codec for the webtunnel transport.
//!
//! Only what a tunnel client needs: an opening HTTP Upgrade with a validated
//! `Sec-WebSocket-Accept`, masked binary data frames towards the server,
//! unmasked frames read back, ping/pong and close control frames, and
//! continuation tracking. Buffers are bounded; a protocol violation tears the
//! connection down instead of being tolerated.

use std::io::{self, Read, Write};

use super::super::ConnectFailure;
use super::crypto::{accept_value, base64_encode, random_key, random_mask};

/// Largest HTTP header block accepted in a `101 Switching Protocols` reply.
pub(super) const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Largest data frame accepted from the server. The tunnel server controls
/// framing; a larger frame is treated as a protocol violation so memory stays
/// bounded without buffering whole messages.
pub(super) const MAX_DATA_FRAME: usize = 1024 * 1024;

/// Control frame opcodes.
pub(super) const OPCODE_CONTINUATION: u8 = 0x0;
pub(super) const OPCODE_TEXT: u8 = 0x1;
pub(super) const OPCODE_BINARY: u8 = 0x2;
pub(super) const OPCODE_CLOSE: u8 = 0x8;
pub(super) const OPCODE_PING: u8 = 0x9;
pub(super) const OPCODE_PONG: u8 = 0xA;

/// Why a frame stream is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameError {
    /// The peer violated RFC 6455; the connection must close.
    Protocol,
    /// The socket failed or timed out.
    Io,
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        let _ = error;
        Self::Io
    }
}

/// Sends the opening handshake and validates the reply.
///
/// Returns the bytes that followed the header block (usually none), which
/// belong to the frame stream and must not be dropped.
pub(super) fn upgrade<S: Read + Write>(
    stream: &mut S,
    path: &str,
    host_header: &str,
) -> Result<Vec<u8>, ConnectFailure> {
    let key_bytes = random_key().ok_or(ConnectFailure::Failed)?;
    let key = base64_encode(&key_bytes);
    let expected = accept_value(&key);
    let request = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\
         \r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(map_io_to_connect)?;
    let mut buffer = Vec::with_capacity(512);
    let header_end = loop {
        if let Some(pos) = find_header_end(&buffer) {
            break pos;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(ConnectFailure::Failed);
        }
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk).map_err(map_io_to_connect)?;
        if read == 0 {
            return Err(ConnectFailure::Failed);
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let header = std::str::from_utf8(&buffer[..header_end]).map_err(|_| ConnectFailure::Failed)?;
    let leftover = buffer[header_end + 4..].to_vec();
    validate_response(header, &expected)?;
    Ok(leftover)
}

fn map_io_to_connect(error: io::Error) -> ConnectFailure {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ConnectFailure::Timeout,
        io::ErrorKind::ConnectionRefused => ConnectFailure::Refused,
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => ConnectFailure::Failed,
        _ => ConnectFailure::Failed,
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Checks status line and the three required response headers.
fn validate_response(header: &str, expected: &str) -> Result<(), ConnectFailure> {
    let mut lines = header.split("\r\n");
    let status = lines.next().ok_or(ConnectFailure::Failed)?;
    let mut parts = status.split(' ');
    let version = parts.next().unwrap_or("");
    let code = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") || code != "101" {
        return Err(ConnectFailure::Failed);
    }
    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut accept: Option<&str> = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(ConnectFailure::Failed)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("upgrade") {
            has_upgrade = value.eq_ignore_ascii_case("websocket");
        } else if name.eq_ignore_ascii_case("connection") {
            has_connection = value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
        } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
            accept = Some(value);
        }
    }
    if !has_upgrade || !has_connection || accept != Some(expected) {
        return Err(ConnectFailure::Failed);
    }
    Ok(())
}

/// Builds one complete client frame — FIN set, masked per RFC 6455 §5.3 —
/// entirely in memory.
///
/// Encoding is pure CPU and never touches the socket. The bridge flushes the
/// returned bytes through a helper that does not hold the connection lock
/// across a blocking write, so a slow peer cannot deadlock the two bridge
/// threads against each other.
pub(super) fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = random_mask();
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode); // FIN, no RSV bits.
    let len = payload.len();
    let mask_bit = 0x80;
    if len < 126 {
        frame.push(mask_bit | len as u8);
    } else if len <= u16::MAX as usize {
        frame.push(mask_bit | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(mask_bit | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[i % 4]);
    }
    frame
}

/// Incremental parser for server-to-client frames.
pub(super) struct FrameReader {
    buffer: Vec<u8>,
    /// A fragmented data message is open; only continuations may follow.
    fragment_open: bool,
}

impl FrameReader {
    pub(super) fn new(initial: Vec<u8>) -> Self {
        Self {
            buffer: initial,
            fragment_open: false,
        }
    }

    /// Appends freshly read tunnel bytes to the parse buffer. The buffer
    /// only ever holds incomplete frames plus at most one read chunk, so
    /// memory stays bounded by `MAX_DATA_FRAME` plus the socket read size.
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Returns the next complete frame, or `None` when more bytes are needed.
    pub(super) fn next(&mut self) -> Result<Option<Frame>, FrameError> {
        if self.buffer.len() < 2 {
            return Ok(None);
        }
        let first = self.buffer[0];
        let second = self.buffer[1];
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0F;
        let masked = second & 0x80 != 0;
        if masked {
            // Servers must not mask (RFC 6455 §5.1).
            return Err(FrameError::Protocol);
        }
        let mut length = u64::from(second & 0x7F) as usize;
        let mut offset = 2;
        if length == 126 {
            if self.buffer.len() < 4 {
                return Ok(None);
            }
            length = usize::from(u16::from_be_bytes([self.buffer[2], self.buffer[3]]));
            offset = 4;
        } else if length == 127 {
            if self.buffer.len() < 10 {
                return Ok(None);
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&self.buffer[2..10]);
            let value = u64::from_be_bytes(bytes);
            if value > usize::MAX as u64 {
                return Err(FrameError::Protocol);
            }
            length = value as usize;
            offset = 10;
        }
        let control = opcode & 0x08 != 0;
        if control {
            if !fin || length > 125 {
                return Err(FrameError::Protocol);
            }
        } else if length > MAX_DATA_FRAME {
            return Err(FrameError::Protocol);
        }
        if self.buffer.len() < offset + length {
            return Ok(None);
        }
        let payload = self.buffer[offset..offset + length].to_vec();
        self.buffer.drain(..offset + length);
        match opcode {
            OPCODE_CONTINUATION => {
                if !self.fragment_open {
                    return Err(FrameError::Protocol);
                }
                if fin {
                    self.fragment_open = false;
                }
            }
            OPCODE_TEXT | OPCODE_BINARY => {
                if self.fragment_open {
                    return Err(FrameError::Protocol);
                }
                self.fragment_open = !fin;
            }
            OPCODE_CLOSE | OPCODE_PING | OPCODE_PONG => {}
            _ => return Err(FrameError::Protocol),
        }
        Ok(Some(Frame { opcode, payload }))
    }
}

/// One parsed server frame. Fragmentation is validated while parsing; the
/// frame's payload is already complete.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frame {
    pub(super) opcode: u8,
    pub(super) payload: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::super::crypto::base64_decode;
    use super::*;
    use std::io::Cursor;

    struct FakeServer {
        /// Bytes the "server" will return, consumed by reads.
        response: Cursor<Vec<u8>>,
        written: Vec<u8>,
        /// When set, the response is built from the received request's key
        /// on the first read (a real server answers after the request).
        accept_from_request: bool,
        /// Extra bytes appended after the header block.
        leftover: Vec<u8>,
        built: bool,
    }

    impl FakeServer {
        fn fixed(response: Vec<u8>) -> Self {
            Self {
                response: Cursor::new(response),
                written: Vec::new(),
                accept_from_request: false,
                leftover: Vec::new(),
                built: false,
            }
        }

        fn answering_with_leftover(leftover: Vec<u8>) -> Self {
            Self {
                response: Cursor::new(Vec::new()),
                written: Vec::new(),
                accept_from_request: true,
                leftover,
                built: false,
            }
        }
    }

    impl Read for FakeServer {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.accept_from_request && !self.built {
                self.built = true;
                let request = String::from_utf8_lossy(&self.written).into_owned();
                let key = request
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("sec-websocket-key:"))
                    .map(|line| line.split(':').nth(1).unwrap_or("").trim().to_string())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no key"))?;
                let mut response = response_with(&accept_value(&key));
                response.extend_from_slice(&self.leftover);
                self.response = Cursor::new(response);
            }
            self.response.read(buf)
        }
    }

    impl Write for FakeServer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn response_with(accept: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\
             \r\n"
        )
        .into_bytes()
    }

    fn key_of(request: &[u8]) -> String {
        let text = String::from_utf8(request.to_vec()).expect("utf8 request");
        text.lines()
            .find(|line| line.to_ascii_lowercase().starts_with("sec-websocket-key:"))
            .map(|line| line.split(':').nth(1).unwrap_or("").trim().to_string())
            .expect("key present")
    }

    #[test]
    fn upgrade_accepts_a_valid_reply_and_keeps_leftover_bytes() {
        // The server answers with the accept value derived from the key it
        // received, exactly like RFC 6455 requires, and pipelines the first
        // frame behind the header block.
        let mut server = FakeServer::answering_with_leftover(vec![0x82, 0x02, b'h', b'i']);
        let leftover = upgrade(&mut server, "/tunnel", "example.test:443").expect("upgrade");
        assert_eq!(leftover, vec![0x82, 0x02, b'h', b'i']);
        let key = key_of(&server.written);
        let sent = String::from_utf8(server.written).expect("utf8");
        assert!(sent.starts_with("GET /tunnel HTTP/1.1\r\n"));
        assert!(sent.contains("Host: example.test:443\r\n"));
        assert!(sent.contains("Upgrade: websocket\r\n"));
        assert!(sent.contains("Connection: Upgrade\r\n"));
        assert!(sent.contains("Sec-WebSocket-Version: 13\r\n"));
        // The request must carry a well-formed, non-trivial key.
        assert_eq!(base64_decode(&key).map(|k| k.len()), Some(16));
    }

    #[test]
    fn upgrade_rejects_a_wrong_accept_value() {
        let mut server = FakeServer::fixed(response_with("not-the-right-value"));
        assert_eq!(
            upgrade(&mut server, "/", "example.test:443"),
            Err(ConnectFailure::Failed)
        );
    }

    #[test]
    fn upgrade_rejects_a_non_101_status() {
        let mut server = FakeServer::fixed(b"HTTP/1.1 404 Not Found\r\n\r\n".to_vec());
        assert_eq!(
            upgrade(&mut server, "/", "example.test:443"),
            Err(ConnectFailure::Failed)
        );
    }

    #[test]
    fn upgrade_rejects_a_closed_connection() {
        let mut server = FakeServer::fixed(Vec::new());
        assert_eq!(
            upgrade(&mut server, "/", "example.test:443"),
            Err(ConnectFailure::Failed)
        );
    }

    fn encode(opcode: u8, payload: &[u8], fin: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.push((if fin { 0x80 } else { 0 }) | opcode);
        assert!(payload.len() < 126, "test helper is for small payloads");
        out.push(payload.len() as u8);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn frames_roundtrip_through_the_reader() {
        let mut bytes = encode(OPCODE_BINARY, b"hello", true);
        bytes.extend(encode(OPCODE_PING, b"ping", true));
        bytes.extend(encode(OPCODE_BINARY, b"world", true));
        let mut reader = FrameReader::new(bytes);
        let first = reader.next().unwrap().expect("frame");
        assert_eq!(first.opcode, OPCODE_BINARY);
        assert_eq!(first.payload, b"hello");
        let ping = reader.next().unwrap().expect("frame");
        assert_eq!(ping.opcode, OPCODE_PING);
        assert_eq!(ping.payload, b"ping");
        let second = reader.next().unwrap().expect("frame");
        assert_eq!(second.payload, b"world");
        assert!(reader.next().unwrap().is_none());
    }

    #[test]
    fn fragmented_messages_require_continuations() {
        let mut bytes = encode(OPCODE_BINARY, b"ab", false);
        bytes.extend(encode(OPCODE_CONTINUATION, b"cd", false));
        bytes.extend(encode(OPCODE_CONTINUATION, b"ef", true));
        let mut reader = FrameReader::new(bytes);
        assert_eq!(reader.next().unwrap().expect("frame").payload, b"ab");
        assert_eq!(reader.next().unwrap().expect("frame").payload, b"cd");
        let last = reader.next().unwrap().expect("frame");
        assert_eq!(last.payload, b"ef");
        assert!(reader.next().unwrap().is_none());
    }

    #[test]
    fn a_continuation_without_a_message_is_a_protocol_error() {
        let bytes = encode(OPCODE_CONTINUATION, b"x", true);
        let mut reader = FrameReader::new(bytes);
        assert_eq!(reader.next(), Err(FrameError::Protocol));
    }

    #[test]
    fn interleaved_data_inside_a_fragment_is_a_protocol_error() {
        let mut bytes = encode(OPCODE_BINARY, b"ab", false);
        bytes.extend(encode(OPCODE_BINARY, b"cd", true));
        let mut reader = FrameReader::new(bytes);
        assert!(reader.next().unwrap().is_some());
        assert_eq!(reader.next(), Err(FrameError::Protocol));
    }

    #[test]
    fn masked_server_frames_are_rejected() {
        // A syntactically valid masked frame from the server: RFC 6455
        // forbids server masking, so the reader must reject it outright.
        let mask = [0x01u8, 0x02, 0x03, 0x04];
        let bytes = vec![
            0x82,
            0x82,
            mask[0],
            mask[1],
            mask[2],
            mask[3],
            b'h' ^ mask[0],
            b'i' ^ mask[1],
        ];
        let mut reader = FrameReader::new(bytes);
        assert_eq!(reader.next(), Err(FrameError::Protocol));
    }

    #[test]
    fn oversized_or_non_final_control_frames_are_rejected() {
        let mut big = vec![0x89, 126, 0x00, 126];
        big.extend(std::iter::repeat_n(b'x', 126));
        let mut reader = FrameReader::new(big);
        assert_eq!(reader.next(), Err(FrameError::Protocol));

        let fragmented_close = encode(OPCODE_CLOSE, &[0x03, 0xE8], false);
        let mut reader = FrameReader::new(fragmented_close);
        assert_eq!(reader.next(), Err(FrameError::Protocol));
    }

    #[test]
    fn partial_frames_wait_for_more_bytes() {
        let full = encode(OPCODE_BINARY, b"abcdef", true);
        for split in 1..full.len() {
            let mut reader = FrameReader::new(full[..split].to_vec());
            assert!(reader.next().unwrap().is_none(), "split at {split}");
            reader = FrameReader::new(full.to_vec());
            assert!(reader.next().unwrap().is_some());
        }
    }

    #[test]
    fn client_frames_are_masked_and_parseable() {
        let bytes = encode_frame(OPCODE_BINARY, b"payload");
        assert_eq!(bytes[0], 0x80 | OPCODE_BINARY);
        assert!(bytes[1] & 0x80 != 0, "client frames must be masked");
        let len = usize::from(bytes[1] & 0x7F);
        assert_eq!(len, 7);
        let mask = &bytes[2..6];
        let payload: Vec<u8> = bytes[6..6 + len]
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i % 4])
            .collect();
        assert_eq!(payload, b"payload");
    }

    #[test]
    fn large_client_frames_use_the_sixteen_bit_length() {
        let payload = vec![0xAB; 300];
        let bytes = encode_frame(OPCODE_BINARY, &payload);
        assert_eq!(bytes[1] & 0x7F, 126);
        assert_eq!(u16::from_be_bytes([bytes[2], bytes[3]]), 300);
    }
}
