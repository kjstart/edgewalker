//! Edgewalker wire protocol (inner, plaintext layer).
//!
//! The protocol is deliberately closed: a fixed set of keyboard/mouse control
//! messages plus the minimum link/layout metadata needed for edge switching.
//! There is no generic data channel. Every message type has an exact encoded
//! length; anything else is rejected.
//!
//! A frame's plaintext is a concatenation of one or more messages (batching).

pub const PROTOCOL_VERSION: u8 = 1;
/// Largest plaintext payload we ever put in one frame.
pub const MAX_PLAINTEXT: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub fn opposite(self) -> Edge {
        match self {
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        }
    }
    fn to_u8(self) -> u8 {
        match self {
            Edge::Left => 0,
            Edge::Right => 1,
            Edge::Top => 2,
            Edge::Bottom => 3,
        }
    }
    fn from_u8(v: u8) -> Option<Edge> {
        Some(match v {
            0 => Edge::Left,
            1 => Edge::Right,
            2 => Edge::Top,
            3 => Edge::Bottom,
            _ => return None,
        })
    }
}

/// Key transition. `Repeat` is an OS auto-repeat of a key that is already down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Up,
    Down,
    Repeat,
}

/// Mouse buttons: 0 left, 1 right, 2 middle, 3 back (X1), 4 forward (X2).
pub const MAX_BUTTON: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    // ---- controller (machine with the physical keyboard/mouse) -> receiver
    /// Input routing enters the receiver. `edge` is the receiver's edge that
    /// faces the controller (also the return edge). If `warp`, the pointer is
    /// placed at `pos` (0..=65535) along that edge; otherwise (hotkey switch)
    /// the receiver keeps its current pointer position.
    Enter { edge: Edge, pos: u16, warp: bool },
    /// Input routing leaves the receiver: release everything, stop injecting.
    Leave,
    MouseMove { dx: i16, dy: i16 },
    Button { button: u8, down: bool },
    /// Wheel in Windows units (120 = one notch). dy > 0 = away from user.
    Wheel { dx: i16, dy: i16 },
    /// Key as USB HID usage (page 0x07).
    Key { usage: u8, action: KeyAction },
    ReleaseAll,
    /// Heartbeat / latency probe. `pad` = number of synthetic filler bytes
    /// (benchmark only; content is zeros, never user data).
    Ping { id: u32, t_us: u32, pad: u8 },

    // ---- receiver -> controller
    Pong { id: u32, t_us: u32 },
    /// Pointer left the receiver through `edge` (receiver's edge) at `pos`.
    Returned { edge: Edge, pos: u16 },
    /// Receiver state: whether it currently accepts input, and its screen size
    /// in points (layout metadata only).
    Status { accepting: bool, width: u16, height: u16 },
}

const T_ENTER: u8 = 0x01;
const T_LEAVE: u8 = 0x02;
const T_MOVE: u8 = 0x03;
const T_BUTTON: u8 = 0x04;
const T_WHEEL: u8 = 0x05;
const T_KEY: u8 = 0x06;
const T_RELEASE_ALL: u8 = 0x07;
const T_PING: u8 = 0x08;
const T_PONG: u8 = 0x41;
const T_RETURNED: u8 = 0x42;
const T_STATUS: u8 = 0x43;

pub const MAX_PING_PAD: u8 = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    UnknownType(u8),
    Truncated,
    BadField,
}

impl Msg {
    /// Encoded length in bytes (including the type byte).
    pub fn encoded_len(&self) -> usize {
        match self {
            Msg::Enter { .. } => 5,
            Msg::Leave | Msg::ReleaseAll => 1,
            Msg::MouseMove { .. } | Msg::Wheel { .. } => 5,
            Msg::Button { .. } | Msg::Key { .. } => 3,
            Msg::Ping { pad, .. } => 10 + *pad as usize,
            Msg::Pong { .. } => 9,
            Msg::Returned { .. } => 4,
            Msg::Status { .. } => 6,
        }
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        match *self {
            Msg::Enter { edge, pos, warp } => {
                out.push(T_ENTER);
                out.push(edge.to_u8());
                out.extend_from_slice(&pos.to_le_bytes());
                out.push(warp as u8);
            }
            Msg::Leave => out.push(T_LEAVE),
            Msg::MouseMove { dx, dy } => {
                out.push(T_MOVE);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
            }
            Msg::Button { button, down } => {
                out.extend_from_slice(&[T_BUTTON, button, down as u8]);
            }
            Msg::Wheel { dx, dy } => {
                out.push(T_WHEEL);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
            }
            Msg::Key { usage, action } => {
                let a = match action {
                    KeyAction::Up => 0,
                    KeyAction::Down => 1,
                    KeyAction::Repeat => 2,
                };
                out.extend_from_slice(&[T_KEY, usage, a]);
            }
            Msg::ReleaseAll => out.push(T_RELEASE_ALL),
            Msg::Ping { id, t_us, pad } => {
                out.push(T_PING);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&t_us.to_le_bytes());
                out.push(pad);
                out.extend(std::iter::repeat(0u8).take(pad as usize));
            }
            Msg::Pong { id, t_us } => {
                out.push(T_PONG);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&t_us.to_le_bytes());
            }
            Msg::Returned { edge, pos } => {
                out.push(T_RETURNED);
                out.push(edge.to_u8());
                out.extend_from_slice(&pos.to_le_bytes());
            }
            Msg::Status { accepting, width, height } => {
                out.push(T_STATUS);
                out.push(accepting as u8);
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
            }
        }
    }

    /// Decode one message from the front of `buf`; returns it and bytes used.
    pub fn decode(buf: &[u8]) -> Result<(Msg, usize), DecodeError> {
        let t = *buf.first().ok_or(DecodeError::Truncated)?;
        let need = |n: usize| if buf.len() < n { Err(DecodeError::Truncated) } else { Ok(()) };
        let u16_at = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]);
        let i16_at = |i: usize| i16::from_le_bytes([buf[i], buf[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        let bool_at = |i: usize| match buf[i] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::BadField),
        };
        let m = match t {
            T_ENTER => {
                need(5)?;
                let edge = Edge::from_u8(buf[1]).ok_or(DecodeError::BadField)?;
                Msg::Enter { edge, pos: u16_at(2), warp: bool_at(4)? }
            }
            T_LEAVE => Msg::Leave,
            T_MOVE => {
                need(5)?;
                Msg::MouseMove { dx: i16_at(1), dy: i16_at(3) }
            }
            T_BUTTON => {
                need(3)?;
                if buf[1] > MAX_BUTTON {
                    return Err(DecodeError::BadField);
                }
                Msg::Button { button: buf[1], down: bool_at(2)? }
            }
            T_WHEEL => {
                need(5)?;
                Msg::Wheel { dx: i16_at(1), dy: i16_at(3) }
            }
            T_KEY => {
                need(3)?;
                let action = match buf[2] {
                    0 => KeyAction::Up,
                    1 => KeyAction::Down,
                    2 => KeyAction::Repeat,
                    _ => return Err(DecodeError::BadField),
                };
                if buf[1] < 4 {
                    return Err(DecodeError::BadField); // 0..3 are not keys
                }
                Msg::Key { usage: buf[1], action }
            }
            T_RELEASE_ALL => Msg::ReleaseAll,
            T_PING => {
                need(10)?;
                let pad = buf[9];
                if pad > MAX_PING_PAD {
                    return Err(DecodeError::BadField);
                }
                need(10 + pad as usize)?;
                if buf[10..10 + pad as usize].iter().any(|&b| b != 0) {
                    return Err(DecodeError::BadField);
                }
                Msg::Ping { id: u32_at(1), t_us: u32_at(5), pad }
            }
            T_PONG => {
                need(9)?;
                Msg::Pong { id: u32_at(1), t_us: u32_at(5) }
            }
            T_RETURNED => {
                need(4)?;
                Msg::Returned { edge: Edge::from_u8(buf[1]).ok_or(DecodeError::BadField)?, pos: u16_at(2) }
            }
            T_STATUS => {
                need(6)?;
                Msg::Status { accepting: bool_at(1)?, width: u16_at(2), height: u16_at(4) }
            }
            other => return Err(DecodeError::UnknownType(other)),
        };
        let n = m.encoded_len();
        Ok((m, n))
    }

    /// True for messages only the controller may send.
    pub fn is_controller_msg(&self) -> bool {
        !matches!(self, Msg::Pong { .. } | Msg::Returned { .. } | Msg::Status { .. })
    }
}

/// Decode a whole frame payload into messages. Any error rejects the frame.
pub fn decode_all(mut buf: &[u8]) -> Result<Vec<Msg>, DecodeError> {
    let mut v = Vec::new();
    if buf.is_empty() {
        return Err(DecodeError::Truncated);
    }
    while !buf.is_empty() {
        let (m, n) = Msg::decode(buf)?;
        v.push(m);
        buf = &buf[n..];
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_samples() -> Vec<Msg> {
        vec![
            Msg::Enter { edge: Edge::Left, pos: 12345, warp: true },
            Msg::Enter { edge: Edge::Top, pos: 0, warp: false },
            Msg::Leave,
            Msg::MouseMove { dx: -300, dy: 7 },
            Msg::Button { button: 2, down: true },
            Msg::Wheel { dx: 0, dy: -240 },
            Msg::Key { usage: 0xE3, action: KeyAction::Repeat },
            Msg::ReleaseAll,
            Msg::Ping { id: 9, t_us: 0xdeadbeef, pad: 5 },
            Msg::Pong { id: 9, t_us: 1 },
            Msg::Returned { edge: Edge::Left, pos: 65535 },
            Msg::Status { accepting: true, width: 1512, height: 982 },
        ]
    }

    #[test]
    fn roundtrip_each_and_batched() {
        let mut all = Vec::new();
        for m in all_samples() {
            let mut b = Vec::new();
            m.encode(&mut b);
            assert_eq!(b.len(), m.encoded_len(), "{m:?}");
            assert_eq!(Msg::decode(&b).unwrap(), (m, b.len()));
            all.extend_from_slice(&b);
        }
        assert_eq!(decode_all(&all).unwrap(), all_samples());
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(decode_all(&[]), Err(DecodeError::Truncated));
        assert_eq!(decode_all(&[0x99]), Err(DecodeError::UnknownType(0x99)));
        assert_eq!(decode_all(&[T_MOVE, 1, 2, 3]), Err(DecodeError::Truncated));
        assert_eq!(decode_all(&[T_BUTTON, 9, 1]), Err(DecodeError::BadField));
        assert_eq!(decode_all(&[T_KEY, 0x04, 7]), Err(DecodeError::BadField));
        assert_eq!(decode_all(&[T_STATUS, 2, 0, 0, 0, 0]), Err(DecodeError::BadField));
        // ping padding must be zeros (no smuggled payload) and bounded
        let mut b = Vec::new();
        Msg::Ping { id: 1, t_us: 1, pad: 2 }.encode(&mut b);
        *b.last_mut().unwrap() = 0x41;
        assert_eq!(decode_all(&b), Err(DecodeError::BadField));
        let mut b = vec![T_PING, 0, 0, 0, 0, 0, 0, 0, 0, MAX_PING_PAD + 1];
        b.extend(std::iter::repeat(0).take(60));
        assert_eq!(decode_all(&b), Err(DecodeError::BadField));
        // a valid message followed by garbage rejects the whole frame
        assert!(decode_all(&[T_LEAVE, 0x99]).is_err());
    }
}
