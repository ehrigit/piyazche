//! SOCKS5 wire format from RFC 1928.
//!
//! Parsing is generic over `Read`, so tests can use byte slices. Nothing here
//! opens a socket. Only CONNECT is accepted; other commands are parsed and
//! then refused by the handler with a reply code.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// SOCKS protocol version this server speaks.
pub const VERSION: u8 = 5;
/// Method: no authentication required.
pub const METHOD_NO_AUTH: u8 = 0x00;
/// Method reply when no offered method is acceptable.
pub const METHOD_NO_ACCEPTABLE: u8 = 0xFF;
/// Command: establish a TCP connection.
pub const CMD_CONNECT: u8 = 0x01;

const ATYP_IPV4: u8 = 0x01;
const ATYP_DOMAIN: u8 = 0x03;
const ATYP_IPV6: u8 = 0x04;

/// Maximum DNS name length on the wire.
const MAX_DOMAIN_LEN: usize = 255;

/// Reply codes from RFC 1928 section 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reply {
    Succeeded = 0x00,
    GeneralFailure = 0x01,
    NotAllowed = 0x02,
    NetworkUnreachable = 0x03,
    HostUnreachable = 0x04,
    ConnectionRefused = 0x05,
    TtlExpired = 0x06,
    CommandNotSupported = 0x07,
    AddressTypeNotSupported = 0x08,
}

/// A destination address as sent by the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Ip(IpAddr),
    Domain(String),
}

/// A parsed client request. `command` is kept raw so the handler can refuse
/// unsupported commands with the correct reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub command: u8,
    pub address: Address,
    pub port: u16,
}

/// Why a message could not be parsed.
#[derive(Debug)]
pub enum ProtocolError {
    /// The version byte was not 5. No reply is sent.
    VersionMismatch(u8),
    /// The address type byte is not IPv4, domain, or IPv6.
    UnsupportedAddressType,
    /// The message is well formed in length but invalid in content.
    Malformed(&'static str),
    /// The stream failed, or ended before the message was complete.
    Io(io::Error),
}

impl From<io::Error> for ProtocolError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reads the client greeting and returns the methods it offers.
///
/// An empty method list is returned as-is, so the caller can answer with
/// `METHOD_NO_ACCEPTABLE`.
pub fn read_greeting<R: Read>(reader: &mut R) -> Result<Vec<u8>, ProtocolError> {
    let mut header = [0u8; 2];
    reader.read_exact(&mut header)?;
    if header[0] != VERSION {
        return Err(ProtocolError::VersionMismatch(header[0]));
    }
    let mut methods = vec![0u8; usize::from(header[1])];
    reader.read_exact(&mut methods)?;
    Ok(methods)
}

/// Writes the method the server selected.
pub fn write_method_choice<W: Write>(writer: &mut W, method: u8) -> io::Result<()> {
    writer.write_all(&[VERSION, method])
}

/// Reads one client request.
pub fn read_request<R: Read>(reader: &mut R) -> Result<Request, ProtocolError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    if header[0] != VERSION {
        return Err(ProtocolError::VersionMismatch(header[0]));
    }
    if header[2] != 0 {
        return Err(ProtocolError::Malformed("reserved byte must be zero"));
    }

    let address = match header[3] {
        ATYP_IPV4 => {
            let mut octets = [0u8; 4];
            reader.read_exact(&mut octets)?;
            Address::Ip(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        ATYP_IPV6 => {
            let mut octets = [0u8; 16];
            reader.read_exact(&mut octets)?;
            Address::Ip(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        ATYP_DOMAIN => {
            let mut length = [0u8; 1];
            reader.read_exact(&mut length)?;
            let length = usize::from(length[0]);
            if length == 0 || length > MAX_DOMAIN_LEN {
                return Err(ProtocolError::Malformed("domain name length out of range"));
            }
            let mut name = vec![0u8; length];
            reader.read_exact(&mut name)?;
            Address::Domain(validate_domain(&name)?)
        }
        _ => return Err(ProtocolError::UnsupportedAddressType),
    };

    let mut port = [0u8; 2];
    reader.read_exact(&mut port)?;
    let port = u16::from_be_bytes(port);
    if port == 0 {
        return Err(ProtocolError::Malformed(
            "destination port must be non-zero",
        ));
    }

    Ok(Request {
        command: header[1],
        address,
        port,
    })
}

/// Accepts ASCII letters, digits, `-`, `.`, and `_`. Rejects anything else,
/// including control characters and non-ASCII bytes.
fn validate_domain(name: &[u8]) -> Result<String, ProtocolError> {
    let valid = name
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
    if !valid {
        return Err(ProtocolError::Malformed(
            "domain name contains invalid characters",
        ));
    }
    // Only ASCII was accepted above, so this conversion cannot fail.
    String::from_utf8(name.to_vec())
        .map_err(|_| ProtocolError::Malformed("domain name is not valid text"))
}

/// Writes a reply. `bound` is the address the server reports as its own
/// outbound endpoint; use the unspecified address when there is none.
pub fn write_reply<W: Write>(writer: &mut W, reply: Reply, bound: SocketAddr) -> io::Result<()> {
    let mut message = Vec::with_capacity(22);
    message.extend_from_slice(&[VERSION, reply as u8, 0]);
    match bound.ip() {
        IpAddr::V4(ip) => {
            message.push(ATYP_IPV4);
            message.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            message.push(ATYP_IPV6);
            message.extend_from_slice(&ip.octets());
        }
    }
    message.extend_from_slice(&bound.port().to_be_bytes());
    writer.write_all(&message)
}

/// The unspecified IPv4 address and port zero, used in failure replies.
pub fn unspecified_address() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request_bytes(atyp_and_addr: &[u8], port: u16) -> Vec<u8> {
        let mut bytes = vec![VERSION, CMD_CONNECT, 0];
        bytes.extend_from_slice(atyp_and_addr);
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes
    }

    #[test]
    fn greeting_returns_offered_methods() {
        let mut input: &[u8] = &[5, 2, 0x02, 0x00];
        assert_eq!(read_greeting(&mut input).unwrap(), vec![0x02, 0x00]);
    }

    #[test]
    fn greeting_with_wrong_version_is_rejected() {
        let mut input: &[u8] = &[4, 1, 0];
        assert!(matches!(
            read_greeting(&mut input),
            Err(ProtocolError::VersionMismatch(4))
        ));
    }

    #[test]
    fn greeting_truncated_inside_method_list_is_an_io_error() {
        let mut input: &[u8] = &[5, 3, 0x00];
        match read_greeting(&mut input) {
            Err(ProtocolError::Io(error)) => assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof),
            other => panic!("expected truncation, got {other:?}"),
        }
    }

    #[test]
    fn ipv4_request_parses() {
        let bytes = request_bytes(&[ATYP_IPV4, 192, 0, 2, 7], 443);
        let request = read_request(&mut bytes.as_slice()).unwrap();
        assert_eq!(request.command, CMD_CONNECT);
        assert_eq!(
            request.address,
            Address::Ip(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)))
        );
        assert_eq!(request.port, 443);
    }

    #[test]
    fn ipv6_request_parses() {
        let mut addr = vec![ATYP_IPV6];
        addr.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        let bytes = request_bytes(&addr, 8080);
        let request = read_request(&mut bytes.as_slice()).unwrap();
        assert_eq!(
            request.address,
            Address::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST))
        );
        assert_eq!(request.port, 8080);
    }

    #[test]
    fn domain_request_parses() {
        let mut addr = vec![ATYP_DOMAIN, 11];
        addr.extend_from_slice(b"example.com");
        let bytes = request_bytes(&addr, 80);
        let request = read_request(&mut bytes.as_slice()).unwrap();
        assert_eq!(request.address, Address::Domain("example.com".into()));
    }

    #[test]
    fn zero_length_domain_is_malformed() {
        let bytes = request_bytes(&[ATYP_DOMAIN, 0], 80);
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn domain_with_control_characters_is_malformed() {
        let mut addr = vec![ATYP_DOMAIN, 4];
        addr.extend_from_slice(b"a\0bc");
        let bytes = request_bytes(&addr, 80);
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn unknown_address_type_is_reported_as_such() {
        let bytes = request_bytes(&[0x09, 1, 2, 3, 4], 80);
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::UnsupportedAddressType)
        ));
    }

    #[test]
    fn zero_port_is_malformed() {
        let bytes = request_bytes(&[ATYP_IPV4, 127, 0, 0, 1], 0);
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn nonzero_reserved_byte_is_malformed() {
        let mut bytes = request_bytes(&[ATYP_IPV4, 127, 0, 0, 1], 80);
        bytes[2] = 1;
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn truncated_request_is_an_io_error() {
        let bytes = request_bytes(&[ATYP_IPV4, 127, 0], 80);
        // Bind the truncated slice with a concrete type: in feature builds
        // whose dependency graph contains bstr/winnow, `[u8]::as_ref` alone
        // is ambiguous (multiple AsRef impls for [u8]).
        let mut truncated: &[u8] = &bytes[..bytes.len() - 1];
        match read_request(&mut truncated) {
            Err(ProtocolError::Io(error)) => assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof),
            other => panic!("expected truncation, got {other:?}"),
        }
    }

    #[test]
    fn request_with_wrong_version_is_rejected() {
        let mut bytes = request_bytes(&[ATYP_IPV4, 127, 0, 0, 1], 80);
        bytes[0] = 4;
        assert!(matches!(
            read_request(&mut bytes.as_slice()),
            Err(ProtocolError::VersionMismatch(4))
        ));
    }

    #[test]
    fn ipv4_reply_has_expected_layout() {
        let mut out = Vec::new();
        write_reply(
            &mut out,
            Reply::Succeeded,
            SocketAddr::from(([10, 0, 0, 1], 9000)),
        )
        .unwrap();
        assert_eq!(out, vec![5, 0, 0, 1, 10, 0, 0, 1, 0x23, 0x28]);
    }

    #[test]
    fn ipv6_reply_uses_ipv6_address_type() {
        let mut out = Vec::new();
        write_reply(
            &mut out,
            Reply::ConnectionRefused,
            SocketAddr::from((Ipv6Addr::LOCALHOST, 1)),
        )
        .unwrap();
        assert_eq!(out[3], ATYP_IPV6);
        assert_eq!(out.len(), 4 + 16 + 2);
        assert_eq!(out[1], Reply::ConnectionRefused as u8);
    }
}
