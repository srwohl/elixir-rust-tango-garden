//! Wire constraints and host/site endpoint descriptors for the GIOP/QUIC binding.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

use crate::connection::{ClientConnection, ConnectionError};
use crate::giop::{MessageHeader, Version, BYTE_ORDER_BIT, MSG_FRAGMENT, MSG_HEADER_SIZE};

pub const ALPN: &[u8] = b"tango-giop/1";
pub const VERSION: Version = Version::V1_2;
pub const MAX_MESSAGE_SIZE: usize = crate::fragment::DEFAULT_MAX_MESSAGE_SIZE;
pub const SCHEME: &str = "giop+quic";
const URI_PREFIX: &str = "giop+quic://";
const MAX_DESCRIPTOR_SIZE: usize = 8192;

/// One object on a GIOP/QUIC listener. The key is bytes, not a Tango name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub addr: SocketAddr,
    pub object_key: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointError(&'static str);

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for EndpointError {}

impl Endpoint {
    pub fn parse(uri: &str) -> Result<Self, EndpointError> {
        if uri.len() > MAX_DESCRIPTOR_SIZE
            || uri
                .bytes()
                .any(|b| !(0x21..=0x7e).contains(&b) || b"#<>\"{}|\\^`".contains(&b))
        {
            return Err(EndpointError("invalid or oversized GIOP/QUIC descriptor"));
        }
        let (addr, query) = uri
            .strip_prefix(URI_PREFIX)
            .and_then(|uri| uri.split_once('?'))
            .ok_or(EndpointError("expected a giop+quic authority and query"))?;
        let addr = addr
            .parse()
            .map_err(|_| EndpointError("invalid GIOP/QUIC address"))?;
        let addr_scope = endpoint_scope(addr)?;
        let (mut version, mut scope, mut key) = (None, None, None);
        for entry in query.split('&') {
            let (field, value) = entry
                .split_once('=')
                .ok_or(EndpointError("invalid endpoint parameter"))?;
            if field.is_empty() || field.contains('%') {
                return Err(EndpointError("endpoint parameter names must be literal"));
            }
            let slot = match field {
                "v" => &mut version,
                "scope" => &mut scope,
                "key" => &mut key,
                _ => continue,
            };
            if slot.replace(value).is_some() {
                return Err(EndpointError("repeated GIOP/QUIC parameter"));
            }
        }
        if version != Some("1") || scope != Some(addr_scope) {
            return Err(EndpointError(
                "GIOP/QUIC requires v=1 and a scope matching its address",
            ));
        }
        let object_key = key
            .filter(|value| !value.is_empty())
            .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())
            .ok_or(EndpointError(
                "expected a nonempty canonical base64url object key",
            ))?;
        Ok(Self { addr, object_key })
    }

    pub fn encode(&self) -> Result<String, EndpointError> {
        let scope = endpoint_scope(self.addr)?;
        if self.object_key.is_empty() || self.object_key.len() > MAX_DESCRIPTOR_SIZE {
            return Err(EndpointError("invalid GIOP/QUIC object key length"));
        }
        let key = URL_SAFE_NO_PAD.encode(&self.object_key);
        let uri = format!("{URI_PREFIX}{}?scope={scope}&v=1&key={key}", self.addr);
        if uri.len() > MAX_DESCRIPTOR_SIZE {
            return Err(EndpointError("oversized GIOP/QUIC descriptor"));
        }
        Ok(uri)
    }
}

pub fn endpoint_scope(addr: SocketAddr) -> Result<&'static str, EndpointError> {
    let SocketAddr::V4(addr) = addr else {
        return Err(EndpointError("GIOP/QUIC requires IPv4"));
    };
    let ip = addr.ip();
    if addr.port() == 0 || ip.octets()[0] == 0 || ip.is_multicast() || ip.is_broadcast() {
        return Err(EndpointError(
            "GIOP/QUIC requires a unicast address and nonzero port",
        ));
    }
    if *ip == Ipv4Addr::LOCALHOST {
        Ok("host")
    } else if ip.is_loopback() {
        Err(EndpointError("GIOP/QUIC host profile requires 127.0.0.1"))
    } else {
        Ok("site")
    }
}

/// The binding uses little-endian GIOP 1.2 and does not use GIOP fragmentation.
/// QUIC may still split the bytes across arbitrary packets or reads.
pub fn accepts_header(header: &MessageHeader) -> bool {
    header.version == VERSION
        && header.flags == BYTE_ORDER_BIT
        && header.msg_type != MSG_FRAGMENT
        && header.size <= (MAX_MESSAGE_SIZE - MSG_HEADER_SIZE) as u32
}

/// Build client framing state with the GIOP/QUIC inbound header policy.
/// Outbound requests must fit in one frame (at most [`MAX_MESSAGE_SIZE`] bytes).
pub fn client_connection() -> ClientConnection {
    ClientConnection::with_header_policy(VERSION, |header| {
        accepts_header(header)
            .then_some(())
            .ok_or(ConnectionError::InvalidQuicHeader)
    })
}

impl ClientConnection {
    /// Compatibility constructor; see [`client_connection`].
    pub fn for_quic() -> Self {
        client_connection()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "giop+quic://127.0.0.1:50000?";

    #[test]
    fn client_rejects_an_oversized_header_before_the_body_arrives() {
        let mut header = *b"GIOP\x01\x02\x01\x01\0\0\0\0";
        let max_body = (MAX_MESSAGE_SIZE - MSG_HEADER_SIZE) as u32;
        header[8..].copy_from_slice(&max_body.to_le_bytes());
        assert_eq!(client_connection().handle_input(&header), Ok(()));

        header[8..].copy_from_slice(&(max_body + 1).to_le_bytes());
        let mut conn = client_connection();
        assert_eq!(conn.handle_input(&header[..8]), Ok(()));
        assert_eq!(
            conn.handle_input(&header[8..]),
            Err(ConnectionError::InvalidQuicHeader)
        );
        assert_eq!(ClientConnection::new(VERSION).handle_input(&header), Ok(()));
    }

    #[test]
    fn endpoint_is_self_contained_and_preserves_binary_keys() {
        let uri = format!("{PREFIX}scope=host&v=1&key=AP_-&future=ignored");
        let endpoint = Endpoint::parse(&uri).unwrap();
        assert_eq!(endpoint.addr, "127.0.0.1:50000".parse().unwrap());
        assert_eq!(endpoint.object_key, [0, 0xff, 0xfe]);
        assert_eq!(
            endpoint.encode().unwrap(),
            format!("{PREFIX}scope=host&v=1&key=AP_-")
        );
    }

    #[test]
    fn site_requires_a_non_loopback_unicast_address() {
        let uri = "giop+quic://192.0.2.1:50000?scope=site&v=1&key=AA";
        assert_eq!(Endpoint::parse(uri).unwrap().encode().unwrap(), uri);
        assert!(Endpoint::parse(&uri.replace("scope=site", "scope=host")).is_err());
        for ip in ["0.0.0.0", "127.0.0.1", "224.0.0.1", "255.255.255.255"] {
            assert!(
                Endpoint::parse(&uri.replace("192.0.2.1", ip)).is_err(),
                "{ip}"
            );
        }
    }

    #[test]
    fn rejects_missing_noncanonical_ambiguous_and_oversized_keys() {
        for query in [
            "scope=host&v=1",
            "scope=host&v=1&key=",
            "scope=host&v=1&key=AA==",
            "scope=host&v=1&key=AB",
            "scope=host&v=1&key=AA&key=AQ",
            "scope=host&v=1&key=AA&%6bey=AQ",
            "scope=site&v=1&key=AA",
            "scope=host&v=2&key=AA",
        ] {
            assert!(
                Endpoint::parse(&format!("{PREFIX}{query}")).is_err(),
                "accepted {query}"
            );
        }
        assert!(
            Endpoint::parse(&format!("{PREFIX}scope=host&v=1&key={}", "A".repeat(8192))).is_err()
        );
        assert!(Endpoint::parse("giop+quic://127.0.0.1:0?scope=host&v=1&key=AA").is_err());
        assert!(Endpoint::parse("giop+quic://localhost:50000?scope=host&v=1&key=AA").is_err());
    }
}
