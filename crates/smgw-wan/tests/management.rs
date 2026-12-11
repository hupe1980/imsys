//! The administrator's reads against a gateway that answers from its own state.
#![cfg(feature = "transport")]
use smgw_wan::{
    FIXTURE_RECIPIENT,
    device_info::DeviceInfo,
    encode, logical_device,
    management::{GatewayState, read_log, read_state},
    state::*,
    transport::{Answer, Incoming, read_order, write_answer, write_object},
    trigger::Refusal,
};
use tokio::io::{DuplexStream, duplex};

fn state() -> GatewayState {
    let address = WmbusAddress {
        manufacturer: 0x15a8, // EMH
        identification: 12_345_678,
        version: 1,
        device_type: 2,
    };
    GatewayState {
        device: DeviceInfo {
            manufacturer: "TST".into(),
            firmware: "sim <0.9> & more".into(),
        },
        time_sync: TimeSync {
            valid: true,
            current_time: "2026-12-11T08:00:00Z".into(),
            last_sync: Some("2026-12-11T07:59:00Z".into()),
            deviation_ok: Some(true),
            deviation: Some(-12),
            round_trip: Some(1890),
        },
        security_module: SecurityModule {
            root_certificates: vec![11],
            gwa_keys: vec![13, 14],
            external_auth: Some(true),
        },
        firmware_update: FirmwareUpdate {
            status: "idle".into(),
            uri: None,
        },
        meters: Meters {
            visible: vec![IdentifiedMeter {
                captured: "2026-12-11T07:58:00Z".into(),
                peer: address,
                meter: address,
                status: 0,
                accessibility: 0,
                rssi: -71,
                com_status: 0,
            }],
            install_mode: Some(false),
        },
    }
}

fn entry(record: u64) -> LogEntry {
    LogEntry {
        timestamp: "2026-12-11T07:00:00Z".into(),
        record,
        version: 1,
        vendor: "FNN".into(),
        event: 16004,
        sub_event: 2,
        repetitions: None,
        arguments: vec!["a < b".into()],
    }
}

fn answer(state: &GatewayState, path: &str, device: &str) -> Option<Vec<u8>> {
    let object = path.rsplit('/').next()?;
    Some(match object {
        "01005e3180a0" => encode::device_info(&state.device, device),
        "01005e31803a" => encode::time_sync(&state.time_sync, device),
        "01005e3180a2" => encode::security_module(&state.security_module, device),
        "01005e3180a1" => encode::firmware_update(&state.firmware_update, device),
        "01005e3180ab" => encode::meters(&state.meters, device),
        _ => return None,
    })
}

/// Serve `state` as `device` until the administrator hangs up, refusing `refused`.
async fn serve(mut stream: DuplexStream, state: GatewayState, device: String, refused: &str) {
    while let Ok(Incoming::Read(path)) = read_order(&mut stream).await {
        let body = answer(&state, &path, &device).filter(|_| !path.ends_with(refused));
        let sent = match body {
            Some(body) => write_object(&mut stream, &body).await,
            None => {
                let refusal = Answer::Refused(Refusal::malformed());
                write_answer(&mut stream, None, &refusal).await
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

#[tokio::test]
async fn every_state_object_round_trips_on_one_stream() {
    let device = logical_device(&FIXTURE_RECIPIENT);
    let (mut gwa, gateway) = duplex(64 * 1024);
    tokio::spawn(serve(gateway, state(), device.clone(), "none"));
    let read = read_state(&mut gwa, &device).await.unwrap().unwrap();
    assert_eq!(read, state());
    assert_eq!(
        read.meters.visible[0].meter.identity().as_deref(),
        Some("EMH12345678")
    );
}

#[tokio::test]
async fn one_refused_or_foreign_object_refuses_the_whole_state() {
    let device = logical_device(&FIXTURE_RECIPIENT);
    let (mut gwa, gateway) = duplex(64 * 1024);
    tokio::spawn(serve(gateway, state(), device.clone(), "01005e3180ab"));
    assert!(read_state(&mut gwa, &device).await.unwrap().is_err());

    let (mut gwa, gateway) = duplex(64 * 1024);
    tokio::spawn(serve(gateway, state(), "etst0000000002.sm".into(), "none"));
    let error = read_state(&mut gwa, &device).await.unwrap_err();
    assert_eq!(error.to_string(), "device-mismatch");
}

#[tokio::test]
async fn an_oversized_answer_is_refused_before_it_is_read() {
    let device = logical_device(&FIXTURE_RECIPIENT);
    let (mut gwa, mut gateway) = duplex(1024);
    tokio::spawn(async move {
        let _ = read_order(&mut gateway).await;
        let _ = write_object(&mut gateway, &vec![b' '; 5 * 1024 * 1024]).await;
    });
    let error = read_log(&mut gwa, Object::SystemLog, &device, 1)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("content length"), "{error}");
}

#[tokio::test]
async fn a_log_page_starts_at_its_index_and_moves_forward() {
    let device = logical_device(&FIXTURE_RECIPIENT);
    for (records, accepted) in [
        (vec![7, 8, 12], true),
        (vec![6, 7], false),
        (vec![7, 7], false),
    ] {
        let (mut gwa, mut gateway) = duplex(64 * 1024);
        let served = device.clone();
        let page = Log {
            entries: records.into_iter().map(entry).collect(),
            signed: false,
        };
        let expected = page.clone();
        tokio::spawn(async move {
            let Ok(Incoming::Read(path)) = read_order(&mut gateway).await else {
                panic!("expected a read")
            };
            assert!(path.ends_with("&q.fromidx=7"), "{path}");
            let body = encode::log(&page, Object::SystemLog, &served).unwrap();
            write_object(&mut gateway, &body).await.unwrap();
        });
        let read = read_log(&mut gwa, Object::SystemLog, &device, 7).await;
        assert_eq!(read.is_ok(), accepted);
        if let Ok(page) = read {
            assert_eq!(page.unwrap(), expected);
        }
    }
}
