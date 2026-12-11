//! The gateway's DIN 43863-5 equipment identifier as carried in wake-ups and orders.

use std::io;

/// Synthetic equipment identifier of the fixture gateway.
pub const FIXTURE_RECIPIENT: [u8; 9] = [0x0e, b'T', b'S', b'T', 0, 0, 0, 0, 1];

/// Parse a commissioned equipment identifier from 18 hexadecimal digits.
pub fn parse_recipient(hex: &str) -> io::Result<[u8; 9]> {
    if hex.len() != 18 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an 18-digit hexadecimal gateway ID",
        ));
    }
    let mut id = [0; 9];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("validated hexadecimal octet");
    }
    if !smgw_core::wakeup::valid_recipient(&id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid gateway equipment identifier",
        ));
    }
    Ok(id)
}

/// Lower-case hexadecimal form, as stored and shown.
pub fn format_recipient(id: &[u8; 9]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// The DIN 43863-5 identification, such as `ETST0000000001`: medium, FLAG,
/// fabrication block (two hex digits, as the WAN-API writes it) and an
/// eight-digit number.
pub fn identification(id: &[u8; 9]) -> String {
    let number = u32::from_be_bytes([id[5], id[6], id[7], id[8]]);
    let flag: String = id[1..4].iter().map(|&b| char::from(b)).collect();
    format!("E{flag}{:02X}{number:08}", id[4])
}

/// The gateway's own COSEM logical device, such as `etst0000000001.sm`.
pub fn logical_device(id: &[u8; 9]) -> String {
    format!("{}.sm", identification(id).to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identification_names_the_logical_device() {
        assert_eq!(identification(&FIXTURE_RECIPIENT), "ETST0000000001");
        // The WAN-API 2.0.0 examples' gateway.
        let example = [0x0e, b'M', b'F', b'C', 0x0a, 0x00, 0xbc, 0x61, 0x4e];
        assert_eq!(logical_device(&example), "emfc0a12345678.sm");
    }

    #[test]
    fn recipients_round_trip_and_refuse_invalid_identifiers() {
        let hex = format_recipient(&FIXTURE_RECIPIENT);
        assert_eq!(hex, "0e5453540000000001");
        assert_eq!(parse_recipient(&hex).unwrap(), FIXTURE_RECIPIENT);
        for bad in [
            "0e545354000000000",
            "0f5453540000000001",
            "0e7453540000000001",
            "zz5453540000000001",
        ] {
            assert!(parse_recipient(bad).is_err(), "{bad}");
        }
    }
}
