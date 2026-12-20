//! Binary frames: a big-endian `u32` stream id followed by the payload.

use anyhow::{Result, ensure};

/// Prefix `bytes` with the stream id.
pub fn encode(stream_id: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&stream_id.to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

/// Split a frame into stream id and payload. Four bytes exactly is an empty payload.
pub fn decode(frame: &[u8]) -> Result<(u32, &[u8])> {
    ensure!(
        frame.len() >= 4,
        "frame too short: {} bytes, need at least 4",
        frame.len()
    );
    let (head, payload) = frame.split_at(4);
    let id = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    Ok((id, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let frame = encode(0x0102_0304, b"hello");
        assert_eq!(&frame[..4], &[1, 2, 3, 4]);
        assert_eq!(decode(&frame).unwrap(), (0x0102_0304, &b"hello"[..]));
    }

    #[test]
    fn frame_empty_payload() {
        let frame = encode(9, b"");
        assert_eq!(frame.len(), 4);
        assert_eq!(decode(&frame).unwrap(), (9, &b""[..]));
    }

    #[test]
    fn frame_rejects_short() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[0, 0, 1]).is_err());
    }
}
