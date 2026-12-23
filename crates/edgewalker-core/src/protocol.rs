//! Messages between the router (Windows side) and the receiver model of the
//! device screen. In-process only: nothing here is serialized or sent over the
//! air; `core::hid` turns the receiver's output into HID reports.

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
    /// the receiver keeps its current pointer position. `screen` = index of
    /// the device in the layout (`layout::Layout::screens`).
    Enter { screen: u8, edge: Edge, pos: u16, warp: bool },
    /// Input routing leaves the receiver: release everything, stop injecting.
    Leave,
    MouseMove { dx: i16, dy: i16 },
    Button { button: u8, down: bool },
    /// Wheel in Windows units (120 = one notch). dy > 0 = away from user.
    Wheel { dx: i16, dy: i16 },
    /// Key as USB HID usage (page 0x07).
    Key { usage: u8, action: KeyAction },
    ReleaseAll,
    /// Liveness probe (answered by the receiver with Pong).
    Ping { id: u32, t_us: u32, pad: u8 },

    // ---- receiver -> controller
    Pong { id: u32, t_us: u32 },
    /// Pointer left the receiver through `edge` (receiver's edge) at `pos`.
    Returned { edge: Edge, pos: u16 },
    /// Receiver state: whether it currently accepts input, and its screen size
    /// in points (layout metadata only).
    Status { accepting: bool, width: u16, height: u16 },
}

impl Msg {
    /// True for messages only the controller may send.
    pub fn is_controller_msg(&self) -> bool {
        !matches!(self, Msg::Pong { .. } | Msg::Returned { .. } | Msg::Status { .. })
    }
}
