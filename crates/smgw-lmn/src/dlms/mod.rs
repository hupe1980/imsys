//! Read a clock-selected COSEM Profile Generic buffer into a bounded TAF 15 history.
//!
//! The host commissions one source and supplies a reader for the authenticated meter.
//! The importer checks the capture definitions, period and register metadata on both
//! sides of the buffer read. An error discards every new slot from that read.
//! For transport and association setup, see the [upstream client](https://docs.rs/dlms-cosem-kit/0.3.0/dlms_cosem_kit/client/).

pub(crate) mod clock;
pub use clock::{ClockError, ClockRange};
/// Upstream DLMS/COSEM protocol types.
pub use dlms_cosem_kit as protocol;

#[cfg(feature = "acquisition")]
mod acquisition;
#[cfg(feature = "acquisition")]
mod rows;
#[cfg(feature = "acquisition")]
pub use acquisition::*;
#[cfg(feature = "acquisition")]
pub use rows::RowError;

#[cfg(feature = "blocking")]
mod blocking;
#[cfg(feature = "blocking")]
pub use blocking::{BlockingReadError, BlockingReader, BudgetedTransport};
