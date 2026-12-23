//! Power limits: placing one, its evidence, its end, who may dispatch it, and erasure (043).
use super::*;
use crate::{
    events::store::{self as outbox, Reference, Request as Erasure},
    store::{
        access::Operator,
        accounts::{Client, Role},
        installation::Installation,
        limit::{ControlPath, Request},
        management::{Evidence, Mark, Position},
        queue::OrderFilter,
        receipts::Admission,
    },
};
use serde_json::Value;
use smgw_wan::{
    control::{ANSWERED, Direction, Limit, SENT, VENDOR},
    encode, logical_device,
    state::{Log, LogEntry, Object},
    transport::{Incoming, read_order, write_answer, write_object},
    trigger::Trigger,
};

const LISTENERS: [&str; 1] = ["127.0.0.1:7100"];

fn request(direction: Direction, watts: u32) -> Request {
    Request {
        limit: Limit::new(direction, Some(watts), Some(60)).unwrap(),
        test: false,
    }
}

fn consumption(watts: u32) -> Request {
    request(Direction::Consumption, watts)
}

/// A gateway's answer: sent at `at`, answered a second later.
fn answer(record: i64, at: i64, confirmed: Option<bool>) -> Outcome {
    Outcome::Limit {
        entries: Vec::new(),
        evidence: Evidence {
            sent: Mark { record, at },
            answered: confirmed.map(|yes| {
                let mark = Mark {
                    record: record + 1,
                    at: at + 1,
                };
                (yes, mark)
            }),
        },
    }
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

struct Lab {
    url: String,
    admin: Store,
    recipient: [u8; 9],
    /// A wake-up second later than every earlier one.
    clock: i64,
}

impl Lab {
    async fn site(&mut self, number: u8, site: Installation) -> Result<[u8; 9]> {
        self.recipient[4] = number;
        commission(
            &mut self.admin,
            self.recipient,
            [number; 32],
            &format!("limit-{number}"),
        )
        .await?;
        self.admin.bind_installation(self.recipient, site).await?;
        Ok(self.recipient)
    }

    /// Place a limit, wake the gateway and end with `outcome`.
    async fn run(
        &mut self,
        key: &str,
        recipient: [u8; 9],
        request: Request,
        outcome: Outcome,
    ) -> Result<Job> {
        let mut store = Store::connect(&self.url).await?;
        let job = store.submit_limit(key, recipient, Some(1), request).await?;
        let mut worker = store.try_worker(&job).await?;
        self.clock += 1;
        assert_eq!(worker.reserve(self.clock).await?, Some(self.clock));
        worker.finish(outcome).await?;
        worker.get().await
    }

    /// Type, order and data of every limit event so far.
    async fn events(&mut self) -> Result<Vec<(String, i64, Value)>> {
        Ok(outbox::list(self.admin.connection(), 1000)
            .await?
            .into_iter()
            .map(|(row, _)| row.fact)
            .filter_map(|fact| {
                let name = fact.kind.name.strip_prefix("de.imsys.gateway.")?.to_owned();
                (name.starts_with("limit") || name.starts_with("control"))
                    .then(|| (name, fact.data["order"].as_i64().unwrap(), fact.data))
            })
            .collect())
    }

    async fn account(&mut self, name: &str, gateway: [u8; 9]) -> Result<(Store, Operator)> {
        let issuer = "https://id.example";
        self.admin
            .create_account(
                name,
                name,
                Role::Submitter,
                (issuer, name),
                Some(vec![gateway.to_vec()]),
            )
            .await?;
        let client = Client {
            issuer,
            client_id: name,
            expires: now() + 600,
        };
        let token = format!("{name}.token.signature");
        let operator = Store::authenticate_account(&mut self.admin.db, &token, client)
            .await?
            .unwrap();
        let store = Store::connect(&self.url).await?.acting_as(&operator);
        Ok((store, operator))
    }
}

#[tokio::test]
async fn limits_contract() -> Result<()> {
    let Ok(url) = env::var("GWAD_TEST_DATABASE_URL") else {
        let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/gwad-postgres.py");
        let status = Command::new("python3")
            .arg(wrapper)
            .arg("--")
            .arg(env::current_exe()?)
            .args([
                "--exact",
                "store::tests::limits::limits_contract",
                "--nocapture",
            ])
            .status()?;
        assert!(status.success(), "PostgreSQL limits test failed");
        return Ok(());
    };
    let url = isolated_database(&url).await?;
    let mut admin = Store::connect(&url).await?;
    admin.init().await?;
    let mut lab = Lab {
        url,
        admin,
        recipient: smgw_wan::FIXTURE_RECIPIENT,
        clock: 100,
    };
    sites_decide_what_can_be_limited(&mut lab).await?;
    evidence_and_ends_are_reported_once(&mut lab).await?;
    only_an_accounts_own_limit_dispatches_itself(&mut lab).await?;
    limits_keep_their_order(&mut lab).await?;
    queues_count_what_their_lists_show(&mut lab).await?;
    erasure_takes_every_trace(&mut lab).await
}

/// US2, 043-control-orders/SR-005.
async fn sites_decide_what_can_be_limited(lab: &mut Lab) -> Result<()> {
    let bare = lab.site(1, Installation::at("P1", &[])).await?;
    let refused = async |lab: &mut Lab, to, request: Request| {
        let error = lab.admin.submit_limit("refused", to, None, request).await;
        error.unwrap_err().to_string()
    };
    assert!(
        refused(lab, bare, consumption(4200))
            .await
            .contains("no control path")
    );
    let relays = Installation {
        control_path: Some(ControlPath::Direct),
        relay_contacts: true,
        ..Installation::at("P1", &[])
    };
    assert!(lab.admin.bind_installation(bare, relays).await.is_err());
    let zero = Installation {
        control_path: Some(ControlPath::Direct),
        zero_feed_in_since: Some("2026-05-01".into()),
        ..Installation::at("P1", &[])
    };
    lab.admin.bind_installation(bare, zero).await?;
    assert!(
        refused(lab, bare, request(Direction::Production, 0))
            .await
            .contains("feeds nothing in")
    );
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM gwad.jobs")
        .fetch_one(&mut lab.admin.db)
        .await?;
    assert_eq!(stored, 0);

    // A repeat returns the order; the same reference for another limit does not.
    let first = lab
        .admin
        .submit_limit("repeat", bare, None, consumption(4200))
        .await?;
    let again = lab
        .admin
        .submit_limit("repeat", bare, None, consumption(4200))
        .await?;
    assert_eq!(first, again);
    assert_eq!(first.limit.unwrap().control_path, ControlPath::Direct);
    let other = lab
        .admin
        .submit_limit("repeat", bare, None, consumption(4300))
        .await;
    assert!(other.unwrap_err().is::<Reused>());

    // A successor asks for the same.
    commission(&mut lab.admin, bare, [99; 32], "limit-1-renewed").await?;
    let successor = lab.admin.supersede(first.id, 2, "renewed").await?;
    assert_eq!(successor.limit.unwrap().request, consumption(4200));
    Ok(())
}

/// US1, US3, US4, SC-003.
async fn evidence_and_ends_are_reported_once(lab: &mut Lab) -> Result<()> {
    let site = |point: &str| Installation {
        control_path: Some(ControlPath::Box),
        ..Installation::at(point, &[])
    };
    let home = lab.site(2, site("P2")).await?;
    let start = now();

    let first = lab
        .run("a", home, consumption(4200), answer(10, start, Some(true)))
        .await?;
    assert_eq!(first.state, State::Completed);
    assert_eq!(first.limit.as_ref().unwrap().ends_at, Some(start + 61));

    // Another direction leaves it alone; the same direction replaces it.
    lab.run(
        "b",
        home,
        request(Direction::Production, 0),
        answer(12, start, Some(true)),
    )
    .await?;
    let second = lab
        .run(
            "c",
            home,
            consumption(3000),
            answer(14, start + 5, Some(true)),
        )
        .await?;
    let ended = lab.admin.get(first.id).await?.limit.unwrap();
    assert_eq!(
        (ended.end_reason.as_deref(), ended.ended_at),
        (Some("replaced"), Some(start + 6))
    );

    // A refused one changes nothing; lifting ends the running one and has no end itself.
    let refused = lab
        .run(
            "d",
            home,
            consumption(1),
            answer(16, start + 7, Some(false)),
        )
        .await?;
    assert_eq!(refused.state, State::Failed(Some("BSI.12021.1".parse()?)));
    let lift = Request {
        limit: Limit::new(Direction::Consumption, None, None)?,
        test: false,
    };
    let lifted = lab
        .run("e", home, lift, answer(18, start + 9, Some(true)))
        .await?;
    assert_eq!(lifted.limit.unwrap().ends_at, None);
    assert_eq!(lab.admin.end_due_limits().await?, 0);

    // A test that nobody answers, and one the gateway refuses.
    let test = Request {
        test: true,
        ..consumption(4200)
    };
    let silent = lab.run("f", home, test, answer(20, start, None)).await?;
    assert_eq!(silent.state, State::Failed(Some("BSI.12020.0".parse()?)));
    let refusal = Refusal::malformed();
    let turned_down = lab.run("g", home, test, Outcome::Refused(refusal)).await?;

    // An hour-old limit is over; the sweep says so once.
    let old = lab
        .run(
            "h",
            home,
            consumption(4200),
            answer(22, start - 3600, Some(true)),
        )
        .await?;
    assert_eq!(lab.admin.end_due_limits().await?, 1);
    assert_eq!(lab.admin.end_due_limits().await?, 0);
    let old = lab.admin.get(old.id).await?.limit.unwrap();
    assert_eq!(old.end_reason.as_deref(), Some("expired"));
    assert_eq!(old.ended_at, old.ends_at);

    let events = lab.events().await?;
    let of = |order: i64| -> Vec<(&str, &Value)> {
        events
            .iter()
            .filter(|(_, id, _)| *id == order)
            .map(|(name, _, data)| (name.as_str(), data))
            .collect()
    };
    let names = |order| of(order).iter().map(|(name, _)| *name).collect::<Vec<_>>();
    assert_eq!(names(first.id), ["limit.confirmed", "limit.ended"]);
    assert_eq!(names(second.id), ["limit.confirmed", "limit.ended"]);
    assert_eq!(of(second.id)[1].1["reason"], "lifted");
    assert_eq!(of(second.id)[1].1["basis"], "observed");
    assert_eq!(names(refused.id), ["limit.failed"]);
    assert_eq!(of(refused.id)[0].1["reason"], "device-refused");
    assert_eq!(names(silent.id), ["limit.failed", "control-path.tested"]);
    assert_eq!(of(silent.id)[1].1["reason"], "unanswered");
    let last = of(turned_down.id);
    assert_eq!(last[0].1["reason"], "gateway-refused");
    assert_eq!(last[0].1["refusal"], "FNN.16004.1");
    assert_eq!(last[1].1["result"], "failed");
    assert!(last[1].1.get("evidence").is_none());
    Ok(())
}

/// 043-control-orders/SR-001, 043-control-orders/SR-004.
async fn only_an_accounts_own_limit_dispatches_itself(lab: &mut Lab) -> Result<()> {
    let listeners = LISTENERS.map(String::from);
    let boxed = |point: &str| Installation {
        control_path: Some(ControlPath::Box),
        ..Installation::at(point, &[])
    };
    let home = lab.site(3, boxed("P3")).await?;
    let foreign = lab.site(4, boxed("P4")).await?;
    let (mut platform, _) = lab.account("mako", home).await?;

    // Another kind, a person's limit, a site outside the assignment, a supersession.
    let read = platform
        .submit("state", home, None, Kind::State, None)
        .await?;
    let theirs = lab
        .admin
        .submit_limit("theirs", home, None, consumption(4200))
        .await?;
    for id in [read.id, theirs.id] {
        let admission = platform.accept_dispatch(id, 0, &listeners).await?;
        assert!(matches!(admission, Admission::Forbidden));
    }
    let outside = platform
        .submit_limit("outside", foreign, None, consumption(4200))
        .await;
    assert_eq!(
        outside.unwrap_err().to_string(),
        "unknown gateway recipient"
    );
    assert!(platform.supersede(theirs.id, 2, "no").await.is_err());

    // Its own limit, once.
    let own = platform
        .submit_limit("own", home, None, consumption(4200))
        .await?;
    for _ in 0..2 {
        let admission = platform.accept_dispatch(own.id, 0, &listeners).await?;
        assert!(matches!(admission, Admission::Accepted(r) if r.number == 1));
    }
    let more = platform.accept_dispatch(own.id, 1, &listeners).await?;
    assert!(matches!(more, Admission::Forbidden));

    // It is the next candidate among older reads, wherever the sweep stands.
    let token = lab.admin.grant("dispatcher", true, None).await?;
    let person = Store::authenticate(&mut lab.admin.db, &token)
        .await?
        .unwrap();
    let mut desk = Store::connect(&lab.url).await?.acting_as(&person);
    let admission = desk.accept_dispatch(read.id, 0, &listeners).await?;
    assert!(matches!(admission, Admission::Accepted(_)));
    let mut limits = desk.due_receipts(None, &[], false, true).await?;
    assert_eq!(limits.iter().map(|c| c.job).collect::<Vec<_>>(), [own.id]);

    // A grant revoked before the claim stops it, and the platform's order ends.
    let candidate = limits.pop().unwrap();
    lab.admin.revoke_account("mako").await?;
    let mut claimant = Store::connect(&lab.url).await?;
    assert!(claimant.lock_candidate(&candidate).await?);
    lab.clock += 1;
    let mut worker = claimant.receipt_worker(&candidate);
    assert_eq!(worker.claim(true, lab.clock).await?, None);
    assert_eq!(worker.get().await?.state, State::Failed(None));
    drop(worker);

    // An exhausted dispatch ends the order too; a stopped read stays pending.
    let lost = desk
        .submit_limit("lost", foreign, None, consumption(4200))
        .await?;
    assert!(matches!(
        desk.accept_dispatch(lost.id, 0, &listeners).await?,
        Admission::Accepted(_)
    ));
    let candidate = desk
        .due_receipts(None, &[], false, true)
        .await?
        .pop()
        .unwrap();
    let mut claimant = Store::connect(&lab.url).await?;
    assert!(claimant.lock_candidate(&candidate).await?);
    let mut worker = claimant.receipt_worker(&candidate);
    lab.clock += 1;
    assert_eq!(worker.claim(true, lab.clock).await?, Some(lab.clock));
    worker.failed_attempt(true).await?;
    assert_eq!(worker.get().await?.state, State::Failed(None));
    let reasons: Vec<Value> = lab
        .events()
        .await?
        .into_iter()
        .filter(|(_, id, _)| [own.id, lost.id].contains(id))
        .map(|(_, _, data)| data["reason"].clone())
        .collect();
    assert_eq!(reasons, ["undelivered", "undelivered"]);
    Ok(())
}

/// 043-control-orders/SR-002: a limit waits for the answer to the one before it,
/// and a retry never sends one that a later limit replaced.
async fn limits_keep_their_order(lab: &mut Lab) -> Result<()> {
    let listeners = LISTENERS.map(String::from);
    let site = Installation {
        control_path: Some(ControlPath::Box),
        ..Installation::at("P6", &[])
    };
    let home = lab.site(6, site).await?;
    let token = lab.admin.grant("orderly", true, None).await?;
    let person = Store::authenticate(&mut lab.admin.db, &token)
        .await?
        .unwrap();
    let mut desk = Store::connect(&lab.url).await?.acting_as(&person);
    let mut orders = Vec::new();
    for (key, watts) in [("older", 4200), ("newer", 4200)] {
        let order = desk
            .submit_limit(key, home, None, consumption(watts))
            .await?;
        let admission = desk.accept_dispatch(order.id, 0, &listeners).await?;
        assert!(matches!(admission, Admission::Accepted(_)));
        orders.push(order.id);
    }
    let candidates = desk.due_receipts(None, &[], false, true).await?;
    assert_eq!(candidates.iter().map(|c| c.job).collect::<Vec<_>>(), orders);
    // A claim of each, on a session of its own.
    let claim = async |lab: &mut Lab, index: usize| -> Result<(Worker, Option<i64>)> {
        sqlx::query(
            "UPDATE gwad.dispatch_receipts SET next_eligible_at=clock_timestamp()
             WHERE job_id=$1 AND next_eligible_at IS NOT NULL",
        )
        .bind(orders[index])
        .execute(&mut lab.admin.db)
        .await?;
        lab.clock += 1;
        let mut store = Store::connect(&lab.url).await?;
        while !store.lock_candidate(&candidates[index]).await? {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut worker = store.receipt_worker(&candidates[index]);
        let claimed = worker.claim(true, lab.clock).await?;
        Ok((worker, claimed))
    };

    let (mut older, claimed) = claim(lab, 0).await?;
    assert!(claimed.is_some());
    let sent = Position {
        next: 0,
        evidence_from: Some(7),
    };
    older.keep_position(&sent).await?;
    older.failed_attempt(false).await?;
    assert_eq!(older.log_start(Kind::Limit).await?, sent);
    drop(older);
    let (newer, claimed) = claim(lab, 1).await?;
    assert_eq!(claimed, None);
    drop(newer);

    // Had the older one not been sent, the newer goes first and the retry stops.
    sqlx::query("UPDATE gwad.limits SET evidence_from=NULL WHERE job_id=$1")
        .bind(orders[0])
        .execute(&mut lab.admin.db)
        .await?;
    let (mut newer, claimed) = claim(lab, 1).await?;
    assert!(claimed.is_some());
    newer.finish(answer(40, now(), Some(true))).await?;
    drop(newer);
    let (mut older, claimed) = claim(lab, 0).await?;
    assert_eq!(claimed, None);
    assert_eq!(older.get().await?.state, State::Failed(None));
    let reason: String =
        sqlx::query_scalar("SELECT reason FROM gwad.dispatch_receipts WHERE job_id=$1")
            .bind(orders[0])
            .fetch_one(&mut lab.admin.db)
            .await?;
    assert_eq!(reason, "overtaken");
    Ok(())
}

/// Every count is the length of the list its filters give, within the caller's assignments.
async fn queues_count_what_their_lists_show(lab: &mut Lab) -> Result<()> {
    let day_ago = now() - 86_400;
    let filter = |state, dispatch_state| OrderFilter {
        kind: None,
        state,
        dispatch_state,
        recipient: None,
        pin: None,
        search: None,
        settled_after: None,
        in_force: false,
    };
    let filters = || {
        [
            filter(Some("pending"), Some("none")),
            filter(Some("pending"), Some("stopped")),
            OrderFilter {
                settled_after: Some(day_ago),
                ..filter(Some("failed"), None)
            },
            OrderFilter {
                in_force: true,
                ..filter(None, None)
            },
        ]
    };
    lab.run(
        "holds",
        lab.recipient,
        request(Direction::Production, 0),
        answer(60, now(), Some(true)),
    )
    .await?;
    let token = lab
        .admin
        .grant("narrow", false, Some(vec![lab.recipient.to_vec()]))
        .await?;
    let person = Store::authenticate(&mut lab.admin.db, &token)
        .await?
        .unwrap();
    let narrow = Store::connect(&lab.url).await?.acting_as(&person);
    // How a list asks for what is visible changes its speed, never its rows.
    for row_by_row in [true, false] {
        let mut q = sqlx::QueryBuilder::new("SELECT g.recipient FROM gwad.gateways g WHERE TRUE");
        let seen: Vec<Vec<u8>> = q
            .push(crate::store::queue::visible(row_by_row))
            .push_bind(narrow.credential.clone())
            .push(")")
            .build_query_scalar()
            .fetch_all(&mut lab.admin.db)
            .await?;
        assert_eq!(seen, [lab.recipient.to_vec()]);
    }
    let whole = Store::connect(&lab.url).await?;
    let mut totals = Vec::new();
    for mut store in [narrow, whole] {
        let q = store.queues().await?;
        let counts = [q.to_dispatch, q.stopped, q.failed, q.in_force];
        for (count, filter) in counts.into_iter().zip(filters()) {
            let listed = store.page(filter, None, None).await?.jobs.len();
            assert_eq!(count, i64::try_from(listed)?);
        }
        assert_eq!((q.alarm, q.clock, q.certificate), (0, 0, 0));
        totals.push(q);
    }
    assert_eq!(totals[0].in_force, 2);
    assert_eq!(totals[0].silent, 0);
    assert!(totals[1].to_dispatch > totals[0].to_dispatch);
    assert!(totals[1].failed > totals[0].failed && totals[1].silent > 0);

    // What a caller knows of a household finds its gateway and its orders.
    let found = lab
        .admin
        .gateways("P6", None, &Default::default(), None)
        .await?;
    assert_eq!(found.gateways.len(), 1);
    for search in ["P6", "holds"] {
        let page = lab
            .admin
            .page(
                OrderFilter {
                    search: Some(search),
                    ..filter(None, None)
                },
                None,
                None,
            )
            .await?;
        assert!(
            page.jobs
                .iter()
                .all(|j| j.recipient == found.gateways[0].recipient)
        );
        assert!(!page.jobs.is_empty(), "{search}");
    }
    Ok(())
}

/// 043-control-orders/SR-003.
async fn erasure_takes_every_trace(lab: &mut Lab) -> Result<()> {
    let site = Installation {
        control_path: Some(ControlPath::Box),
        ..Installation::at("P5", &[])
    };
    let home = lab.site(5, site).await?;
    let test = Request {
        test: true,
        ..consumption(4200)
    };
    // Confirmed an hour ago, so its end is due but not reported yet.
    let running = lab
        .run("erased", home, test, answer(30, now() - 3600, Some(true)))
        .await?;
    let waiting = lab
        .admin
        .submit_limit("waiting", home, None, consumption(1000))
        .await?;
    let mut tx = lab.admin.db.begin().await?;
    outbox::erase(
        &mut tx,
        &[Reference {
            kind: "metering-point".into(),
            id: "P5".into(),
            scheme: None,
        }],
        &Erasure {
            basis: "request",
            client_reference: None,
            cause: None,
            actor: crate::events::Actor::user("local-cli"),
        },
    )
    .await?;
    tx.commit().await?;
    assert_eq!(lab.admin.end_due_limits().await?, 0);
    for order in [running.id, waiting.id] {
        let job = lab.admin.get(order).await?;
        assert!(job.erased && job.limit.is_none() && job.metering_point.is_none());
    }
    // A later read of the log brings nothing of the household back.
    let gateway: i64 = sqlx::query_scalar("SELECT id FROM gwad.gateways WHERE recipient=$1")
        .bind(home.as_slice())
        .fetch_one(&mut lab.admin.db)
        .await?;
    let mut entries = Vec::new();
    for (record, at) in [(50, now() - 60), (51, now() + 3600)] {
        let timestamp = crate::events::instant(at)?;
        entries.push(LogEntry {
            timestamp,
            ..entry(record, SENT, 0)
        });
    }
    let entries = crate::store::management::stored(entries)?;
    crate::store::management::store_log(&mut lab.admin.db, gateway, "system", &entries, &[])
        .await?;
    let kept: Vec<i32> = sqlx::query_scalar(
        "SELECT jsonb_array_length(arguments) FROM gwad.gateway_log
         WHERE gateway_id=$1 AND sequence>=50 ORDER BY sequence",
    )
    .bind(gateway)
    .fetch_all(&mut lab.admin.db)
    .await?;
    assert_eq!(kept, [0, 2]);
    // The waiting one can no longer be sent, and nothing reports that.
    let mut tx = lab.admin.db.begin().await?;
    limit::undelivered(&mut tx, waiting.id).await?;
    tx.commit().await?;
    let events = lab.events().await?;
    assert!(
        events
            .iter()
            .all(|(_, id, _)| *id != running.id && *id != waiting.id)
    );
    Ok(())
}

/// A gateway that answers one exchange from `log` and appends `after` once it
/// took the limit. Returns its log and the limits it took.
async fn gateway(
    mut stream: tokio::io::DuplexStream,
    mut log: Vec<LogEntry>,
    after: Vec<LogEntry>,
) -> (Vec<LogEntry>, usize) {
    let device = logical_device(&smgw_wan::FIXTURE_RECIPIENT);
    let mut taken = 0;
    while let Ok(incoming) = read_order(&mut stream).await {
        match incoming {
            Incoming::Read(target) => {
                let from: u64 = target.rsplit_once('=').unwrap().1.parse().unwrap();
                let page = Log {
                    entries: log.iter().filter(|e| e.record >= from).cloned().collect(),
                    signed: false,
                };
                let body = encode::log(&page, Object::SystemLog, &device).unwrap();
                write_object(&mut stream, &body).await.unwrap();
            }
            Incoming::Order(order @ Trigger::Limit(_)) => {
                taken += 1;
                log.extend(after.iter().cloned());
                write_answer(&mut stream, Some(&order), &Answer::Accepted)
                    .await
                    .unwrap();
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    (log, taken)
}

fn entry(record: u64, event: u32, sub_event: u32) -> LogEntry {
    LogEntry {
        timestamp: "2026-12-23T10:00:00Z".into(),
        record,
        version: 1,
        vendor: VENDOR.into(),
        event,
        sub_event,
        repetitions: None,
        arguments: vec!["ship".into(), "4200".into()],
    }
}

/// One exchange of a 4200 W limit, the gateway's log after it and the limits it took.
async fn exchange(
    log: Vec<LogEntry>,
    after: Vec<LogEntry>,
    position: &mut Position,
) -> (std::io::Result<Outcome>, Vec<LogEntry>, usize) {
    let device = logical_device(&smgw_wan::FIXTURE_RECIPIENT);
    let (mut desk, gw) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(gateway(gw, log, after));
    let limit = consumption(4200).limit;
    let outcome = crate::store::management::limit(&mut desk, &limit, &device, position).await;
    drop(desk);
    let (log, taken) = task.await.unwrap();
    (outcome, log, taken)
}

/// 043-control-orders/SR-002: what the log held before the order never confirms it.
#[tokio::test(start_paused = true)]
async fn an_older_confirmation_is_no_evidence() -> Result<()> {
    let old = vec![entry(1, SENT, 0), entry(2, ANSWERED, 0)];
    let mut position = Position::default();
    let after = vec![entry(3, SENT, 0), entry(4, ANSWERED, 0)];
    let (outcome, ..) = exchange(old.clone(), after, &mut position).await;
    let Outcome::Limit { entries, evidence } = outcome? else {
        panic!("expected evidence");
    };
    assert_eq!((entries.len(), evidence.sent.record), (4, 3));
    let answered = evidence.answered.map(|(yes, m)| (yes, m.record));
    assert_eq!(answered, Some((true, 4)));
    // A gateway that logs nothing proved nothing.
    let (outcome, ..) = exchange(old, Vec::new(), &mut Position::default()).await;
    let error = outcome.err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    Ok(())
}

/// 043-control-orders/SR-002: a limit whose answer is late is read, not sent again.
#[tokio::test(start_paused = true)]
async fn a_late_answer_is_read_by_the_next_exchange() -> Result<()> {
    let old = vec![entry(1, SENT, 0), entry(2, ANSWERED, 0)];
    let mut position = Position::default();
    let (outcome, log, taken) = exchange(old, vec![entry(3, SENT, 0)], &mut position).await;
    let error = outcome.err().unwrap();
    assert_eq!((error.kind(), taken), (std::io::ErrorKind::TimedOut, 1));
    assert_eq!(position.evidence_from, Some(3));

    // Another order stored the log up to the sent entry in between.
    position.next = 4;
    let late = [&log[..], &[entry(4, ANSWERED, 0)]].concat();
    for (log, answered, stored) in [(late, Some((true, 4)), 1), (log, None, 0)] {
        let (outcome, _, taken) = exchange(log, Vec::new(), &mut position.clone()).await;
        let Outcome::Limit { entries, evidence } = outcome? else {
            panic!("expected evidence");
        };
        assert_eq!((taken, evidence.sent.record), (0, 3));
        assert_eq!(evidence.answered.map(|(yes, m)| (yes, m.record)), answered);
        assert_eq!(entries.len(), stored);
    }
    Ok(())
}
