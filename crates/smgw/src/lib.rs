#![cfg_attr(not(any(feature = "wakeup-store", feature = "management")), no_std)]
#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

#[cfg(feature = "wakeup-verify")]
extern crate alloc;

pub use smgw_core::{taf1, taf2, taf6, taf7, taf8, taf9, taf10, taf14, taf15};

#[cfg(feature = "cls")]
pub use smgw_cls as cls;
#[cfg(feature = "lmn")]
pub use smgw_lmn as lmn;

#[cfg(feature = "management")]
pub mod management;

/// Decode a wake-up datagram and optionally authenticate it on the host.
pub mod wakeup {
    pub use smgw_core::wakeup::*;

    #[cfg(feature = "wakeup-verify")]
    pub mod verify;
}
