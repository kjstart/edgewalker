//! GATT identifiers of the Edgewalker control service (custom 128-bit).
//! The receiver (macOS) is the GATT server; the controller (Windows) is the
//! GATT client.

/// Primary service, advertised.
pub const SERVICE: u128 = 0x7a1e0001_5c4b_4f2a_9b8e_756e69484944;
/// Controller -> receiver: handshake and encrypted frames
/// (write without response).
pub const TX: u128 = 0x7a1e0002_5c4b_4f2a_9b8e_756e69484944;
/// Receiver -> controller: handshake response and encrypted frames (notify).
pub const RX: u128 = 0x7a1e0003_5c4b_4f2a_9b8e_756e69484944;

pub fn to_string(u: u128) -> String {
    let b = u.to_be_bytes();
    let h: Vec<String> = b.iter().map(|x| format!("{x:02X}")).collect();
    let h = h.concat();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

#[cfg(test)]
mod tests {
    #[test]
    fn format() {
        assert_eq!(super::to_string(super::SERVICE), "7A1E0001-5C4B-4F2A-9B8E-756E69484944");
    }
}
