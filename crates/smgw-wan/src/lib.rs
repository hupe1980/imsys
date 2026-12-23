#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

pub mod control;
pub mod device_info;
#[cfg(feature = "cms")]
pub mod emt;
pub mod encode;
pub mod export;
#[cfg(feature = "transport")]
pub mod gwa;
#[cfg(feature = "transport")]
pub mod management;
mod recipient;
pub mod state;
#[cfg(feature = "transport")]
pub mod transport;
pub mod trigger;
mod window;

pub use recipient::{
    FIXTURE_RECIPIENT, format_recipient, identification, logical_device, parse_recipient,
};
pub use smgw_core::taf15::Record;
pub use window::ProfileWindow;

/// Largest sealed delivery (CMS EnvelopedData) carried by INFO-REPORT.
pub const MAX_SEALED: usize = 16 * 1024;

pub(crate) fn invalid(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}
