//! Bounded execution of operator-approved orders on the process's commissioned callbacks.
use super::{
    Result, commissioned,
    store::{Candidate, Store, Worker, management},
};
use smgw_wan::gwa::CallbackListener;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::oneshot,
    task::{Id, JoinHandle, JoinSet},
};

type Listeners = Arc<BTreeMap<SocketAddr, CallbackListener>>;
/// Exchanges at a time.
const SLOTS: usize = 5;
/// Of these, the ones reads and deliveries may take; the last is for a limit,
/// which has minutes while a read has all day.
const ROUTINE_SLOTS: usize = SLOTS - 1;

pub(super) struct Supervisor {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

pub(super) fn start(listeners: Listeners) -> Supervisor {
    let (stop, rx) = oneshot::channel();
    Supervisor {
        stop,
        task: tokio::spawn(supervise(listeners, rx)),
    }
}

impl Supervisor {
    pub(super) async fn shutdown(self) {
        let _ = self.stop.send(());
        if let Err(e) = self.task.await {
            eprintln!("gwad: dispatch supervisor stopped: {e}")
        }
    }
}

pub(super) async fn shutdown_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! { result=tokio::signal::ctrl_c()=>result, _=terminate.recv()=>Ok(()) }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn execute(mut worker: Worker, listeners: Listeners) -> Result<()> {
    let job = worker.get().await?;
    let target = match worker.target(&job).await {
        Ok(route) if listeners.contains_key(&route.callback) => commissioned(&job, &route)
            .ok()
            .map(|gateway| (route, gateway)),
        Err(e) if e.is::<sqlx::Error>() => return Err(e),
        _ => None,
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let Some(timestamp) = worker.claim(target.is_some(), now).await? else {
        return Ok(());
    };
    let (route, gateway) = target.ok_or("receipt reserved without a commissioned target")?;
    let mut position = worker.log_start(job.kind).await?;
    let exchange = gateway.exchange(
        &listeners[&route.callback],
        route.wakeup,
        timestamp,
        async |tls| management::exchange(tls, &job, &mut position).await,
    );
    match worker.guard_exchange(exchange).await? {
        Ok(outcome) => worker.finish(outcome).await,
        Err(error) => {
            worker.keep_position(&position).await?;
            let invalid = !job.kind.delivers() && error.kind() == io::ErrorKind::InvalidData;
            worker.failed_attempt(invalid).await
        }
    }
}

/// Between two looks at an empty queue.
const IDLE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Scheduler {
    connection: Option<Store>,
    cursor: Option<(String, i64, i32)>,
    active: HashMap<Id, i64>,
    calls: JoinSet<Result<()>>,
}

impl Scheduler {
    async fn connection(&mut self) -> Result<&mut Store> {
        if self.connection.is_none() {
            self.connection = Some(Store::open().await?)
        }
        Ok(self.connection.as_mut().expect("connected"))
    }

    /// End limits whose time is over, start every due limit, then resume the
    /// ordered sweep past busy recipients, even when an entire page is locked.
    async fn poll(&mut self, listeners: &Listeners) -> Result<Duration> {
        // An end that cannot be reported must not hold up the dispatches.
        if let Err(e) = self.connection().await?.end_due_limits().await {
            eprintln!("gwad: limits did not end: {e}");
        }
        let limits = self.due(None, listeners, true).await?;
        for candidate in limits {
            self.start(candidate, listeners).await?;
            if self.calls.len() == SLOTS {
                return Ok(Duration::ZERO);
            }
        }
        if self.calls.len() >= ROUTINE_SLOTS {
            return Ok(IDLE);
        }
        let cursor = self.cursor.take();
        let page = self.due(cursor.as_ref(), listeners, false).await?;
        let more = page.len() == 32;
        for candidate in page {
            self.cursor = Some((candidate.due.clone(), candidate.job, candidate.number));
            self.start(candidate, listeners).await?;
            if self.calls.len() >= ROUTINE_SLOTS {
                return Ok(Duration::ZERO);
            }
        }
        if more {
            return Ok(Duration::ZERO);
        }
        self.cursor = None;
        Ok(IDLE)
    }

    async fn due(
        &mut self,
        cursor: Option<&(String, i64, i32)>,
        listeners: &Listeners,
        limits_only: bool,
    ) -> Result<Vec<Candidate>> {
        let active: Vec<_> = self.active.values().copied().collect();
        self.connection()
            .await?
            .due_receipts(
                cursor.map(|(t, id, n)| (t.as_str(), *id, *n)),
                &active,
                listeners.is_empty(),
                limits_only,
            )
            .await
    }

    /// Run a candidate unless its gateway is busy.
    async fn start(&mut self, candidate: Candidate, listeners: &Listeners) -> Result<()> {
        if self.active.values().any(|id| *id == candidate.gateway)
            || !self.connection().await?.lock_candidate(&candidate).await?
        {
            return Ok(());
        }
        // The session holding this lock moves into the task and is never pooled or reconnected.
        let worker = self
            .connection
            .take()
            .expect("locked session")
            .receipt_worker(&candidate);
        let task = self.calls.spawn(execute(worker, listeners.clone()));
        self.active.insert(task.id(), candidate.gateway);
        Ok(())
    }
}

async fn supervise(listeners: Listeners, mut stop: oneshot::Receiver<()>) {
    let mut scheduler = Scheduler::default();
    let mut next = tokio::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => break,
            Some(joined) = scheduler.calls.join_next_with_id(), if !scheduler.calls.is_empty() => {
                let id = match joined {
                    Ok((id, result)) => {
                        if let Err(e) = result {
                            eprintln!("gwad: receipt execution interrupted: {e}");
                        }
                        id
                    }
                    Err(e) => {
                        eprintln!("gwad: receipt task interrupted: {e}");
                        e.id()
                    }
                };
                scheduler.active.remove(&id);
                next = tokio::time::Instant::now();
            }
            _ = tokio::time::sleep_until(next), if scheduler.calls.len() < SLOTS => {
                let res = tokio::select! {
                    biased;
                    _ = &mut stop => break,
                    result = scheduler.poll(&listeners) => result,
                };
                let delay = match res {
                    Ok(delay) => delay,
                    Err(e) => {
                        eprintln!("gwad: dispatch queue unavailable: {e}");
                        scheduler.connection = None;
                        scheduler.cursor = None;
                        Duration::from_secs(1)
                    }
                };
                next = tokio::time::Instant::now() + delay;
            }
        }
    }
    // Each network exchange has a 12 s deadline. Bound the entire drain, including database writes.
    let _ = tokio::time::timeout(Duration::from_secs(15), async {
        while scheduler.calls.join_next().await.is_some() {}
    })
    .await;
}

#[cfg(test)]
pub(super) async fn verify_busy_page(store: Store, expected_gateway: i64) -> Result<()> {
    let simulated = CallbackListener::bind("127.0.0.1:0".parse()?).await?;
    let listeners = Arc::new(BTreeMap::from([(simulated.local_addr(), simulated)]));
    let mut scheduler = Scheduler {
        connection: Some(store),
        ..Scheduler::default()
    };
    assert_eq!(scheduler.poll(&listeners).await?, Duration::ZERO);
    assert!(scheduler.active.is_empty());
    scheduler.poll(&listeners).await?;
    assert_eq!(
        scheduler.active.values().copied().collect::<Vec<_>>(),
        [expected_gateway]
    );
    scheduler.calls.join_next().await.unwrap()??;
    Ok(())
}
