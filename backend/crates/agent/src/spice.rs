//! The parts of the SPICE protocol that a VM's screen needs: linking a
//! channel, its messages, and what QEMU draws on a display.
//! <https://www.spice-space.org/spice-protocol.html>. Numbers are little-endian.

use anyhow::{Context, bail, ensure};
use num_bigint::BigUint;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::screen::Picture;

pub const MAIN: u8 = 1;
pub const DISPLAY: u8 = 2;
pub const INPUTS: u8 = 3;

/// Larger than any picture (4K in 32 bit is 32 MiB).
const MAX_MESSAGE: usize = 64 << 20;
/// The server's key in its link reply, and what is encrypted with it.
const PUBLIC_KEY: usize = 162;
const TICKET: usize = 128;
const COMMON_AUTH_SELECTION: u32 = 1;
const COMMON_AUTH_SPICE: u32 = 1 << 1;
const COMMON_MINI_HEADER: u32 = 1 << 3;
const DISPLAY_PREF_COMPRESSION: u32 = 1 << 6;

/// Messages of every channel.
pub mod common {
    pub const SET_ACK: u16 = 3;
    pub const PING: u16 = 4;
    pub const DISCONNECTING: u16 = 6;
    pub const TO_ACK_SYNC: u16 = 1;
    pub const TO_ACK: u16 = 2;
    pub const TO_PONG: u16 = 3;
}

pub mod main {
    pub const INIT: u16 = 103;
    pub const CHANNELS_LIST: u16 = 104;
    pub const MOUSE_MODE: u16 = 105;
    pub const TO_ATTACH_CHANNELS: u16 = 104;
    pub const TO_MOUSE_MODE_REQUEST: u16 = 105;
    /// The pointer goes to positions, not by movements.
    pub const MOUSE_CLIENT: u32 = 2;
}

pub mod display {
    pub const COPY_BITS: u16 = 104;
    pub const DRAW_FILL: u16 = 302;
    pub const DRAW_COPY: u16 = 304;
    pub const DRAW_BLACKNESS: u16 = 306;
    pub const DRAW_WHITENESS: u16 = 307;
    pub const SURFACE_CREATE: u16 = 314;
    pub const SURFACE_DESTROY: u16 = 315;
    pub const TO_INIT: u16 = 101;
    pub const TO_PREFERRED_COMPRESSION: u16 = 103;
    pub const COMPRESSION_OFF: u8 = 1;
}

pub mod inputs {
    pub const TO_KEY_DOWN: u16 = 101;
    pub const TO_KEY_UP: u16 = 102;
    pub const TO_MOTION: u16 = 111;
    pub const TO_POSITION: u16 = 112;
    pub const TO_PRESS: u16 = 113;
    pub const TO_RELEASE: u16 = 114;
}

/// Open a channel on a fresh connection. `session` is 0 for the main channel.
pub async fn link<S>(io: &mut S, session: u32, channel: u8) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let common = COMMON_AUTH_SELECTION | COMMON_AUTH_SPICE | COMMON_MINI_HEADER;
    let own = match channel {
        DISPLAY => vec![DISPLAY_PREF_COMPRESSION],
        _ => vec![],
    };
    let mut body = session.to_le_bytes().to_vec();
    body.extend([channel, 0]);
    for number in [1, own.len() as u32, 18, common] {
        body.extend(number.to_le_bytes());
    }
    body.extend(own.iter().flat_map(|caps| caps.to_le_bytes()));
    let mut hello = b"REDQ".to_vec();
    for number in [2, 2, body.len() as u32] {
        hello.extend(number.to_le_bytes());
    }
    hello.extend(body);
    io.write_all(&hello).await?;

    let mut head = [0; 16];
    io.read_exact(&mut head).await?;
    ensure!(&head[..4] == b"REDQ", "this is not SPICE");
    let len = u32::from_le_bytes(head[12..].try_into()?) as usize;
    ensure!((4..=4096).contains(&len), "a link reply of {len} bytes");
    let mut reply = vec![0; len];
    io.read_exact(&mut reply).await?;
    let error = u32::from_le_bytes(reply[..4].try_into()?);
    ensure!(error == 0, "the display refused the link (error {error})");

    // Sign in with a ticket (1): an empty password. Incus turns tickets off,
    // but QEMU still refuses one that it can't decrypt.
    io.write_all(&1u32.to_le_bytes()).await?;
    let key = reply.get(4..4 + PUBLIC_KEY).context("no public key")?;
    io.write_all(&ticket(key)?).await?;
    let result = io.read_u32_le().await?;
    ensure!(result == 0, "the display refused access (error {result})");
    Ok(())
}

/// An empty password (its NUL only) for the RSA key of 1024 bits in `key`, which
/// is DER: RSA-OAEP with SHA-1. There is nothing to keep secret in it, so it
/// needs no random numbers, and the TLS library refuses keys this short.
fn ticket(key: &[u8]) -> anyhow::Result<[u8; TICKET]> {
    // Up to the number that the modulus is, and the usual exponent after it.
    let (head, rest) = key.split_at_checked(29).context("a short public key")?;
    let (modulus, end) = rest.split_at_checked(TICKET).context("a short key")?;
    ensure!(
        head.ends_with(&[2, 0x81, 0x81, 0]) && end.starts_with(&[2, 3, 1, 0, 1]),
        "an unknown kind of public key"
    );
    const HASH: usize = 20;
    let mask = |seed: &[u8], out: &mut [u8]| {
        for (count, block) in (0u32..).zip(out.chunks_mut(HASH)) {
            let hash = Sha1::new().chain_update(seed);
            let hash = hash.chain_update(count.to_be_bytes()).finalize();
            block.iter_mut().zip(hash).for_each(|(b, h)| *b ^= h);
        }
    };
    let mut padded = [0; TICKET];
    let (seed, data) = padded[1..].split_at_mut(HASH);
    data[..HASH].copy_from_slice(&Sha1::digest(b""));
    data[TICKET - 1 - HASH - 2] = 1;
    mask(seed, data);
    mask(data, seed);
    let [padded, modulus] = [&padded[..], modulus].map(BigUint::from_bytes_be);
    ensure!(modulus.bits() > 0, "a public key of zero");
    let encrypted = padded.modpow(&65537u32.into(), &modulus).to_bytes_be();
    let mut ticket = [0; TICKET];
    ticket[TICKET - encrypted.len()..].copy_from_slice(&encrypted);
    Ok(ticket)
}

/// The next message of a channel: its type and body.
pub async fn receive(io: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<(u16, Vec<u8>)> {
    let kind = io.read_u16_le().await?;
    let len = io.read_u32_le().await? as usize;
    ensure!(len <= MAX_MESSAGE, "a display message of {len} bytes");
    let mut body = vec![0; len];
    io.read_exact(&mut body).await?;
    Ok((kind, body))
}

pub fn message(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut message = kind.to_le_bytes().to_vec();
    message.extend((body.len() as u32).to_le_bytes());
    message.extend(body);
    message
}

/// Reads numbers from the body of a message.
pub struct Reader<'a> {
    all: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(all: &'a [u8]) -> Reader<'a> {
        Reader { all, at: 0 }
    }
    fn take(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        let end = self.at.checked_add(n).context("a bad length")?;
        let bytes = self.all.get(self.at..end).context("a short message")?;
        self.at = end;
        Ok(bytes)
    }
    pub fn u8(&mut self) -> anyhow::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> anyhow::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> anyhow::Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn rect(&mut self) -> anyhow::Result<Rect> {
        let (top, left) = (self.i32()?, self.i32()?);
        let (bottom, right) = (self.i32()?, self.i32()?);
        Ok(Rect {
            left,
            top,
            right,
            bottom,
        })
    }
}

/// `right` and `bottom` are outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn and(self, other: Rect) -> Rect {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
    pub fn is_empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }
}

/// Where a drawing goes: the box, and what parts of it.
struct Base {
    surface: u32,
    area: Rect,
    clip: Vec<Rect>,
}

impl Base {
    fn read(r: &mut Reader<'_>) -> anyhow::Result<Base> {
        let (surface, area) = (r.u32()?, r.rect()?);
        let mut clip = Vec::new();
        if r.u8()? == 0 {
            clip.push(area);
        } else {
            for _ in 0..r.u32()? {
                clip.push(r.rect()?.and(area));
            }
        }
        Ok(Base {
            surface,
            area,
            clip,
        })
    }
}

/// Draw what a display message says. Only the first surface is the screen.
/// `false` for a drawing that isn't known.
pub fn draw(picture: &mut Picture, kind: u16, body: &[u8]) -> anyhow::Result<bool> {
    let mut r = Reader::new(body);
    match kind {
        display::SURFACE_CREATE => {
            let (surface, width, height) = (r.u32()?, r.u32()?, r.u32()?);
            if surface == 0 {
                ensure!(
                    (1..=8192).contains(&width) && (1..=8192).contains(&height),
                    "a screen of {width}x{height}"
                );
                picture.resize(width as u16, height as u16);
            }
        }
        display::DRAW_FILL => {
            let base = Base::read(&mut r)?;
            // 1: one colour. 0: nothing, 2: a pattern.
            if r.u8()? != 1 {
                return Ok(false);
            }
            let color = r.u32()?.to_le_bytes();
            fill(picture, &base, [color[0], color[1], color[2]]);
        }
        display::DRAW_BLACKNESS => fill(picture, &Base::read(&mut r)?, [0; 3]),
        display::DRAW_WHITENESS => fill(picture, &Base::read(&mut r)?, [0xff; 3]),
        display::COPY_BITS => {
            let base = Base::read(&mut r)?;
            let (x, y) = (r.i32()?, r.i32()?);
            if base.surface == 0 {
                let (dx, dy) = (
                    x.wrapping_sub(base.area.left),
                    y.wrapping_sub(base.area.top),
                );
                // Each part from the picture as it was before. Only where it
                // comes from: a window that is moved does this many times a second.
                let before = picture.clone_pixels(Rect {
                    left: x,
                    top: y,
                    right: base.area.right.saturating_add(dx),
                    bottom: base.area.bottom.saturating_add(dy),
                });
                for part in base.clip {
                    picture.paint(part, |x, y| {
                        before.get(x.wrapping_add(dx), y.wrapping_add(dy))
                    });
                }
            }
        }
        display::DRAW_COPY => return copy(picture, body),
        _ => return Ok(false),
    }
    Ok(true)
}

fn fill(picture: &mut Picture, base: &Base, bgr: [u8; 3]) {
    if base.surface == 0 {
        for part in &base.clip {
            picture.paint(*part, |_, _| Some(bgr));
        }
    }
}

/// `DRAW_COPY`: a bitmap, as it is.
fn copy(picture: &mut Picture, body: &[u8]) -> anyhow::Result<bool> {
    let mut r = Reader::new(body);
    let base = Base::read(&mut r)?;
    let image = r.u32()? as usize;
    let source = r.rect()?;
    if base.surface != 0 || image == 0 {
        return Ok(false);
    }
    // The image is elsewhere in the message. First its descriptor.
    let mut r = Reader {
        all: body,
        at: image,
    };
    r.take(8)?;
    let kind = r.u8()?;
    r.take(1 + 4 + 4)?;
    if kind != 0 {
        bail!("a compressed picture (type {kind}), which wasn't asked for");
    }
    let (format, flags) = (r.u8()?, r.u8()?);
    let (width, height, stride) = (r.u32()? as usize, r.u32()? as usize, r.u32()? as usize);
    // The palette's place, or its id in a cache.
    r.take(if flags & 2 != 0 { 8 } else { 4 })?;
    let size: usize = match format {
        6 => 2,
        7 => 3,
        8 | 9 => 4,
        _ => return Ok(false),
    };
    ensure!(
        width.checked_mul(size).is_some_and(|row| row <= stride),
        "a bitmap with short rows"
    );
    let data = r.take(stride.checked_mul(height).context("a bad length")?)?;
    let top_down = flags & 4 != 0;
    let (dx, dy) = (
        source.left.wrapping_sub(base.area.left),
        source.top.wrapping_sub(base.area.top),
    );
    let pixel = |x: i32, y: i32| {
        let x = usize::try_from(x.wrapping_add(dx)).ok()?;
        let y = usize::try_from(y.wrapping_add(dy)).ok()?;
        if x >= width || y >= height {
            return None;
        }
        let row = if top_down { y } else { height - 1 - y };
        let at = &data[row * stride + x * size..][..size];
        Some(if size == 2 {
            let value = u16::from_le_bytes([at[0], at[1]]);
            // 5 bits per colour, to 8.
            [value, value >> 5, value >> 10].map(|c| {
                let c = (c & 31) as u8;
                c << 3 | c >> 2
            })
        } else {
            [at[0], at[1], at[2]]
        })
    };
    for part in base.clip {
        picture.paint(part, pixel);
    }
    Ok(true)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn base(area: [i32; 4], clip: &[[i32; 4]]) -> Vec<u8> {
        let mut body = 0u32.to_le_bytes().to_vec();
        let rect = |body: &mut Vec<u8>, [left, top, right, bottom]: [i32; 4]| {
            for number in [top, left, bottom, right] {
                body.extend(number.to_le_bytes());
            }
        };
        rect(&mut body, area);
        body.push(u8::from(!clip.is_empty()));
        if !clip.is_empty() {
            body.extend((clip.len() as u32).to_le_bytes());
            for part in clip {
                rect(&mut body, *part);
            }
        }
        body
    }

    /// A `DRAW_COPY` of a 32 bit bitmap that fills `area`.
    pub(crate) fn draw_copy(area: [i32; 4], clip: &[[i32; 4]], top_down: bool) -> Vec<u8> {
        let mut body = base(area, clip);
        let (width, height) = (area[2] - area[0], area[3] - area[1]);
        // Pointer, source, rop, scale mode, mask.
        let image = body.len() + 4 + 16 + 3 + 13;
        body.extend((image as u32).to_le_bytes());
        for number in [0, 0, height, width] {
            body.extend(number.to_le_bytes());
        }
        body.extend([0; 16]);
        body.extend([0; 8]);
        body.extend([0, 0]);
        body.extend((width as u32).to_le_bytes());
        body.extend((height as u32).to_le_bytes());
        body.extend([8, if top_down { 4 } else { 0 }]);
        for number in [width, height, width * 4, 0] {
            body.extend(number.to_le_bytes());
        }
        for y in 0..height {
            for x in 0..width {
                body.extend([x as u8, y as u8, 7, 0xff]);
            }
        }
        body
    }

    fn picture() -> Picture {
        let mut picture = Picture::default();
        let mut create = Vec::new();
        for number in [0u32, 8, 6, 32, 1] {
            create.extend(number.to_le_bytes());
        }
        assert!(draw(&mut picture, display::SURFACE_CREATE, &create).unwrap());
        picture
    }

    fn at(picture: &Picture, x: i32, y: i32) -> [u8; 3] {
        picture
            .clone_pixels(Rect {
                left: x,
                top: y,
                right: x + 1,
                bottom: y + 1,
            })
            .get(x, y)
            .unwrap()
    }

    #[test]
    fn a_bitmap_goes_to_its_place() {
        let mut p = picture();
        let body = draw_copy([2, 1, 5, 4], &[], true);
        assert!(draw(&mut p, display::DRAW_COPY, &body).unwrap());
        assert_eq!(at(&p, 2, 1), [0, 0, 7]);
        assert_eq!(at(&p, 4, 3), [2, 2, 7]);
        assert_eq!(at(&p, 5, 3), [0; 3]);
        // Its rows from below.
        let body = draw_copy([2, 1, 5, 4], &[], false);
        draw(&mut p, display::DRAW_COPY, &body).unwrap();
        assert_eq!(at(&p, 2, 1), [0, 2, 7]);
    }

    #[test]
    fn what_is_outside_is_not_drawn() {
        let mut p = picture();
        let body = draw_copy([-2, -2, 20, 20], &[[0, 0, 1, 1]], true);
        draw(&mut p, display::DRAW_COPY, &body).unwrap();
        assert_eq!(at(&p, 0, 0), [2, 2, 7]);
        assert_eq!(at(&p, 1, 1), [0; 3]);
        let body = draw_copy([-2, -2, 20, 20], &[], true);
        draw(&mut p, display::DRAW_COPY, &body).unwrap();
        assert_eq!(at(&p, 7, 5), [9, 7, 7]);
    }

    #[test]
    fn fills_and_moves() {
        let mut p = picture();
        let mut fill = base([0, 0, 2, 2], &[]);
        fill.push(1);
        fill.extend(0x0011_2233u32.to_le_bytes());
        assert!(draw(&mut p, display::DRAW_FILL, &fill).unwrap());
        assert_eq!(at(&p, 1, 1), [0x33, 0x22, 0x11]);
        let mut copy = base([1, 1, 3, 3], &[]);
        copy.extend([0; 8]);
        assert!(draw(&mut p, display::COPY_BITS, &copy).unwrap());
        assert_eq!(at(&p, 2, 2), [0x33, 0x22, 0x11]);
        assert_eq!(at(&p, 3, 2), [0; 3]);
    }

    /// No message, however broken, may do more than fail.
    #[test]
    fn broken_messages_fail() {
        let body = draw_copy([2, 1, 5, 4], &[[2, 1, 3, 3]], true);
        for len in 0..body.len() {
            assert!(draw(&mut picture(), display::DRAW_COPY, &body[..len]).is_err());
        }
        for at in 0..body.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut body = body.clone();
                body[at] = value;
                let _ = draw(&mut picture(), display::DRAW_COPY, &body);
            }
        }
    }

    #[test]
    fn a_public_key_of_zero_is_refused() {
        let mut key = vec![0; 25];
        key.extend([2, 0x81, 0x81, 0]);
        key.extend([0; TICKET]);
        key.extend([2, 3, 1, 0, 1]);
        assert!(ticket(&key).is_err());
    }
}
