//! In-process APDU link for the shared read-only meter fixture.
pub(super) use smgw_lmn::simulator::{History, ID};
use smgw_lmn::{
    dlms::{
        BudgetedTransport,
        protocol::{
            client::{Client, ClientConfig, ClientError, Transport},
            security::RustCryptoProvider,
            server::{Server, ServerConfig, ServerState},
            xdlms::Conformance,
        },
    },
    simulator::Meter,
};
use std::{cell::RefCell, io, num::NonZeroUsize};

/// Each request enters the real meter server and queues one response APDU.
pub(super) struct Link<'a> {
    server: Server<Meter<'a>, RustCryptoProvider>,
    reply: [u8; 1024],
    pending: usize,
}

pub(super) fn connect(
    history: &RefCell<smgw_lmn::simulator::VirtualMeter>,
    bytes_per_get: NonZeroUsize,
) -> Result<Client<BudgetedTransport<Link<'_>>, RustCryptoProvider>, ClientError> {
    connect_with_conformance(
        history,
        bytes_per_get,
        Conformance::CLIENT_DEFAULT - Conformance::GENERAL_BLOCK_TRANSFER,
    )
}

fn connect_with_conformance(
    history: &RefCell<smgw_lmn::simulator::VirtualMeter>,
    bytes_per_get: NonZeroUsize,
    conformance: Conformance,
) -> Result<Client<BudgetedTransport<Link<'_>>, RustCryptoProvider>, ClientError> {
    let link = Link {
        server: Server::new(
            ServerConfig::default(),
            Meter::new(history),
            RustCryptoProvider::default(),
        ),
        reply: [0; 1024],
        pending: 0,
    };
    // Negotiate a small PDU so ordinary fixture values use the selected block mechanism.
    let config = ClientConfig {
        max_pdu_size: 64,
        conformance,
        ..ClientConfig::default()
    };
    let link = BudgetedTransport::new(link, bytes_per_get);
    let client = Client::connect(link, config, RustCryptoProvider::default())?;
    Ok(client.with_response_capacity(1024))
}

impl Transport for Link<'_> {
    fn send(&mut self, apdu: &[u8]) -> io::Result<()> {
        if self.pending != 0 {
            return Err(io::Error::other("an unread meter response is pending"));
        }
        self.pending = self
            .server
            .handle(apdu, &mut self.reply)
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending == 0 {
            // A streaming GBT window can supply the next block without a new request.
            self.pending = self
                .server
                .poll_block(&mut self.reply)
                .map_err(io::Error::other)?
                .ok_or_else(|| io::Error::other("no meter response is pending"))?;
        }
        let out = buf
            .get_mut(..self.pending)
            .ok_or(io::Error::other("response exceeds client buffer"))?;
        out.copy_from_slice(&self.reply[..self.pending]);
        Ok(std::mem::take(&mut self.pending))
    }

    fn close(&mut self) -> io::Result<()> {
        if self.pending == 0 && self.server.state() == ServerState::Closed {
            Ok(())
        } else {
            Err(io::Error::other("meter did not confirm release"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BYTES_PER_GET, SOURCE};
    use smgw_core::taf15::{Period, Profile};
    use smgw_lmn::dlms::protocol::{cosem::EntryDescriptor, xdlms::AttributeDescriptor};
    use smgw_lmn::dlms::{
        AttributeReader, BlockingReadError, BlockingReader, Counts, ReadError, read_profile,
    };
    use smgw_lmn::dlms::{
        ClockRange,
        protocol::{axdr::Data, xdlms::DataAccessResult},
    };
    use smgw_lmn::simulator::PROFILE;

    #[test]
    fn empty_slot_and_small_scratch_allow_retry_on_the_same_association()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = RefCell::new(History::Gap.meter());
        let mut client = connect(&fixture, BYTES_PER_GET)?;
        let mut destination = Profile::<3>::new("history", SOURCE.channel, Period::QuarterHour, 0)?;
        let slot = ClockRange::from_unix(900, 900)?;
        let period = AttributeDescriptor::new(7, PROFILE, 4);
        let error = BlockingReader::new(ID, &mut client, &mut [0; 1])
            .get(period, None)
            .unwrap_err();
        assert!(!error.requires_reconnect());
        assert!(matches!(
            error,
            BlockingReadError::Client(ClientError::ResponseTooLarge {
                limit: 1,
                reconnect_required: false,
            })
        ));
        let mut scratch = [0; 1024];
        let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);
        assert_eq!(
            read_profile(&mut reader, &SOURCE, slot, &mut destination)?,
            Counts {
                inserted: 0,
                duplicates: 0
            }
        );
        assert_eq!(destination.missing().count(), 3);
        fixture.replace(History::Filled.meter());
        assert_eq!(
            read_profile(&mut reader, &SOURCE, slot, &mut destination)?,
            Counts {
                inserted: 1,
                duplicates: 0
            }
        );
        assert_eq!(destination.records().next().unwrap().reference_utc, 900);
        client.release()?;
        Ok(())
    }

    #[test]
    fn segmented_reads_enforce_client_and_caller_value_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        // Three meter rows occupy 113 A-XDR bytes, before the block envelopes.
        let fixture = RefCell::new(History::Filled.meter());
        let full = ClockRange::from_unix(0, 1800)?;
        for conformance in [
            Conformance::CLIENT_DEFAULT - Conformance::GENERAL_BLOCK_TRANSFER,
            Conformance::CLIENT_DEFAULT,
        ] {
            for (client_limit, slice_len) in [(112, 113), (113, 112)] {
                let mut client = connect_with_conformance(&fixture, BYTES_PER_GET, conformance)?
                    .with_response_capacity(client_limit);
                let mut scratch = [0; 113];
                let mut profile =
                    Profile::<3>::new("history", SOURCE.channel, Period::QuarterHour, 0)?;
                let mut reader = BlockingReader::new(ID, &mut client, &mut scratch[..slice_len]);
                assert!(matches!(
                    read_profile(&mut reader, &SOURCE, full, &mut profile),
                    Err(ReadError::Reader(BlockingReadError::Client(
                        ClientError::ResponseTooLarge {
                            limit: 112,
                            reconnect_required: false,
                        }
                    )))
                ));
                assert!(profile.missing().eq([0, 900, 1800]));
                let mut client = client.with_response_capacity(113);
                let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);
                assert_eq!(
                    read_profile(&mut reader, &SOURCE, full, &mut profile)?.inserted,
                    3
                );
                client.release()?;
            }
        }
        Ok(())
    }

    #[test]
    fn value_overflow_in_an_unfinished_service_block_retires_the_association()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = RefCell::new(History::Filled.meter());
        let mut client = connect(&fixture, BYTES_PER_GET)?;
        let captures = AttributeDescriptor::new(7, PROFILE, 3);
        let error = BlockingReader::new(ID, &mut client, &mut [0; 1])
            .get(captures, None)
            .unwrap_err();
        assert!(error.requires_reconnect());
        assert!(matches!(
            error,
            BlockingReadError::Client(ClientError::ResponseTooLarge {
                limit: 1,
                reconnect_required: true,
            })
        ));
        let mut scratch = [0; 113];
        assert!(matches!(
            BlockingReader::new(ID, &mut client, &mut scratch).get(captures, None),
            Err(BlockingReadError::ReconnectRequired)
        ));
        Ok(())
    }

    #[test]
    fn segmented_profile_obeys_total_budget_and_recovers_after_reconnect()
    -> Result<(), Box<dyn std::error::Error>> {
        // The same 113-byte value travels in three blocks. Each service GET header
        // takes 10 bytes. GBT wraps a four-byte GET header and adds 7 bytes per block.
        for (conformance, response_bytes) in [
            (
                Conformance::CLIENT_DEFAULT - Conformance::GENERAL_BLOCK_TRANSFER,
                143,
            ),
            (Conformance::CLIENT_DEFAULT, 138),
        ] {
            check_segmented_response(conformance, response_bytes)?;
        }
        Ok(())
    }

    fn check_segmented_response(
        conformance: Conformance,
        response_bytes: usize,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture = RefCell::new(History::Filled.meter());
        let mut client = connect_with_conformance(
            &fixture,
            NonZeroUsize::new(response_bytes - 1).unwrap(),
            conformance,
        )?;
        let mut scratch = [0; 1024];
        let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);
        let mut destination = Profile::<3>::new("history", SOURCE.channel, Period::QuarterHour, 0)?;
        let first = ClockRange::from_unix(0, 0)?;
        let full = ClockRange::from_unix(0, 1800)?;

        assert_eq!(
            read_profile(&mut reader, &SOURCE, first, &mut destination)?.inserted,
            1
        );
        let original = *destination.records().next().unwrap();
        assert!(matches!(
            read_profile(&mut reader, &SOURCE, full, &mut destination),
            Err(ReadError::Reader(
                BlockingReadError::ResponseBudgetExceeded { limit }
            )) if limit == response_bytes - 1
        ));
        assert!(destination.records().copied().eq([original]));
        assert!(destination.missing().eq([900, 1800]));
        let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);
        assert!(matches!(
            read_profile(&mut reader, &SOURCE, first, &mut destination),
            Err(ReadError::Reader(BlockingReadError::ReconnectRequired))
        ));
        assert!(client.release().is_err());

        let mut client = connect_with_conformance(
            &fixture,
            NonZeroUsize::new(response_bytes).unwrap(),
            conformance,
        )?;
        let mut reader = BlockingReader::new(ID, &mut client, &mut scratch);
        assert_eq!(
            read_profile(&mut reader, &SOURCE, full, &mut destination)?,
            Counts {
                inserted: 2,
                duplicates: 1
            }
        );
        assert!(destination.missing().next().is_none());
        assert_eq!(destination.records().next(), Some(&original));
        client.release()?;
        Ok(())
    }

    #[test]
    fn meter_denies_unbounded_reads_unsupported_selectors_and_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        let history = RefCell::new(History::Gap.meter());
        let mut client = connect(&history, BYTES_PER_GET)?;
        let buffer = AttributeDescriptor::new(7, PROFILE, 2);
        let mut result = [0; 256];
        let mut reader = BlockingReader::new(ID, &mut client, &mut result);
        assert!(matches!(
            reader.get(buffer, None),
            Err(BlockingReadError::Client(ClientError::Refused(
                DataAccessResult::ScopeOfAccessViolated
            )))
        ));
        let mut scratch = [0; 32];
        let entries = EntryDescriptor::entries(1, 3).to_selective_access(&mut scratch)?;
        assert!(matches!(
            reader.get(buffer, Some(entries)),
            Err(BlockingReadError::Client(ClientError::Refused(
                DataAccessResult::ScopeOfAccessViolated
            )))
        ));
        let period = AttributeDescriptor::new(7, PROFILE, 4);
        assert_eq!(reader.get(period, None)?, Data::DoubleLongUnsigned(900));
        assert!(matches!(
            client.set(
                AttributeDescriptor::new(7, PROFILE, 4),
                &Data::DoubleLongUnsigned(1)
            ),
            Err(ClientError::Refused(DataAccessResult::ReadWriteDenied))
        ));
        client.release()?;
        Ok(())
    }
}
