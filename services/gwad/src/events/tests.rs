use super::{
    config::{Events, Key, Sender, check_destination},
    inbound::{self, Reply},
    store::{self as outbox, AlarmFacts, GatewayFacts, OrderIdentity, Outcome, Reference, Request},
    *,
};
use crate::store::{
    Kind, State, Store,
    installation::Installation,
    limit::{self, ControlPath},
    management::Mark,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{Value, json};
use smgw_wan::{
    ProfileWindow,
    control::{Direction, Limit},
    transport::Answer,
    trigger::Refusal,
};
use std::{env, path::Path, process::Command, time::SystemTime};

const SOURCE: &str = "https://gwa.example/tenants/lab/imsys";
const KEY: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
const OTHER_KEY: &str = "whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD";
const UNKNOWN_KEY: &str = "whsec_QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB";

fn example(id: &str, fact: Fact, time: &str) -> Value {
    envelope(
        SOURCE,
        &Stored {
            seq: 1,
            id: id.into(),
            time: time.into(),
            fact,
        },
    )
    .expect("a catalogued fact builds")
}

/// The published examples come from the code that builds real events. Set
/// GWAD_WRITE_EXAMPLES=1 to regenerate them after a deliberate change.
#[test]
fn published_examples_match_the_envelope_builder() -> crate::Result<()> {
    const FIRST: i64 = 1_796_018_400; // 2026-11-30T06:00:00Z
    let identity = |order| OrderIdentity {
        order,
        gateway: "0e5453540000000001".into(),
        kind: Kind::Historic,
        client_reference: Some("morning-order-2026-11-30".into()),
        metering_point: Some("DE0001234567890123456789012345678".into()),
        first: FIRST,
        actor: Actor::user("e-1042"),
    };
    let unavailable = Refusal::meter_unavailable();
    let request = Request {
        basis: "request",
        client_reference: Some("dsar-2026-11-0173"),
        cause: Some(Cause {
            id: "0193a1b2-7c3d-7e4f-8a9b-0c1d2e3f4a5b".into(),
            correlationid: "0193a1b2-7c3d-7e4f-8a9b-0c1d2e3f4a5b".into(),
            traceparent: Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".into()),
        }),
        actor: Actor::service("esales"),
    };
    let units = ["unit-heat-pump-1".to_owned()];
    // A 4.2 kW limit of 15 minutes at 06:00, and tests of the same path.
    let limit = |order, answered: bool, refusal: Option<&str>, test| limit::Facts {
        order,
        gateway: "0e5453540000000001".into(),
        client_reference: Some(format!("steuerung-2026-11-30-{order}")),
        metering_point: "DE0001234567890123456789012345678".into(),
        refusal: refusal.map(Into::into),
        limit: limit::Order {
            request: limit::Request {
                limit: Limit::new(Direction::Consumption, Some(4200), Some(900)).unwrap(),
                test,
            },
            control_path: ControlPath::Box,
            sent: Some(Mark {
                record: 1880,
                at: FIRST,
            }),
            answered: answered.then_some(Mark {
                record: 1881,
                at: FIRST + 1,
            }),
            ends_at: answered.then_some(FIRST + 901),
            ended_at: None,
            end_reason: None,
        },
    };
    let platform = || Actor::service("mako");
    let examples = [
        example(
            "0193a1b2-0001-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::order_fact(identity(42), Outcome::Accepted)?,
            "2026-11-30T06:46:03Z",
        ),
        example(
            "0193a1b2-0002-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::order_fact(identity(43), Outcome::Failed(&unavailable))?,
            "2026-11-30T06:46:09Z",
        ),
        example(
            "0193a1b2-0003-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::order_fact(
                identity(44),
                Outcome::Superseded {
                    successor: 45,
                    reason: "Gateway certificate renewed",
                },
            )?,
            "2026-11-30T06:47:00Z",
        ),
        example(
            "0193a1b2-0004-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::erased_fact(
                "DE0001234567890123456789012345678",
                &units,
                "0e5453540000000001",
                &request,
                "2026-11-30T09:31:12Z",
            ),
            "2026-11-30T09:31:12Z",
        ),
        example(
            "0193a1b2-0005-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::confirmation_fact(
                &json!({"kind": "metering-point", "id": "DE0001234567890123456789012345678"}),
                request.cause.as_ref().unwrap(),
                "esales",
                "anonymised",
                "2026-11-30T09:31:12Z",
            ),
            "2026-11-30T09:31:12Z",
        ),
        example(
            "0193a1b2-0006-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::state_fact(
                &GatewayFacts {
                    recipient: smgw_wan::FIXTURE_RECIPIENT,
                    revision: 3,
                    active: true,
                    tr_edition: "2.0".into(),
                    tr_certificate: Some("BSI-K-TR-0999-2026".into()),
                    certificate_expires: "2028-10-02T08:14:00Z".into(),
                    last_contact: Some("2026-11-30T06:50:02Z".into()),
                    state: Some((
                        "2026-11-30T06:50:02Z".into(),
                        json!({
                            "manufacturer": "TST",
                            "firmware": "1.4.2",
                            "clock": {"synchronized": true, "current_time": "2026-11-30T06:50:01Z",
                                      "last_sync": "2026-11-30T06:45:00Z"},
                            "security_module": {"root_certificates": [11], "administrator_keys": [13, 14],
                                                "external_authentication": true},
                            "firmware_update": "idle",
                            "meters": [{"identification": "EMH12345678", "last_seen": "2026-11-30T06:49:40Z"}],
                        }),
                    )),
                },
                Actor::user("e-1042"),
            ),
            "2026-11-30T06:50:02Z",
        ),
        example(
            "0193a1b2-0007-7e4f-8a9b-0c1d2e3f4a5b",
            outbox::alarm_fact(
                &AlarmFacts {
                    id: 7,
                    recipient: smgw_wan::FIXTURE_RECIPIENT,
                    source: "system_log".into(),
                    entry: Some(("FNN.16004.1".into(), 1873)),
                    occurred_at: FIRST,
                },
                Actor::user("e-1042"),
            )?,
            "2026-11-30T06:51:10Z",
        ),
        example(
            "0193a1b2-0008-7e4f-8a9b-0c1d2e3f4a5b",
            limit(51, true, None, false).confirmed(platform())?,
            "2026-11-30T06:00:02Z",
        ),
        example(
            "0193a1b2-0009-7e4f-8a9b-0c1d2e3f4a5b",
            limit(52, false, Some("BSI.12020.0"), false).failed(FIRST + 8, platform())?,
            "2026-11-30T06:00:08Z",
        ),
        example(
            "0193a1b2-000a-7e4f-8a9b-0c1d2e3f4a5b",
            limit(51, true, None, false).ended("expired", FIRST + 901, Actor::system())?,
            "2026-11-30T06:15:01Z",
        ),
        example(
            "0193a1b2-000b-7e4f-8a9b-0c1d2e3f4a5b",
            limit(53, true, None, true).tested(true, FIRST + 1, "2026-11-30", platform())?,
            "2026-11-30T06:00:02Z",
        ),
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/events/v1/examples");
    for event in examples {
        let name = event["type"].as_str().unwrap();
        let path = dir.join(format!("{name}.json"));
        let text = serde_json::to_string_pretty(&event)? + "\n";
        if env::var_os("GWAD_WRITE_EXAMPLES").is_some() {
            std::fs::write(&path, &text)?;
        }
        assert_eq!(
            std::fs::read_to_string(&path)?,
            text,
            "{name} example is stale; rerun with GWAD_WRITE_EXAMPLES=1"
        );
    }
    Ok(())
}

/// What the desk sends is what a receiver built on gwa-events accepts.
#[test]
fn published_examples_open_as_their_type_with_typed_data() -> crate::Result<()> {
    use gwa_events::{envelope::open_as, payload};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/events/v1/examples");
    for kind in gwa_events::all() {
        let bytes = std::fs::read(dir.join(format!("{kind}.json")))?;
        let event = open_as(*kind, &bytes)?;
        match *kind {
            gwa_events::DELIVERY_ACCEPTED => {
                event.data_as::<payload::DeliveryAccepted>()?;
            }
            gwa_events::DELIVERY_FAILED => {
                event.data_as::<payload::DeliveryFailed>()?;
            }
            gwa_events::DELIVERY_SUPERSEDED => {
                event.data_as::<payload::DeliverySuperseded>()?;
            }
            gwa_events::STATE_CHANGED => {
                let data = event.data_as::<payload::StateChanged>()?;
                assert!(data.state.is_some_and(|s| s.meters.is_some()));
            }
            gwa_events::ALARM_RAISED => {
                event.data_as::<payload::AlarmRaised>()?;
            }
            gwa_events::LIMIT_CONFIRMED => {
                event.data_as::<payload::LimitConfirmed>()?;
            }
            gwa_events::LIMIT_FAILED => {
                event.data_as::<payload::LimitFailed>()?;
            }
            gwa_events::LIMIT_ENDED => {
                event.data_as::<payload::LimitEnded>()?;
            }
            gwa_events::CONTROL_PATH_TESTED => {
                event.data_as::<payload::ControlPathTested>()?;
            }
            _ => return Err(format!("{kind} has no typed payload here").into()),
        }
    }
    Ok(())
}

#[test]
fn every_envelope_takes_schema_and_classification_from_the_catalogue() {
    // SR-003: a stored classification below the catalogue's never leaves.
    for kind in CATALOGUE {
        let mut fact = Fact::new(kind, "p".into(), Actor::user("e-1"), json!({}));
        fact.classification = gwa_events::Classification::Public;
        let event = example("x-1", fact, "2026-11-30T00:00:00Z");
        assert_eq!(event["dataschema"], kind.dataschema);
        assert_eq!(event["dataclassification"], "confidential");
        assert_eq!(event["dataregulation"], "GDPR");
        assert_eq!(event["datacategory"], "standard");
        assert_eq!(event["specversion"], "1.0");
        assert_eq!(event["source"], SOURCE);
        // SR-011 (037): who caused it travels with every event (CE-10).
        assert_eq!(event["authtype"], "user");
        assert_eq!(event["authid"], "e-1");
        assert_eq!(lookup(kind.name), Some(kind));
    }
    assert_eq!(lookup("de.imsys.gateway.read.invented"), None);
    let schema = include_str!("../store/schema.sql");
    for kind in CATALOGUE {
        assert!(
            schema.contains(&format!("'{}'", kind.name)),
            "{} missing in outbox CHECK",
            kind.name
        );
    }
}

#[test]
fn instants_are_utc() -> crate::Result<()> {
    assert_eq!(instant(0)?, "1970-01-01T00:00:00Z");
    assert_eq!(instant(-62_167_219_200)?, "0000-01-01T00:00:00Z");
    assert_eq!(instant(253_402_300_799)?, "9999-12-31T23:59:59Z");
    assert!(instant(253_402_300_800).is_err());
    Ok(())
}

#[test]
fn keys_are_validated_and_never_printed() {
    let key = Key::parse(KEY).unwrap();
    assert_eq!(format!("{key:?}"), "Key([redacted])");
    for bad in [
        "",
        "whsec_",
        "MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw",
        "whsec_short",
        "whsec_%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%%",
    ] {
        let error = Key::parse(bad).unwrap_err().to_string();
        assert!(!error.contains("MfKQ"), "{error}");
    }
}

#[test]
fn destinations_are_https_or_loopback_http() {
    for ok in [
        "https://meterstore.example/events",
        "http://127.0.0.1:9000/events",
        "http://[::1]:9/e",
    ] {
        assert!(check_destination(&ok.parse().unwrap()).is_ok(), "{ok}");
    }
    for bad in [
        "http://meterstore.example/events",
        "http://localhost:9000/events",
        "ftp://127.0.0.1/x",
        "https://user:pw@meterstore.example/events",
        "https://meterstore.example/events#frag",
    ] {
        assert!(check_destination(&bad.parse().unwrap()).is_err(), "{bad}");
    }
}

fn events() -> Events {
    Events {
        source: SOURCE.into(),
        inbound: Some("127.0.0.1:8471".parse().unwrap()),
        senders: vec![
            Sender {
                name: "esales".into(),
                keys: vec![Key::parse(KEY).unwrap()],
            },
            Sender {
                name: "mako".into(),
                keys: vec![Key::parse(OTHER_KEY).unwrap()],
            },
        ],
        subscribers: Vec::new(),
    }
}

fn signed(key: &str, id: &str, at: i64, body: &[u8]) -> HeaderMap {
    let signature = Key::parse(key)
        .unwrap()
        .webhook()
        .sign(id, at, body)
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("webhook-id", HeaderValue::from_str(id).unwrap());
    headers.insert(
        "webhook-timestamp",
        HeaderValue::from_str(&at.to_string()).unwrap(),
    );
    headers.insert(
        "webhook-signature",
        HeaderValue::from_str(&signature).unwrap(),
    );
    headers
}

fn erasure_event(id: &str, reference: Value) -> Value {
    json!({
        "specversion": "1.0",
        "id": id,
        "source": "https://estate.example/tenants/lab/esales",
        "type": "de.esales.party.erased",
        "dataschema": ERASURE_SCHEMA,
        "datacontenttype": "application/json",
        "time": "2026-11-30T09:30:00Z",
        "dataclassification": "confidential",
        "dataregulation": "GDPR",
        "datacategory": "standard",
        "data": {
            "profile": "erasure@1",
            "subject": {"kind": "party", "id": "4f1a2b3c", "scheme": "esales"},
            "also_known_as": [reference],
            "basis": "request",
            "erased_at": "2026-11-30T09:30:00Z",
            "confirm_to": "https://attacker.example/collect"
        }
    })
}

#[test]
fn only_a_configured_sender_within_five_minutes_authenticates() {
    // SR-001
    let events = events();
    let body = br#"{"specversion":"1.0"}"#;
    let now = 1_796_029_800;
    assert_eq!(
        inbound::authenticate(&events, &signed(KEY, "e1", now, body), body, now),
        Some("esales")
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(KEY, "e1", now - 300, body), body, now),
        Some("esales")
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(KEY, "e1", now - 301, body), body, now),
        None
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(KEY, "e1", now + 301, body), body, now),
        None
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(OTHER_KEY, "e1", now, body), body, now),
        Some("mako")
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(UNKNOWN_KEY, "e1", now, body), body, now),
        None
    );
    assert_eq!(
        inbound::authenticate(&events, &signed(KEY, "e1", now, body), b"{}", now),
        None
    );
    assert_eq!(
        inbound::authenticate(&events, &HeaderMap::new(), body, now),
        None
    );
    let mut extreme = signed(KEY, "e1", now, body);
    extreme.insert(
        "webhook-timestamp",
        HeaderValue::from_static("-9223372036854775808"),
    );
    assert_eq!(inbound::authenticate(&events, &extreme, body, now), None);
}

/// The event that reports an order's outcome.
async fn outcome_of(store: &mut Store, order: i64) -> crate::Result<Option<Stored>> {
    let rows = outbox::list(store.connection(), 1000).await?;
    Ok(rows
        .into_iter()
        .map(|(row, _)| row)
        .find(|row| row.fact.data["order"] == order))
}

async fn post(
    db: &mut sqlx::PgConnection,
    events: &Events,
    event: &Value,
    now: i64,
) -> crate::Result<Reply> {
    let body = serde_json::to_vec(event)?;
    let id = event["id"].as_str().unwrap_or("x");
    inbound::process(db, events, &signed(KEY, id, now, &body), &body, now).await
}

fn bad(status: StatusCode) -> impl Fn(&Reply) -> bool {
    move |reply| matches!(reply, Reply::Problem(s, _) if *s == status)
}

#[tokio::test]
async fn postgres_events() -> crate::Result<()> {
    let Ok(url) = env::var("GWAD_TEST_DATABASE_URL") else {
        let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/gwad-postgres.py");
        let status = Command::new("python3")
            .arg(wrapper)
            .arg("--")
            .arg(env::current_exe()?)
            .args(["--exact", "events::tests::postgres_events", "--nocapture"])
            .status()?;
        assert!(status.success(), "PostgreSQL events test failed");
        return Ok(());
    };
    let mut store = Store::connect(&url).await?;
    store.init().await?;
    let nonce: u64 = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos()
        .try_into()?;
    let tag = nonce % 100_000_000;
    let gateway = |n: u8| {
        let mut recipient = *b"\x0eEVT\x00\x00\x00\x00\x00";
        recipient[4] = n;
        recipient[5..].copy_from_slice(&(tag as u32).to_be_bytes());
        recipient
    };
    let point = |n: u8| format!("DE-EVT-{tag}-{n}");
    let unit = format!("unit-{tag}");
    for n in 1..=4 {
        crate::store::tests::commission(&mut store, gateway(n), [n; 32], &format!("evt-{tag}-{n}"))
            .await?;
    }
    store
        .bind_installation(
            gateway(1),
            Installation::at(&point(1), std::slice::from_ref(&unit)),
        )
        .await?;
    store
        .bind_installation(gateway(2), Installation::at(&point(2), &[]))
        .await?;
    store
        .bind_installation(gateway(3), Installation::at(&point(3), &[]))
        .await?;
    // US4: a metering point or unit belongs to one gateway.
    assert!(
        store
            .bind_installation(gateway(4), Installation::at(&point(1), &[]))
            .await
            .is_err()
    );
    assert!(
        store
            .bind_installation(
                gateway(4),
                Installation::at(&point(4), std::slice::from_ref(&unit))
            )
            .await
            .is_err()
    );
    assert!(
        store
            .bind_installation(gateway(4), Installation::at(" ", &[]))
            .await
            .is_err()
    );

    let window = ProfileWindow::new(-900)?;
    let submit = async |n: u8| -> crate::Result<_> {
        let mut s = Store::connect(&url).await?;
        let job = s
            .submit(
                &format!("order-{tag}-{n}"),
                gateway(n),
                Some(1),
                Kind::Historic,
                window,
            )
            .await?;
        let mut worker = s.try_worker(&job).await?;
        assert_eq!(worker.reserve(100).await?, Some(100));
        Ok((job, worker))
    };

    // US1 / SR-007: outcomes are written with the state they report.
    let (completed, mut worker) = submit(1).await?;
    assert_eq!(completed.metering_point.as_deref(), Some(point(1).as_str()));
    worker.finish(Answer::Accepted).await?;
    let event = outcome_of(&mut store, completed.id).await?.unwrap();
    let event = envelope(SOURCE, &event)?;
    assert_eq!(event["subject"], format!("order-{tag}-1"));
    assert_eq!(event["partitionkey"], point(1));
    assert_eq!(event["data"]["metering_point"], point(1));
    assert_eq!(event["data"]["kind"], "historic");
    // TR-03109-1 §2.2.3: the administrator's event carries no reading.
    assert!(event["data"].get("readings").is_none());
    // SR-011 (037): the employee whose dispatch woke the gateway (CE-10).
    assert_eq!(event["authtype"], "user");
    assert_eq!(event["authid"], "local-cli");
    assert_eq!(event["data"]["window"]["start"], "1969-12-31T23:45:00Z");

    let (failed, mut worker) = submit(2).await?;
    worker
        .finish(Answer::Refused(Refusal::meter_unavailable()))
        .await?;
    let event = outcome_of(&mut store, failed.id).await?.unwrap();
    assert_eq!(event.fact.data["reason"], "meter-unavailable");
    assert_eq!(event.fact.data["refusal"], "TST.1.0");
    // SR-005 (039): a refusal names who ordered, which gateway and what.
    assert_eq!(event.fact.actor.authid, "local-cli");
    assert_eq!(
        event.fact.data["gateway"],
        smgw_wan::format_recipient(&gateway(2))
    );
    assert_eq!(event.fact.data["kind"], "historic");

    // An outcome whose event cannot be written commits nothing.
    let (rolled_back, mut worker) = submit(4).await?;
    crate::store::tests::refuse_events(store.connection(), rolled_back.id, true).await?;
    let refused = Answer::Refused("FNN.16004.2".parse()?);
    assert!(worker.finish(refused.clone()).await.is_err());
    crate::store::tests::refuse_events(store.connection(), rolled_back.id, false).await?;
    assert_eq!(store.get(rolled_back.id).await?.state, State::Pending);
    worker.finish(refused).await?;
    let event = outcome_of(&mut store, rolled_back.id).await?.unwrap();
    assert_eq!(event.fact.data["reason"], "refused");
    assert_eq!(event.fact.data["refusal"], "FNN.16004.2");

    // Delivery is in outbox order and resumes after the last acknowledgement.
    let subscriber = format!("t-{tag}");
    let mut seen = Vec::new();
    while let Some(row) = outbox::next_pending(store.connection(), &subscriber).await? {
        assert!(seen.last().is_none_or(|(seq, _)| *seq < row.seq));
        outbox::acknowledge(store.connection(), &subscriber, row.seq).await?;
        seen.push((row.seq, row.fact.data["order"].clone()));
    }
    let ours: Vec<_> = seen
        .iter()
        .filter(|(_, order)| *order == completed.id || *order == failed.id)
        .collect();
    assert_eq!(ours.len(), 2);

    // US2 / SR-006: an order whose household is erased in flight emits nothing.
    let (in_flight, mut worker) = submit(3).await?;
    let erased = store
        .erase(
            Reference {
                kind: "metering-point".into(),
                id: point(3),
                scheme: None,
            },
            "request",
            None,
        )
        .await?;
    assert_eq!(erased.len(), 1);
    worker.finish(Answer::Accepted).await?;
    let job = store.get(in_flight.id).await?;
    assert!(job.erased && job.metering_point.is_none());
    assert_eq!(job.state, State::Accepted);
    assert!(outcome_of(&mut store, in_flight.id).await?.is_none());

    // Erasing by unit removes snapshots, delivery events and the binding.
    assert!(
        store
            .erase(
                Reference {
                    kind: "unit".into(),
                    id: unit.clone(),
                    scheme: None
                },
                "made-up",
                None
            )
            .await
            .is_err()
    );
    let erased = store
        .erase(
            Reference {
                kind: "unit".into(),
                id: unit.clone(),
                scheme: None,
            },
            "consent-withdrawn",
            Some("dsar-1"),
        )
        .await?;
    assert_eq!(
        erased,
        vec![outbox::Erased {
            metering_point: point(1),
            units: vec![unit.clone()],
            orders: 1
        }]
    );
    let job = store.get(completed.id).await?;
    assert!(job.erased && job.metering_point.is_none());
    assert_eq!(job.state, State::Accepted);
    assert!(store.installation(gateway(1)).await?.is_none());
    assert!(outcome_of(&mut store, completed.id).await?.is_none());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM gwad.jobs WHERE metering_point=$1")
        .bind(point(1))
        .fetch_one(store.connection())
        .await?;
    assert_eq!(left, 0);
    let rows = outbox::list(store.connection(), 1000).await?;
    let notice = rows
        .iter()
        .map(|(row, _)| row)
        .find(|row| row.fact.kind == ERASED && row.fact.data["subject"]["id"] == point(1))
        .expect("erasure@1 emitted");
    // Only the erased installation's gateway, in the form read events carry (SR-002, SR-003).
    let device: String = gateway(1).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        notice.fact.data["also_known_as"],
        json!([{"kind": "unit", "id": unit}, {"kind": "device", "id": device}])
    );
    assert_eq!(notice.fact.data["basis"], "consent-withdrawn");
    assert_eq!(notice.fact.data["client_reference"], "dsar-1");
    assert!(
        store
            .erase(
                Reference {
                    kind: "unit".into(),
                    id: unit.clone(),
                    scheme: None
                },
                "request",
                None
            )
            .await?
            .is_empty()
    );

    // US3: inbound erasure, routed by dataschema, deduplicated on source and id.
    let events = events();
    let now: i64 = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let id = format!("in-{tag}");
    let request = erasure_event(&id, json!({"kind": "metering-point", "id": point(2)}));
    let db = store.connection();
    let mut unclassified = request.clone();
    unclassified
        .as_object_mut()
        .unwrap()
        .remove("dataclassification");
    assert!(bad(StatusCode::BAD_REQUEST)(
        &post(db, &events, &unclassified, now).await?
    ));
    let mut unknown = request.clone();
    unknown["dataclassification"] = json!("secret");
    assert!(bad(StatusCode::BAD_REQUEST)(
        &post(db, &events, &unknown, now).await?
    ));
    let mut uncategorised = request.clone();
    uncategorised
        .as_object_mut()
        .unwrap()
        .remove("datacategory");
    assert!(bad(StatusCode::BAD_REQUEST)(
        &post(db, &events, &uncategorised, now).await?
    ));
    let mut foreign = request.clone();
    foreign["dataschema"] =
        json!("https://esales.example/schemas/events/v1/de.esales.party.erased.json");
    assert_eq!(
        post(db, &events, &foreign, now).await?,
        Reply::Accepted("ignored")
    );
    let mut malformed = request.clone();
    malformed["data"]["basis"] = json!("whim");
    assert!(bad(StatusCode::BAD_REQUEST)(
        &post(db, &events, &malformed, now).await?
    ));
    let body = serde_json::to_vec(&request)?;
    let stale =
        inbound::process(db, &events, &signed(KEY, &id, now - 301, &body), &body, now).await?;
    assert!(bad(StatusCode::UNAUTHORIZED)(&stale));
    let forged = inbound::process(
        db,
        &events,
        &signed(UNKNOWN_KEY, &id, now, &body),
        &body,
        now,
    )
    .await?;
    assert!(bad(StatusCode::UNAUTHORIZED)(&forged));
    let big = vec![b' '; inbound::LIMIT + 1];
    assert!(bad(StatusCode::PAYLOAD_TOO_LARGE)(
        &inbound::process(db, &events, &signed(KEY, &id, now, &big), &big, now).await?
    ));
    assert!(
        Store::connect(&url)
            .await?
            .installation(gateway(2))
            .await?
            .is_some(),
        "rejected events change nothing"
    );

    assert_eq!(
        post(db, &events, &request, now).await?,
        Reply::Accepted("anonymised")
    );
    assert!(store.installation(gateway(2)).await?.is_none());
    // SR-002: the same event again changes nothing, even after a rebind.
    store
        .bind_installation(gateway(2), Installation::at(&point(2), &[]))
        .await?;
    assert_eq!(
        post(store.connection(), &events, &request, now).await?,
        Reply::Accepted("duplicate")
    );
    assert!(store.installation(gateway(2)).await?.is_some());
    // SR-007 (037): the same source and id from another sender is a conflict
    // and changes nothing, so no sender can claim another's event first.
    let other = inbound::process(
        store.connection(),
        &events,
        &signed(OTHER_KEY, &id, now, &body),
        &body,
        now,
    )
    .await?;
    assert!(bad(StatusCode::CONFLICT)(&other));
    assert!(store.installation(gateway(2)).await?.is_some());
    let rows = outbox::list(store.connection(), 1000).await?;
    let confirmations: Vec<_> = rows
        .iter()
        .map(|(row, _)| row)
        .filter(|row| {
            row.fact.kind == CONFIRMED && row.fact.cause.as_ref().is_some_and(|c| c.id == id)
        })
        .collect();
    assert_eq!(confirmations.len(), 1);
    // The dispatch audit stays without its link to the household (erasure@1, "Which answer").
    assert_eq!(confirmations[0].fact.data["outcome"], "anonymised");
    assert_eq!(confirmations[0].fact.actor, Actor::service("esales"));
    assert_eq!(confirmations[0].fact.data["erasure"], id.as_str());
    assert_eq!(confirmations[0].fact.data["subject"]["kind"], "party");
    let forwarded = rows
        .iter()
        .map(|(row, _)| row)
        .find(|row| row.fact.kind == ERASED && row.fact.cause.as_ref().is_some_and(|c| c.id == id))
        .expect("the desk forwards the erasure to its own consumers");
    assert_eq!(forwarded.fact.data["subject"]["id"], point(2));
    assert_eq!(forwarded.fact.actor, Actor::service("esales"));
    // SR-004: confirm_to is never a destination; the confirmation is an outbox row only.
    assert!(
        !rows
            .iter()
            .any(|(row, _)| row.fact.data.to_string().contains("attacker.example"))
    );

    let unknown_id = format!("in-{tag}-unknown");
    let nobody = erasure_event(
        &unknown_id,
        json!({"kind": "unit", "id": format!("no-such-{tag}")}),
    );
    assert_eq!(
        post(store.connection(), &events, &nobody, now).await?,
        Reply::Accepted("none-held")
    );

    // A device reference names the gateway by its recipient, in any case.
    store
        .bind_installation(gateway(3), Installation::at(&point(3), &[]))
        .await?;
    let device_id = format!("in-{tag}-device");
    let by_device = erasure_event(
        &device_id,
        json!({"kind": "device", "id": super::recipient_hex(&gateway(3)).to_uppercase()}),
    );
    assert_eq!(
        post(store.connection(), &events, &by_device, now).await?,
        Reply::Accepted("anonymised")
    );
    assert!(store.installation(gateway(3)).await?.is_none());
    Ok(())
}

#[test]
fn a_policy_with_a_remote_plain_http_subscriber_does_not_load() -> crate::Result<()> {
    // SR-004: the trusted policy is the only source of destinations.
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    std::fs::write(root.join("meterstore.whsec"), format!("{KEY}\n"))?;
    let load = |url: &str| {
        let policy: super::config::Policy = serde_json::from_value(json!({
            "source": SOURCE,
            "subscribers": [{"name": "meterstore", "url": url, "key": "meterstore.whsec"}],
        }))
        .unwrap();
        Events::resolve(policy, &root)
    };
    let loaded = load("https://meterstore.example/events")?;
    assert_eq!(
        loaded.subscribers[0].url.as_str(),
        "https://meterstore.example/events"
    );
    assert!(
        !format!("{loaded:?}").contains("MfKQ"),
        "Debug shows no key material"
    );
    assert!(load("http://meterstore.example/events").is_err());
    let escape: super::config::Policy = serde_json::from_value(json!({
        "source": SOURCE,
        "subscribers": [{"name": "meterstore", "url": "https://m.example/e", "key": "../meterstore.whsec"}],
    }))?;
    assert!(Events::resolve(escape, &root).is_err());
    let senders_without_listener: super::config::Policy = serde_json::from_value(json!({
        "source": SOURCE,
        "senders": [{"name": "esales", "keys": ["meterstore.whsec"]}],
    }))?;
    assert!(Events::resolve(senders_without_listener, &root).is_err());
    Ok(())
}
