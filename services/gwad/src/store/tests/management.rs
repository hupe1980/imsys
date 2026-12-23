//! State and log orders, alarms, erasure and the event feed on two gateways.
use super::*;
use crate::{
    events::{
        Type,
        store::{self as outbox, Reference},
    },
    store::{
        access::Operator,
        dispatch::Candidate,
        installation::Installation,
        inventory::HealthFilter,
        management::{
            Outcome,
            tests::{log_read, record_log, state_read},
        },
        receipts::Admission,
    },
};
use serde_json::{Value, json};
use smgw_wan::format_recipient;

const SOURCE: &str = "https://gwa.example/tenants/lab/imsys";

struct Home {
    recipient: [u8; 9],
    id: i64,
}

async fn home(admin: &mut Store, recipient: [u8; 9], key: &str) -> Result<Home> {
    commission(admin, recipient, [9; 32], key).await?;
    admin
        .bind_installation(recipient, Installation::at(key, &[]))
        .await?;
    let id = sqlx::query_scalar("SELECT id FROM gwad.gateways WHERE recipient=$1")
        .bind(recipient.as_slice())
        .fetch_one(&mut admin.db)
        .await?;
    Ok(Home { recipient, id })
}

async fn order(url: &str, key: &str, home: &Home, kind: Kind, at: i64) -> Result<(Job, Worker)> {
    let mut store = Store::connect(url).await?;
    let job = store
        .submit(key, home.recipient, Some(1), kind, None)
        .await?;
    let mut worker = store.try_worker(&job).await?;
    assert_eq!(worker.reserve(at).await?, Some(at));
    Ok((job, worker))
}

async fn employee(
    url: &str,
    admin: &mut Store,
    name: &str,
    writable: bool,
    gateways: Option<&[&Home]>,
) -> Result<Store> {
    let scope = gateways.map(|g| g.iter().map(|h| h.recipient.to_vec()).collect());
    let token = admin.grant(name, writable, scope).await?;
    let operator: Operator = Store::authenticate(&mut admin.db, &token).await?.unwrap();
    Ok(Store::connect(url).await?.acting_as(&operator))
}

/// What the feed gives: each event's type and the gateway it names.
async fn follow(desk: &mut Store, cursor: Option<&str>) -> Result<Option<Vec<(String, Value)>>> {
    Ok(desk.event_feed(SOURCE, cursor, 500).await?.map(|events| {
        events
            .into_iter()
            .map(|e| {
                (
                    e["type"].as_str().unwrap().to_owned(),
                    e["data"]["gateway"].clone(),
                )
            })
            .collect()
    }))
}

async fn count(db: &mut PgConnection, kind: Type, gateway: &Home) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM gwad.outbox WHERE type=$1 AND gateway_id=$2")
            .bind(kind.name)
            .bind(gateway.id)
            .fetch_one(db)
            .await?,
    )
}

#[tokio::test]
async fn management_contract() -> Result<()> {
    use crate::events::{ALARM_RAISED, STATE_CHANGED};
    let Ok(url) = env::var("GWAD_TEST_DATABASE_URL") else {
        let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/gwad-postgres.py");
        let status = Command::new("python3")
            .arg(wrapper)
            .arg("--")
            .arg(env::current_exe()?)
            .args([
                "--exact",
                "store::tests::management::management_contract",
                "--nocapture",
            ])
            .status()?;
        assert!(status.success(), "PostgreSQL management test failed");
        return Ok(());
    };
    let url = &isolated_database(&url).await?;
    let key = "home";
    let mut recipient = smgw_wan::FIXTURE_RECIPIENT;
    let mut admin = Store::connect(url).await?;
    admin.init().await?;
    recipient[4] = 0x41;
    let a = home(&mut admin, recipient, &format!("{key}-a")).await?;
    recipient[4] = 0x42;
    let b = home(&mut admin, recipient, &format!("{key}-b")).await?;
    // US7: commissioning reports the gateway before anything was read.
    assert_eq!(count(&mut admin.db, STATE_CHANGED, &a).await?, 1);

    // A read names no window, a delivery needs one.
    assert!(
        admin
            .submit("no-window", a.recipient, None, Kind::Historic, None)
            .await
            .is_err()
    );
    assert!(
        admin
            .submit(
                "window",
                a.recipient,
                None,
                Kind::State,
                ProfileWindow::default()
            )
            .await
            .is_err()
    );

    // A read whose event cannot be written stores nothing (FR-004).
    let (job, mut worker) = order(url, &format!("{key}-state"), &a, Kind::State, 100).await?;
    let block = "CREATE FUNCTION gwad.refuse_all() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
                 CREATE TRIGGER refuse_all BEFORE INSERT ON gwad.outbox FOR EACH ROW EXECUTE FUNCTION gwad.refuse_all();";
    sqlx::raw_sql(block).execute(&mut admin.db).await?;
    assert!(worker.finish(state_read(true, "EMH1")).await.is_err());
    sqlx::raw_sql("DROP TRIGGER refuse_all ON gwad.outbox; DROP FUNCTION gwad.refuse_all();")
        .execute(&mut admin.db)
        .await?;
    assert_eq!(admin.get(job.id).await?.state, State::Pending);
    assert!(
        admin
            .gateway_state(a.recipient)
            .await?
            .unwrap()
            .state
            .is_none()
    );

    // The clock is wrong: the state is stored, and one alarm stays open however
    // often it is read.
    worker
        .finish(state_read(false, &format!("{key}-meter")))
        .await?;
    assert_eq!(admin.get(job.id).await?.state, State::Completed);
    drop(worker);
    let (_, mut worker) = order(url, &format!("{key}-again"), &a, Kind::State, 101).await?;
    worker
        .finish(state_read(false, &format!("{key}-meter")))
        .await?;
    drop(worker);
    let view = admin.gateway_state(a.recipient).await?.unwrap();
    assert!(view.last_contact.is_some() && view.read_at.is_some());
    assert_eq!(view.state.unwrap()["firmware"], "1.4.2");
    assert_eq!(view.alarms.len(), 1);
    assert_eq!(view.alarms[0].source, "clock");
    assert_eq!(count(&mut admin.db, STATE_CHANGED, &a).await?, 3);
    assert_eq!(count(&mut admin.db, ALARM_RAISED, &a).await?, 1);

    // A refused read ends the order and keeps the last state.
    let (refused, mut worker) = order(url, &format!("{key}-refused"), &a, Kind::State, 102).await?;
    worker
        .finish(Outcome::Refused("FNN.16004.2".parse()?))
        .await?;
    drop(worker);
    assert!(matches!(
        admin.get(refused.id).await?.state,
        State::Failed(_)
    ));

    // The log appends under the gateway's numbers and a watched code raises an alarm.
    let (log, mut worker) = order(url, &format!("{key}-log"), &a, Kind::SystemLog, 103).await?;
    assert_eq!(worker.log_start(Kind::SystemLog).await?.next, 0);
    worker
        .finish(log_read(&[(1, "TST.1.0", "boot"), (2, "TST.3.0", "Anna")]))
        .await?;
    assert_eq!(worker.log_start(Kind::SystemLog).await?.next, 3);
    assert_eq!(worker.log_start(Kind::CalibrationLog).await?.next, 0);
    drop(worker);
    record_log(
        &mut admin,
        log.id,
        a.id,
        log_read(&[(5, "FNN.16004.1", "x"), (6, "FNN.16004.1", "y")]),
        &["FNN.16004"],
    )
    .await?;
    let page = admin
        .gateway_log(a.recipient, "system", "", None)
        .await?
        .unwrap();
    let numbers: Vec<_> = page.entries.iter().map(|e| e.sequence).collect();
    assert_eq!((numbers, page.next), (vec![6, 5, 2, 1], None));
    for (search, found) in [("fnn.16004", 2), ("anna", 1), ("%", 0)] {
        let page = admin
            .gateway_log(a.recipient, "system", search, None)
            .await?
            .unwrap();
        assert_eq!(page.entries.len(), found, "{search}");
    }
    let (_, mut worker) = order(url, &format!("{key}-b-state"), &b, Kind::State, 100).await?;
    worker.finish(state_read(true, "EMH00000002")).await?;
    drop(worker);

    // SR-005, SR-004: one gateway's dispatcher sees and acknowledges only its own.
    let mut ours = employee(url, &mut admin, &format!("{key}-ours"), true, Some(&[&a])).await?;
    let mut theirs = employee(url, &mut admin, &format!("{key}-theirs"), true, Some(&[&b])).await?;
    let mut viewer = employee(
        url,
        &mut admin,
        &format!("{key}-viewer"),
        false,
        Some(&[&a]),
    )
    .await?;
    let mut fleet = employee(url, &mut admin, &format!("{key}-fleet"), false, None).await?;
    assert!(theirs.gateway_state(a.recipient).await?.is_none());
    assert!(
        theirs
            .gateway_log(a.recipient, "system", "", None)
            .await?
            .is_none()
    );
    let alarms = ours.gateway_state(a.recipient).await?.unwrap().alarms;
    assert_eq!(alarms.len(), 2, "the clock, and one for both log entries");
    let clock: i64 = alarms
        .iter()
        .find(|a| a.source == "clock")
        .unwrap()
        .id
        .parse()?;
    assert!(theirs.acknowledge_alarm(clock, "not mine").await.is_err());
    assert!(viewer.acknowledge_alarm(clock, "reading").await.is_err());
    assert!(ours.acknowledge_alarm(clock, " ").await.is_err());
    ours.acknowledge_alarm(clock, "NTP restored").await?;
    ours.acknowledge_alarm(clock, "someone later").await?;
    let alarms = ours.gateway_state(a.recipient).await?.unwrap().alarms;
    assert_eq!(alarms[0].source, "system_log", "open alarms come first");
    assert_eq!(alarms[1].note.as_deref(), Some("NTP restored"));
    assert_eq!(
        alarms[1].acknowledged_by.as_deref(),
        Some(format!("{key}-ours").as_str())
    );

    // SR-001, SR-002: an answer the desk cannot use stops the receipt and stores nothing.
    let before = admin.gateway_state(a.recipient).await?.unwrap().state;
    let mut desk = Store::connect(url).await?;
    let job = desk
        .submit(
            &format!("{key}-bad"),
            a.recipient,
            Some(1),
            Kind::State,
            None,
        )
        .await?;
    assert!(matches!(
        ours.accept_dispatch(job.id, 0, &["127.0.0.1:7100".into()])
            .await?,
        Admission::Accepted(_)
    ));
    let candidate = Candidate {
        job: job.id,
        number: 1,
        gateway: a.id,
        due: String::new(),
    };
    assert!(desk.lock_candidate(&candidate).await?);
    let mut worker = desk.receipt_worker(&candidate);
    assert_eq!(worker.claim(true, 104).await?, Some(104));
    worker.failed_attempt(true).await?;
    drop(worker);
    let receipt = ours.receipt(job.id, 1).await?.unwrap();
    assert_eq!(receipt.state, "stopped");
    assert_eq!(receipt.reason.as_deref(), Some("invalid_answer"));
    assert_eq!(admin.get(job.id).await?.state, State::Pending);
    let after = admin.gateway_state(a.recipient).await?.unwrap().state;
    assert_eq!(after, before);

    // US4: the directory narrows to what needs attention.
    let found = async |desk: &mut Store, health: HealthFilter| -> Result<Vec<String>> {
        let page = desk.gateways("", None, &health, None).await?;
        Ok(page.gateways.into_iter().map(|g| g.recipient).collect())
    };
    let (ra, rb) = (
        format_recipient(&a.recipient),
        format_recipient(&b.recipient),
    );
    let unsynchronized = HealthFilter {
        unsynchronized: true,
        ..HealthFilter::default()
    };
    assert_eq!(
        found(&mut fleet, unsynchronized).await?,
        std::slice::from_ref(&ra)
    );
    let alarmed = HealthFilter {
        open_alarm: true,
        ..HealthFilter::default()
    };
    assert_eq!(found(&mut fleet, alarmed).await?, std::slice::from_ref(&ra));
    let silent = HealthFilter {
        contact_before: Some(0),
        ..HealthFilter::default()
    };
    let silent = found(&mut fleet, silent).await?;
    assert!(!silent.contains(&ra) && !silent.contains(&rb));

    // SR-007: the feed gives a grant its gateways, and erasures to the whole fleet only.
    let ours_before = follow(&mut ours, None).await?.unwrap();
    assert!(!ours_before.is_empty() && ours_before.iter().all(|(_, g)| *g == json!(ra)));
    let all = follow(&mut fleet, None).await?.unwrap();
    assert!(all.iter().any(|(_, g)| *g == json!(rb)));
    // The cursor continues after the event it names.
    let first = ours.event_feed(SOURCE, None, 1).await?.unwrap();
    let cursor = first[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        follow(&mut ours, Some(&cursor)).await?.unwrap(),
        ours_before[1..]
    );

    // SR-006: erasing one household clears what its gateway said about it and
    // nothing of the other's. A read in flight stores nothing.
    let (in_flight, mut worker) =
        order(url, &format!("{key}-flight"), &a, Kind::State, 105).await?;
    admin
        .erase(
            Reference {
                kind: "metering-point".into(),
                id: format!("{key}-a"),
                scheme: None,
            },
            "request",
            None,
        )
        .await?;
    worker.finish(state_read(true, "EMH00000001")).await?;
    drop(worker);
    assert_eq!(admin.get(in_flight.id).await?.state, State::Completed);
    let view = admin.gateway_state(a.recipient).await?.unwrap();
    let state = view.state.unwrap();
    assert!(state.get("meters").is_none() && state["firmware"] == "1.4.2");
    assert!(view.alarms.iter().all(|a| a.note.is_none()));
    let page = admin
        .gateway_log(a.recipient, "system", "", None)
        .await?
        .unwrap();
    assert_eq!(page.entries.len(), 4);
    assert!(page.entries.iter().all(|e| e.arguments == json!([])));
    assert_eq!(count(&mut admin.db, STATE_CHANGED, &a).await?, 0);
    assert_eq!(count(&mut admin.db, ALARM_RAISED, &a).await?, 0);
    assert_eq!(count(&mut admin.db, STATE_CHANGED, &b).await?, 2);
    let other = admin.gateway_state(b.recipient).await?.unwrap();
    assert_eq!(
        other.state.unwrap()["meters"][0]["identification"],
        "EMH00000002"
    );

    // SR-008: the erased event's cursor is refused instead of skipping ahead,
    // and only an all-fleet grant reads the erasure.
    assert!(follow(&mut ours, Some(&cursor)).await?.is_none());
    assert!(follow(&mut ours, None).await?.unwrap().is_empty());
    let erased = |events: Vec<(String, Value)>| {
        events
            .iter()
            .any(|(kind, _)| kind == "de.imsys.metering-point.erased")
    };
    assert!(erased(follow(&mut fleet, None).await?.unwrap()));
    assert!(!erased(follow(&mut theirs, None).await?.unwrap()));

    // SR-008: a second writer waits for the first, so commits keep the feed's order.
    let actor = crate::events::Actor::user("local-cli");
    let mut second = Store::connect(url).await?;
    let mut first_tx = admin.db.begin().await?;
    outbox::state_changed(&mut first_tx, a.id, &actor).await?;
    let later = async {
        let mut tx = second.db.begin().await?;
        outbox::state_changed(&mut tx, b.id, &actor).await?;
        tx.commit().await?;
        Result::Ok(())
    };
    {
        tokio::pin!(later);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut later)
                .await
                .is_err()
        );
        first_tx.commit().await?;
        later.await?;
    }
    let events = follow(&mut fleet, None).await?.unwrap();
    let gateways: Vec<_> = events[events.len() - 2..].iter().map(|(_, g)| g).collect();
    assert_eq!(gateways, [&json!(ra), &json!(rb)]);

    // The newest event outlives every pruning, so an up-to-date cursor stays good.
    sqlx::query("UPDATE gwad.outbox SET created_at=created_at-interval '8 days'")
        .execute(&mut admin.db)
        .await?;
    outbox::prune(&mut admin.db, &[]).await?;
    let left = fleet.event_feed(SOURCE, None, 500).await?.unwrap();
    assert_eq!(left.len(), 1);
    let cursor = left[0]["id"].as_str().unwrap();
    assert!(follow(&mut fleet, Some(cursor)).await?.unwrap().is_empty());
    Ok(())
}
