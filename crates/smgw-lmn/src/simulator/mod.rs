//! Loopback meter and gateway roles for the commissioned simulation channel, over
//! DLMS/COSEM or SML.
extern crate std;

use crate::dlms::protocol::{cosem::CaptureObject, obis::Obis};
use core::{fmt, str::FromStr};

mod sml;
mod tcp;

#[cfg(feature = "loopback-client")]
mod gateway;
#[cfg(feature = "loopback-client")]
pub use gateway::{SOURCE, new_profile, read_meter};
pub use sml::SERVER_ID;
#[cfg(feature = "loopback-client")]
pub use sml::gateway::SML_SOURCE;
#[cfg(feature = "loopback-meter")]
mod meter;
#[cfg(feature = "loopback-meter")]
pub use meter::{History, Meter, VirtualMeter, serve_meter};

/// Commissioned simulator meter identifier.
pub const ID: &str = "fixture-meter";
/// Profile Generic logical name for the three-slot fixture.
pub const PROFILE: Obis = Obis::new(1, 0, 99, 1, 0, 255);
const ENERGY: Obis = Obis::new(1, 0, 1, 8, 0, 255);
const STATUS: CaptureObject = CaptureObject::new(1, Obis::new(0, 0, 96, 10, 1, 255), 2, 0);
const MEASURED: CaptureObject = CaptureObject::new(1, Obis::new(0, 0, 96, 7, 1, 255), 2, 0);

/// The protocol on the simulated meter link. Both sides must be commissioned alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protocol {
    /// DLMS/COSEM over the IEC 62056-47 wrapper: a selective-access profile read.
    #[default]
    Dlms,
    /// SML transport frames: one `GetProfilePack` request and answer.
    Sml,
}

impl Protocol {
    /// The command-line spelling: `dlms` or `sml`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dlms => "dlms",
            Self::Sml => "sml",
        }
    }

    /// The protocol's display name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dlms => "DLMS/COSEM",
            Self::Sml => "SML",
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Protocol {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "dlms" => Ok(Self::Dlms),
            "sml" => Ok(Self::Sml),
            _ => Err("expected dlms or sml"),
        }
    }
}

#[cfg(all(test, feature = "loopback-client", feature = "loopback-meter"))]
mod tests;
