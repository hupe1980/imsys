use super::{
    History, ID, Meter, Protocol, SOURCE, VirtualMeter, new_profile, read_meter, serve_meter,
    sml::{self, MAX_FRAME},
    std,
    tcp::{CLIENT_SAP, Link, MAX_APDU, METER_SAP, SESSION_LIMIT, Timed},
};
use crate::dlms::{
    Counts,
    protocol::{
        security::RustCryptoProvider,
        server::{Server, ServerConfig, ServerState},
    },
};
use core::cell::RefCell;
use smgw_core::taf15::Profile;
use std::{io, net::TcpListener, thread, time::Instant};
#[test]
fn missing_release_confirmation_discards_completed_reads() -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let peer = thread::spawn(move || -> io::Result<()> {
        let mut link = Link::new(
            listener.accept()?.0,
            Instant::now() + SESSION_LIMIT,
            METER_SAP,
            CLIENT_SAP,
        )?;
        let history = RefCell::new(History::Filled.meter());
        let mut server = Server::<_, RustCryptoProvider>::new(
            ServerConfig::default(),
            Meter::new(&history),
            RustCryptoProvider::default(),
        );
        let mut request = [0; MAX_APDU];
        let mut reply = [0; MAX_APDU];
        loop {
            let n = link.recv_apdu(&mut request)?;
            let n = server
                .handle(&request[..n], &mut reply)
                .map_err(io::Error::other)?;
            if server.state() == ServerState::Closed {
                return Ok(()); // Close after receiving RLRQ, before sending RLRE.
            }
            link.send_apdu(&reply[..n])?;
        }
    });
    let mut profile = new_profile(0).unwrap();
    assert_eq!(
        read_meter(address, Protocol::Dlms, &mut profile)
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert!(profile.missing().eq([0, 900, 1800]));
    peer.join().unwrap()
}

const BOTH: [Protocol; 2] = [Protocol::Dlms, Protocol::Sml];

#[test]
fn reads_a_later_window_across_midnight() -> io::Result<()> {
    for protocol in BOTH {
        later_window_across_midnight(protocol)?;
    }
    Ok(())
}

fn later_window_across_midnight(protocol: Protocol) -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let first = 86_400 - 900;
    let mut meter = VirtualMeter::new(ID, first, 40).unwrap();
    meter.advance(first + 900, 12).unwrap();
    meter.advance(first + 1800, 8).unwrap();
    let peer = thread::spawn(move || serve_meter(listener.accept()?.0, protocol, meter, |_| {}));
    let mut profile = Profile::new(
        "midnight",
        SOURCE.channel,
        smgw_core::taf15::Period::QuarterHour,
        first,
    )
    .unwrap();
    assert_eq!(read_meter(address, protocol, &mut profile)?.inserted, 3);
    assert!(
        profile
            .records()
            .map(|r| (r.reference_utc, r.coefficient))
            .eq([(first, 40), (86_400, 52), (87_300, 60)])
    );
    peer.join().unwrap()
}

#[test]
fn reconnect_merges_the_missing_slot_and_preserves_committed_rows() -> io::Result<()> {
    for protocol in BOTH {
        reconnect_merges(protocol)?;
    }
    Ok(())
}

fn reconnect_merges(protocol: Protocol) -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let peer = thread::spawn(move || -> io::Result<()> {
        for history in [History::Gap, History::Filled, History::Revised] {
            serve_meter(listener.accept()?.0, protocol, history.meter(), |_| {})?;
        }
        Ok(())
    });
    let mut profile = new_profile(0).unwrap();
    assert_eq!(
        read_meter(address, protocol, &mut profile)?,
        Counts {
            inserted: 2,
            duplicates: 0
        }
    );
    assert!(profile.missing().eq([900]));
    assert_eq!(
        read_meter(address, protocol, &mut profile)?,
        Counts {
            inserted: 1,
            duplicates: 2
        }
    );
    let expected = profile.records().copied().collect::<std::vec::Vec<_>>();
    assert!(read_meter(address, protocol, &mut profile).is_err());
    assert!(profile.records().copied().eq(expected));
    peer.join().unwrap()
}

/// Run `meter` as the peer of one SML read and return the error the gateway saw.
fn sml_read_against(
    meter: impl FnOnce(Timed) -> io::Result<()> + Send + 'static,
) -> io::Result<io::Error> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let peer = thread::spawn(move || -> io::Result<()> {
        let stream = Timed::new(listener.accept()?.0, Instant::now() + SESSION_LIMIT)?;
        meter(stream)
    });
    let mut profile = new_profile(0).unwrap();
    let error = read_meter(address, Protocol::Sml, &mut profile).unwrap_err();
    assert!(profile.missing().eq([0, 900, 1800]));
    let _ = peer.join().unwrap();
    Ok(error)
}

// 032-lmn-sml-mbus/SR-005
#[test]
fn an_oversized_sml_answer_is_refused_before_it_is_buffered() -> io::Result<()> {
    let error = sml_read_against(|mut meter| {
        let mut request = [0; MAX_FRAME];
        sml::receive(&mut meter, &mut request)?;
        // A start sequence followed by more than one frame's worth of payload.
        use std::io::Write;
        meter.write_all(&[0x1b, 0x1b, 0x1b, 0x1b, 0x01, 0x01, 0x01, 0x01])?;
        meter.write_all(&[0x42; 2 * MAX_FRAME])
    })?;
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    Ok(())
}

// 032-lmn-sml-mbus/SR-005
#[test]
fn a_silent_sml_meter_ends_at_the_session_deadline() -> io::Result<()> {
    let started = Instant::now();
    let error = sml_read_against(|mut meter| {
        let mut request = [0; MAX_FRAME];
        sml::receive(&mut meter, &mut request)?;
        std::thread::sleep(SESSION_LIMIT + std::time::Duration::from_millis(200));
        Ok(())
    })?;
    assert!(matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ));
    assert!(started.elapsed() < SESSION_LIMIT + std::time::Duration::from_secs(1));
    Ok(())
}

#[test]
fn an_sml_meter_refuses_another_server_id_and_the_gateway_keeps_its_history() -> io::Result<()> {
    use crate::sml::protocol::{
        Body, GetProfileRequest, NameList, OpenRequest, ServerId, messages,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let peer = thread::spawn(move || {
        serve_meter(
            listener.accept()?.0,
            Protocol::Sml,
            History::Filled.meter(),
            |_| panic!("a refused request must not read the profile"),
        )
    });
    let mut gateway = Timed::new(
        std::net::TcpStream::connect(address)?,
        Instant::now() + SESSION_LIMIT,
    )?;
    let other = Some(ServerId::new(b"\x0a\x01IMS\x00\x00\x00\x00\x02"));
    let request = [
        Body::OpenRequest(OpenRequest {
            codepage: None,
            client_id: b"test",
            req_file_id: b"t",
            server_id: other,
            username: None,
            password: None,
            sml_version: None,
        }),
        Body::GetProfilePackRequest(GetProfileRequest {
            server_id: other,
            username: None,
            password: None,
            with_rawdata: None,
            begin_time: Some(sml::timestamp(0)?),
            end_time: Some(sml::timestamp(1800)?),
            tree_path: NameList::from_slice(&sml::PROFILE_PATH),
            objects: None,
            details: None,
        }),
        sml::CLOSE_REQUEST,
    ];
    sml::send(&mut gateway, b"t", &request)?;
    let mut answer = [0; MAX_FRAME];
    let n = sml::receive(&mut gateway, &mut answer)?;
    let refused = messages(&answer[..n]).any(|m| {
        matches!(m.map(|m| m.body), Ok(Body::Attention(a)) if a.number == sml::meter::UNKNOWN_OBJECT)
    });
    assert!(refused);
    peer.join().unwrap()
}

#[test]
fn protocols_parse_from_their_command_line_names() {
    for protocol in BOTH {
        assert_eq!(protocol.as_str().parse(), Ok(protocol));
    }
    assert_eq!(std::format!("{}", Protocol::Sml), "SML");
    assert!("DLMS".parse::<Protocol>().is_err());
}
