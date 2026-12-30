//! Microsoft RD Gateway (`MS-TSGU`) binary packet framing and encoding over
//! WebSocket. Implements the subset needed for PAA (`gatewayaccesstoken`)
//! tunnel setup and raw RDP data relay.

pub const PKT_TYPE_HANDSHAKE_REQUEST: u16 = 0x1;
pub const PKT_TYPE_HANDSHAKE_RESPONSE: u16 = 0x2;
pub const PKT_TYPE_TUNNEL_CREATE: u16 = 0x4;
pub const PKT_TYPE_TUNNEL_RESPONSE: u16 = 0x5;
pub const PKT_TYPE_TUNNEL_AUTH: u16 = 0x6;
pub const PKT_TYPE_TUNNEL_AUTH_RESPONSE: u16 = 0x7;
pub const PKT_TYPE_CHANNEL_CREATE: u16 = 0x8;
pub const PKT_TYPE_CHANNEL_RESPONSE: u16 = 0x9;
pub const PKT_TYPE_DATA: u16 = 0xA;
pub const PKT_TYPE_KEEPALIVE: u16 = 0xD;
pub const PKT_TYPE_CLOSE_CHANNEL: u16 = 0x10;
pub const PKT_TYPE_CLOSE_CHANNEL_RESPONSE: u16 = 0x11;

pub const HTTP_EXTENDED_AUTH_PAA: u16 = 0x02;
pub const HTTP_TUNNEL_PACKET_FIELD_PAA_COOKIE: u16 = 0x01;
pub const HTTP_TUNNEL_RESPONSE_FIELD_TUNNEL_ID: u16 = 0x01;
pub const HTTP_TUNNEL_RESPONSE_FIELD_CAPS: u16 = 0x02;
pub const HTTP_CAPABILITY_IDLE_TIMEOUT: u32 = 0x02;
pub const HTTP_TUNNEL_AUTH_RESPONSE_FIELD_REDIR_FLAGS: u16 = 0x01;
pub const HTTP_TUNNEL_AUTH_RESPONSE_FIELD_IDLE_TIMEOUT: u16 = 0x02;
pub const HTTP_TUNNEL_REDIR_ENABLE_ALL: u32 = 0x8000_0000;
pub const HTTP_CHANNEL_RESPONSE_FIELD_CHANNELID: u16 = 0x01;

pub const ERROR_SUCCESS: u32 = 0x0000_0000;
pub const E_PROXY_INTERNALERROR: u32 = 0x8007_59D8;
pub const E_PROXY_RAP_ACCESSDENIED: u32 = 0x8007_59DA;
pub const E_PROXY_CAPABILITYMISMATCH: u32 = 0x8007_59E9;
pub const E_PROXY_COOKIE_AUTHENTICATION_ACCESS_DENIED: u32 = 0x8007_59F8;

pub const HEADER_LEN: usize = 8;
pub const DATA_HEADER_LEN: usize = HEADER_LEN + 2;
pub const MAX_PACKET_SIZE: usize = 65536 + HEADER_LEN;

/// One decoded MS-TSGU packet (`[type:u16][reserved:u16][size:u32][body]`).
#[derive(Debug, PartialEq, Eq)]
pub struct Packet {
    pub pkt_type: u16,
    pub body: Vec<u8>,
}

/// One borrowed MS-TSGU packet inside a read buffer.
#[derive(Debug, PartialEq, Eq)]
pub struct PacketRef<'a> {
    pub pkt_type: u16,
    pub body: &'a [u8],
    pub size: usize,
}

/// Inspect one complete packet at the start of `buf` without allocating or
/// mutating `buf`. Returns `Ok(None)` when more bytes are needed, or `Err` on
/// an invalid size.
pub fn peek_packet(buf: &[u8]) -> Result<Option<PacketRef<'_>>, &'static str> {
    if buf.len() < HEADER_LEN {
        return Ok(None);
    }
    let pkt_type = u16::from_le_bytes([buf[0], buf[1]]);
    let size = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    if !(HEADER_LEN..=MAX_PACKET_SIZE).contains(&size) {
        return Err("invalid MS-TSGU packet size");
    }
    if buf.len() < size {
        return Ok(None);
    }
    Ok(Some(PacketRef {
        pkt_type,
        body: &buf[HEADER_LEN..size],
        size,
    }))
}

/// Try to pop one complete packet from `buf`. Returns `Ok(None)` when more
/// bytes are needed, or `Err` if the declared packet size is invalid.
pub fn take_packet(buf: &mut Vec<u8>) -> Result<Option<Packet>, &'static str> {
    let Some(pkt) = peek_packet(buf)? else {
        return Ok(None);
    };
    let pkt_type = pkt.pkt_type;
    let body = pkt.body.to_vec();
    let size = pkt.size;
    buf.drain(..size);
    Ok(Some(Packet { pkt_type, body }))
}

pub fn encode_packet(pkt_type: u16, body: &[u8]) -> Vec<u8> {
    let size = (HEADER_LEN + body.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&pkt_type.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(body);
    out
}

pub struct HandshakeRequest {
    pub major: u8,
    pub minor: u8,
    pub ext_auth: u16,
}

pub fn parse_handshake_request(body: &[u8]) -> Option<HandshakeRequest> {
    if body.len() < 6 {
        return None;
    }
    Some(HandshakeRequest {
        major: body[0],
        minor: body[1],
        ext_auth: u16::from_le_bytes([body[4], body[5]]),
    })
}

pub fn encode_handshake_response(major: u8, minor: u8, caps: u16, error_code: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(10);
    body.extend_from_slice(&error_code.to_le_bytes());
    body.push(major);
    body.push(minor);
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&caps.to_le_bytes());
    encode_packet(PKT_TYPE_HANDSHAKE_RESPONSE, &body)
}

/// Extract the UTF-16LE PAA cookie from a `PKT_TYPE_TUNNEL_CREATE` body, if present.
pub fn parse_tunnel_create_cookie(body: &[u8]) -> Option<String> {
    if body.len() < 8 {
        return None;
    }
    let fields = u16::from_le_bytes([body[4], body[5]]);
    if fields & HTTP_TUNNEL_PACKET_FIELD_PAA_COOKIE == 0 {
        return None;
    }
    if body.len() < 10 {
        return None;
    }
    let size = u16::from_le_bytes([body[8], body[9]]) as usize;
    let slice = body.get(10..10 + size)?;
    Some(decode_utf16le(slice))
}

pub fn encode_tunnel_response(error_code: u32, tunnel_id: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(18);
    body.extend_from_slice(&0u16.to_le_bytes()); // server version
    body.extend_from_slice(&error_code.to_le_bytes());
    body.extend_from_slice(
        &(HTTP_TUNNEL_RESPONSE_FIELD_TUNNEL_ID | HTTP_TUNNEL_RESPONSE_FIELD_CAPS).to_le_bytes(),
    );
    body.extend_from_slice(&0u16.to_le_bytes()); // reserved
    body.extend_from_slice(&tunnel_id.to_le_bytes());
    body.extend_from_slice(&HTTP_CAPABILITY_IDLE_TIMEOUT.to_le_bytes());
    encode_packet(PKT_TYPE_TUNNEL_RESPONSE, &body)
}

pub fn encode_tunnel_auth_response(error_code: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(16);
    body.extend_from_slice(&error_code.to_le_bytes());
    body.extend_from_slice(
        &(HTTP_TUNNEL_AUTH_RESPONSE_FIELD_REDIR_FLAGS
            | HTTP_TUNNEL_AUTH_RESPONSE_FIELD_IDLE_TIMEOUT)
            .to_le_bytes(),
    );
    body.extend_from_slice(&0u16.to_le_bytes()); // reserved
    body.extend_from_slice(&HTTP_TUNNEL_REDIR_ENABLE_ALL.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes()); // idle timeout: disabled
    encode_packet(PKT_TYPE_TUNNEL_AUTH_RESPONSE, &body)
}

pub struct ChannelCreate {
    pub server: String,
    pub port: u16,
}

pub fn parse_channel_create(body: &[u8]) -> Option<ChannelCreate> {
    if body.len() < 8 || body[0] == 0 {
        return None;
    }
    let port = u16::from_le_bytes([body[2], body[3]]);
    let name_size = u16::from_le_bytes([body[6], body[7]]) as usize;
    let slice = body.get(8..8 + name_size)?;
    Some(ChannelCreate {
        server: decode_utf16le(slice),
        port,
    })
}

pub fn encode_channel_response(error_code: u32, channel_id: u32) -> Vec<u8> {
    encode_channel_pkt(PKT_TYPE_CHANNEL_RESPONSE, error_code, channel_id)
}

pub fn encode_close_channel_response(error_code: u32, channel_id: u32) -> Vec<u8> {
    encode_channel_pkt(PKT_TYPE_CLOSE_CHANNEL_RESPONSE, error_code, channel_id)
}

fn encode_channel_pkt(pkt_type: u16, error_code: u32, channel_id: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&error_code.to_le_bytes());
    body.extend_from_slice(&HTTP_CHANNEL_RESPONSE_FIELD_CHANNELID.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&channel_id.to_le_bytes());
    encode_packet(pkt_type, &body)
}

pub fn parse_data_payload(body: &[u8]) -> Option<&[u8]> {
    if body.len() < 2 {
        return None;
    }
    let len = u16::from_le_bytes([body[0], body[1]]) as usize;
    body.get(2..2 + len)
}

pub fn encode_data(chunk: &[u8]) -> Vec<u8> {
    let len = u16::try_from(chunk.len()).expect("RDP data chunk fits in u16");
    let size = (DATA_HEADER_LEN + chunk.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&PKT_TYPE_DATA.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(chunk);
    out
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_utf16le_nul(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn round_trips_packet_and_fragmentation() {
        let pkt = encode_data(b"hello-rdp");
        let mut buf = pkt[..5].to_vec();
        assert_eq!(take_packet(&mut buf).unwrap(), None);
        buf.extend_from_slice(&pkt[5..]);
        let parsed = take_packet(&mut buf).unwrap().unwrap();
        assert_eq!(parsed.pkt_type, PKT_TYPE_DATA);
        assert_eq!(parse_data_payload(&parsed.body), Some(&b"hello-rdp"[..]));
        assert!(buf.is_empty());
    }

    #[test]
    fn parses_tunnel_create_paa_cookie() {
        let cookie_bytes = encode_utf16le_nul("rdp_token_123");
        let mut body = Vec::new();
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&HTTP_TUNNEL_PACKET_FIELD_PAA_COOKIE.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&(cookie_bytes.len() as u16).to_le_bytes());
        body.extend_from_slice(&cookie_bytes);
        assert_eq!(
            parse_tunnel_create_cookie(&body).as_deref(),
            Some("rdp_token_123")
        );
    }

    #[test]
    fn parses_channel_create_target() {
        let name = encode_utf16le_nul("a7f3c912-4b8e-4d21-9a63-8c5f2e1d0b4a.incus");
        let mut body = Vec::new();
        body.push(1); // numResources
        body.push(0); // numAltResources
        body.extend_from_slice(&3389u16.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&(name.len() as u16).to_le_bytes());
        body.extend_from_slice(&name);
        let req = parse_channel_create(&body).unwrap();
        assert_eq!(req.server, "a7f3c912-4b8e-4d21-9a63-8c5f2e1d0b4a.incus");
        assert_eq!(req.port, 3389);
    }
}
