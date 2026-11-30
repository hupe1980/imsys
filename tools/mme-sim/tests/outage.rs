use smgw_lmn::dlms::protocol::{
    Obis,
    axdr::Data,
    client::{Client, ClientConfig, ClientError},
    security::RustCryptoProvider,
    transport::WrapperTransport,
    xdlms::AttributeDescriptor,
};
use smgw_lmn::simulator::{Protocol, new_profile, read_meter};
use std::{
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// The upstream wrapper calls shutdown after RLRE. Darwin can report ENOTCONN
// when the remote socket has already closed. The register GET completed above it.
fn close_observer(client: Client<WrapperTransport, RustCryptoProvider>) {
    match client.release() {
        Ok(_) => {}
        Err(ClientError::Io(err)) if err.kind() == std::io::ErrorKind::NotConnected => {}
        Err(err) => panic!("release observer: {err}"),
    }
}

fn start(args: &[&str]) -> (Daemon, mpsc::Receiver<String>, SocketAddr) {
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_mme-sim"))
            .args(["--listen", "127.0.0.1:0"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = daemon.0.stdout.take().unwrap();
    let (send, recv) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let addr = recv
        .recv_timeout(Duration::from_secs(6))
        .unwrap()
        .strip_prefix("LISTEN ")
        .unwrap()
        .parse()
        .unwrap();
    (daemon, recv, addr)
}

#[test]
fn disconnected_gateway_recovers_the_local_meter_history() {
    let (mut daemon, recv, addr) = start(&["--interactive"]);
    let next = || recv.recv_timeout(Duration::from_secs(6)).unwrap();
    let mut profile = new_profile(0).unwrap();
    let first = read_meter(addr, Protocol::Dlms, &mut profile).unwrap();
    assert_eq!((first.inserted, first.duplicates), (1, 0));
    assert_eq!(next(), "PROFILE-READ");
    // The gateway association has released. Only the local operator can advance.
    let mut input = daemon.0.stdin.take().unwrap();
    writeln!(input, "advance 15\nadvance 25\nusage 0 1800\nshow").unwrap();
    let rows = [
        "READING utc=0 import_dwh=12340",
        "READING utc=900 import_dwh=12355",
        "READING utc=1800 import_dwh=12380",
    ];
    assert_eq!(next(), rows[1]);
    assert_eq!(next(), rows[2]);
    assert_eq!(next(), "USAGE dwh=40");
    for row in rows {
        assert_eq!(next(), row);
    }
    assert_eq!(next(), "END");
    let backfill = read_meter(addr, Protocol::Dlms, &mut profile).unwrap();
    assert_eq!((backfill.inserted, backfill.duplicates), (2, 1));
    assert!(
        profile
            .records()
            .map(|r| (r.reference_utc, r.coefficient, r.scale))
            .eq([(0, 12_340, -1), (900, 12_355, -1), (1800, 12_380, -1)])
    );
    let replay = read_meter(addr, Protocol::Dlms, &mut profile).unwrap();
    assert_eq!((replay.inserted, replay.duplicates), (0, 3));
    assert_eq!(next(), "PROFILE-READ");
    assert_eq!(next(), "PROFILE-READ");

    // Hold an ordinary client association open while a local advance commits.
    let connect = || {
        Client::<_, RustCryptoProvider>::connect(
            WrapperTransport::connect(addr, 16, 1).unwrap(),
            ClientConfig::default(),
            RustCryptoProvider::default(),
        )
        .unwrap()
    };
    let register = AttributeDescriptor::new(3, Obis::new(1, 0, 1, 8, 0, 255), 2);
    let mut client = connect();
    writeln!(input, "advance 10").unwrap();
    drop(input);
    assert_eq!(next(), "READING utc=2700 import_dwh=12390");
    assert_eq!(
        client.get_into(register, None, &mut [0; 5]).unwrap(),
        Data::DoubleLongUnsigned(12380)
    );
    close_observer(client);
    let mut client = connect();
    assert_eq!(
        client.get_into(register, None, &mut [0; 5]).unwrap(),
        Data::DoubleLongUnsigned(12390)
    );
    close_observer(client);
}

#[test]
fn an_sml_meter_process_serves_the_same_history_over_sml() {
    let (mut daemon, recv, addr) = start(&["--protocol", "sml", "--interactive"]);
    let next = || recv.recv_timeout(Duration::from_secs(6)).unwrap();
    let mut profile = new_profile(0).unwrap();
    let first = read_meter(addr, Protocol::Sml, &mut profile).unwrap();
    assert_eq!((first.inserted, first.duplicates), (1, 0));
    assert_eq!(next(), "PROFILE-READ");
    let mut input = daemon.0.stdin.take().unwrap();
    writeln!(input, "advance 15\nadvance 25").unwrap();
    assert_eq!(next(), "READING utc=900 import_dwh=12355");
    assert_eq!(next(), "READING utc=1800 import_dwh=12380");
    let backfill = read_meter(addr, Protocol::Sml, &mut profile).unwrap();
    assert_eq!((backfill.inserted, backfill.duplicates), (2, 1));
    assert!(
        profile
            .records()
            .map(|r| (r.reference_utc, r.coefficient, r.meter_status))
            .eq([
                (0, 12_340, Some(1)),
                (900, 12_355, Some(1)),
                (1800, 12_380, Some(1))
            ])
    );
    // A DLMS client cannot open an association with an SML meter.
    assert!(read_meter(addr, Protocol::Dlms, &mut profile).is_err());
}

#[test]
fn rejects_remote_listeners_and_conflicting_seed_modes() {
    for args in [
        vec!["--listen", "0.0.0.0:0"],
        vec!["--interactive", "--history", "filled"],
        vec!["--protocol", "modbus"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mme-sim"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn two_year_display_survives_process_death_midday() {
    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("history.sqlite");
    let args = ["--state", path.to_str().unwrap()];
    let (mut daemon, output, _) = start(&args);
    let next = || output.recv_timeout(Duration::from_secs(6)).unwrap();
    let input = daemon.0.stdin.as_mut().unwrap();
    writeln!(
        input,
        "display day\nadvance 0 96\ndisplay day\nadvance 1 34991\ndisplay year"
    )
    .unwrap();
    assert_eq!(next(), "DISPLAY period=day age=1 unavailable");
    assert_eq!(next(), "READING utc=86400 import_dwh=12340");
    assert_eq!(next(), "DISPLAY period=day age=1 start=0 end=86400 dwh=0");
    assert_eq!(next(), "READING utc=31578300 import_dwh=47331");
    assert_eq!(
        next(),
        "DISPLAY period=year age=1 start=0 end=31536000 dwh=34944"
    );
    let contender = Command::new(env!("CARGO_BIN_EXE_mme-sim"))
        .args(args)
        .args(["--listen", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert!(!contender.status.success());
    assert!(contender.stdout.is_empty());
    assert!(String::from_utf8_lossy(&contender.stderr).contains("locked"));
    drop(daemon); // Kill immediately after acknowledgement, with a partial day on disk.

    let (mut daemon, output, addr) = start(&args);
    let input = daemon.0.stdin.as_mut().unwrap();
    let next = || output.recv_timeout(Duration::from_secs(6)).unwrap();
    writeln!(input,"usage 31536000 31578300\nadvance 1 34993\ndisplay year\ndisplay year 2\ndisplay month\ndisplay week\ndisplay day 730").unwrap();
    assert_eq!(next(), "USAGE dwh=47");
    assert_eq!(next(), "READING utc=63072000 import_dwh=82324");
    assert_eq!(
        next(),
        "DISPLAY period=year age=1 start=31536000 end=63072000 dwh=35040"
    );
    assert_eq!(
        next(),
        "DISPLAY period=year age=2 start=0 end=31536000 dwh=34944"
    );
    assert_eq!(
        next(),
        "DISPLAY period=month age=1 start=60480000 end=63072000 dwh=2880"
    );
    assert_eq!(
        next(),
        "DISPLAY period=week age=1 start=62467200 end=63072000 dwh=672"
    );
    assert_eq!(next(), "DISPLAY period=day age=730 start=0 end=86400 dwh=0");
    let mut observer = Client::<_, RustCryptoProvider>::connect(
        WrapperTransport::connect(addr, 16, 1).unwrap(),
        ClientConfig::default(),
        RustCryptoProvider::default(),
    )
    .unwrap();
    let register = AttributeDescriptor::new(3, Obis::new(1, 0, 1, 8, 0, 255), 2);
    assert_eq!(
        observer.get_into(register, None, &mut [0; 5]).unwrap(),
        Data::DoubleLongUnsigned(82324)
    );
    close_observer(observer);
}
