extern crate std;

use super::{AttributeReader, protocol};
use core::{fmt, num::NonZeroUsize};
use protocol::{
    axdr::Data,
    client::{Client, ClientError, Transport},
    security::CryptoProvider,
    xdlms::{AttributeDescriptor, SelectiveAccess},
};
use std::io;

/// Failure of one blocking attribute read.
#[derive(Debug)]
pub enum BlockingReadError {
    /// The complete GET exchange exceeded its incoming APDU byte budget.
    /// Establish a fresh association before retrying.
    ResponseBudgetExceeded { limit: usize },
    /// An earlier exchange interrupted this association.
    ReconnectRequired,
    /// The upstream client or its transport returned an error. An explicit
    /// meter refusal or exception leaves the association usable.
    Client(ClientError),
}

impl BlockingReadError {
    /// Whether to discard this association before issuing another request.
    pub fn requires_reconnect(&self) -> bool {
        !matches!(
            self,
            Self::Client(
                ClientError::Refused(_)
                    | ClientError::Exception(_)
                    | ClientError::ResponseTooLarge {
                        reconnect_required: false,
                        ..
                    }
            )
        )
    }
}

impl fmt::Display for BlockingReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ResponseBudgetExceeded { limit } => {
                write!(
                    f,
                    "DLMS GET exceeded the {limit}-byte response budget; reconnect"
                )
            }
            Self::ReconnectRequired => f.write_str("establish a fresh DLMS association"),
            Self::Client(error) => error.fmt(f),
        }
    }
}

impl core::error::Error for BlockingReadError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Exchange {
    Idle,
    Reading { remaining: usize },
    Exceeded,
    Unusable,
}

/// A blocking DLMS transport with a cumulative receive budget for each
/// [`BlockingReader`] GET. Wrap the transport before calling [`Client::connect`].
///
/// Charge each received APDU, including its headers and block-transfer exchanges.
/// Only APDUs within the budget reach the upstream client. The transport can read
/// one further APDU into the driver's frame buffer to determine its length.
/// Association setup and ordinary release take place outside the GET budget.
/// Configure deadlines and lower-layer framing limits on the underlying transport.
pub struct BudgetedTransport<T> {
    inner: T,
    limit: NonZeroUsize,
    exchange: Exchange,
}

impl<T> BudgetedTransport<T> {
    /// Set the maximum number of incoming APDU bytes per attribute GET.
    pub fn new(inner: T, max_response_bytes: NonZeroUsize) -> Self {
        Self {
            inner,
            limit: max_response_bytes,
            exchange: Exchange::Idle,
        }
    }

    /// Recover the underlying transport, for example after a successful release.
    pub fn into_inner(self) -> T {
        self.inner
    }

    fn begin_get(&mut self) -> Result<(), BlockingReadError> {
        if !matches!(self.exchange, Exchange::Idle) {
            self.exchange = Exchange::Unusable;
            return Err(BlockingReadError::ReconnectRequired);
        }
        self.exchange = Exchange::Reading {
            remaining: self.limit.get(),
        };
        Ok(())
    }

    fn finish_get<V>(&mut self, result: Result<V, ClientError>) -> Result<V, BlockingReadError> {
        if matches!(self.exchange, Exchange::Exceeded) {
            self.exchange = Exchange::Unusable;
            return Err(BlockingReadError::ResponseBudgetExceeded {
                limit: self.limit.get(),
            });
        }
        // A complete value or explicit refusal ends the exchange. Other errors can
        // leave a block or its acknowledgement outstanding on the association.
        let result = result.map_err(BlockingReadError::Client);
        self.exchange = if result
            .as_ref()
            .is_err_and(BlockingReadError::requires_reconnect)
        {
            Exchange::Unusable
        } else {
            Exchange::Idle
        };
        result
    }

    fn exceed(&mut self) -> io::Error {
        self.exchange = Exchange::Exceeded;
        io::Error::other("DLMS GET response budget exceeded")
    }

    fn start_io(&mut self) -> io::Result<Exchange> {
        match self.exchange {
            Exchange::Reading { remaining: 0 } | Exchange::Exceeded => Err(self.exceed()),
            Exchange::Unusable => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "establish a fresh DLMS association",
            )),
            // Restore the exchange only after a successful I/O call. A transport
            // error or unwinding panic leaves the association unusable.
            _ => Ok(core::mem::replace(&mut self.exchange, Exchange::Unusable)),
        }
    }
}

impl<T: Transport> Transport for BudgetedTransport<T> {
    fn send(&mut self, apdu: &[u8]) -> io::Result<()> {
        let exchange = self.start_io()?;
        self.inner.send(apdu)?;
        self.exchange = exchange;
        Ok(())
    }

    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let exchange = self.start_io()?;
        let len = self.inner.recv(buf)?;
        if len == 0 || len > buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid DLMS transport response length",
            ));
        }
        self.exchange = match exchange {
            Exchange::Reading { remaining } => Exchange::Reading {
                remaining: remaining.checked_sub(len).ok_or_else(|| self.exceed())?,
            },
            other => other,
        };
        Ok(len)
    }

    fn close(&mut self) -> io::Result<()> {
        self.exchange = Exchange::Unusable;
        self.inner.close()
    }
}

/// Read attributes through an established client over [`BudgetedTransport`].
/// The host authenticates the meter and sets transport deadlines. Scratch must
/// fit the complete encoded A-XDR value, which the result borrows directly.
/// On a capacity error use [`BlockingReadError::requires_reconnect`] before retrying.
///
/// ```
/// use core::num::NonZeroUsize;
/// use smgw_lmn::dlms::{self, BlockingReadError, BlockingReader, BudgetedTransport, ClockRange, Counts, ReadError, Source};
/// use smgw_core::taf15;
/// use dlms::protocol::{client::{Client, ClientConfig, ClientError, Transport}, security::CryptoProvider};
///
/// fn connect<T: Transport, P: CryptoProvider>(
///     transport: T, config: ClientConfig, provider: P, wire_budget: NonZeroUsize,
/// ) -> Result<Client<BudgetedTransport<T>, P>, ClientError> {
///     Client::connect(BudgetedTransport::new(transport, wire_budget), config, provider)
/// }
///
/// fn backfill<T: Transport, P: CryptoProvider, const FRAME: usize, const SLOTS: usize>(
///     client: &mut Client<BudgetedTransport<T>, P, FRAME>,
///     authenticated_meter_id: &str,
///     source: &Source<'_>,
///     destination: &mut taf15::Profile<'_, SLOTS>,
///     range: ClockRange,
///     scratch: &mut [u8],
/// ) -> Result<Counts, ReadError<BlockingReadError>> {
///     let mut reader = BlockingReader::new(authenticated_meter_id, client, scratch);
///     dlms::read_profile(&mut reader, source, range, destination)
/// }
/// ```
pub struct BlockingReader<'a, T, P, const N: usize = 1024> {
    meter_id: &'a str,
    client: &'a mut Client<BudgetedTransport<T>, P, N>,
    scratch: &'a mut [u8],
}

impl<'a, T, P, const N: usize> BlockingReader<'a, T, P, N> {
    /// Bind the identity established by the host to its associated client.
    pub fn new(
        meter_id: &'a str,
        client: &'a mut Client<BudgetedTransport<T>, P, N>,
        scratch: &'a mut [u8],
    ) -> Self {
        Self {
            meter_id,
            client,
            scratch,
        }
    }
}

impl<T: Transport, P: CryptoProvider, const N: usize> AttributeReader
    for BlockingReader<'_, T, P, N>
{
    type Error = BlockingReadError;

    fn meter_id(&self) -> &str {
        self.meter_id
    }

    fn get(
        &mut self,
        attribute: AttributeDescriptor,
        selection: Option<SelectiveAccess<'_>>,
    ) -> Result<Data<'_>, BlockingReadError> {
        self.client.transport_mut().begin_get()?;
        let response = self.client.get_into(attribute, selection, self.scratch);
        self.client.transport_mut().finish_get(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Link {
        reported: usize,
        sends: usize,
        recvs: usize,
        closed: bool,
    }

    impl Transport for Link {
        fn send(&mut self, _: &[u8]) -> io::Result<()> {
            self.sends += 1;
            Ok(())
        }

        fn recv(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.recvs += 1;
            Ok(self.reported)
        }

        fn close(&mut self) -> io::Result<()> {
            self.closed = true;
            Ok(())
        }
    }

    fn transport(reported: usize) -> BudgetedTransport<Link> {
        let inner = Link {
            reported,
            sends: 0,
            recvs: 0,
            closed: false,
        };
        BudgetedTransport::new(inner, NonZeroUsize::new(4).unwrap())
    }

    #[test]
    fn exhausted_credit_stops_the_next_block_request_before_send() {
        let mut link = transport(4);
        link.begin_get().unwrap();
        link.send(&[1]).unwrap();
        assert_eq!(link.recv(&mut [0; 8]).unwrap(), 4);
        let error = link.send(&[2]).unwrap_err();
        assert!(matches!(
            link.finish_get::<()>(Err(error.into())),
            Err(BlockingReadError::ResponseBudgetExceeded { limit: 4 })
        ));
        assert!(matches!(
            link.begin_get(),
            Err(BlockingReadError::ReconnectRequired)
        ));
        assert!(link.recv(&mut [0; 8]).is_err());
        assert!(link.send(&[1]).is_err());
        assert_eq!((link.inner.sends, link.inner.recvs), (1, 1));
        link.close().unwrap();
        assert!(link.into_inner().closed);
    }

    #[test]
    fn invalid_lengths_interrupt_the_association() {
        for reported in [0, 5] {
            let mut link = transport(reported);
            link.begin_get().unwrap();
            let error = link.recv(&mut [0; 4]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(matches!(
                link.finish_get::<()>(Err(error.into())),
                Err(BlockingReadError::Client(ClientError::Io(_)))
            ));
            assert!(matches!(
                link.begin_get(),
                Err(BlockingReadError::ReconnectRequired)
            ));
            assert!(link.send(&[1]).is_err());
            assert_eq!((link.inner.sends, link.inner.recvs), (0, 1));
        }
    }
}
