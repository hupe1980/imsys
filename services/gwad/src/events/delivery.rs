//! At-least-once, in-order delivery of the outbox to each configured subscriber.
//!
//! Each subscriber gets its oldest unacknowledged event, signed with its own
//! Standard Webhooks key (SR-005), and nothing newer until that one is
//! acknowledged with a 2xx. A failure backs off from one second to a minute.
use super::{config::Events, config::Subscriber, envelope, store};
use crate::{Result, store::Store};
use reqwest::{Client, header::CONTENT_TYPE};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::oneshot, task::JoinHandle, time::Instant};

pub(crate) const MEDIA_TYPE: &str = "application/cloudevents+json";
const IDLE: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const PRUNE_EVERY: Duration = Duration::from_secs(600);

pub(crate) struct Delivery {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Delivery {
    pub(crate) async fn shutdown(self) {
        let _ = self.stop.send(());
        if let Err(e) = self.task.await {
            eprintln!("gwad: event delivery stopped: {e}");
        }
    }
}

pub(crate) fn client(subscriber: &Subscriber) -> Result<Client> {
    // One TLS backend for the whole process, the stack's aws-lc-rs (sqlx links it
    // too); it negotiates hybrid ML-KEM, which rustls deprecated ring for lacking.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(3));
    if let Some(pem) = &subscriber.ca {
        // A configured CA is the subscriber's only trust anchor.
        builder = builder
            .tls_certs_only([reqwest::Certificate::from_pem(pem)
                .map_err(|_| "invalid subscriber trust anchor")?]);
    }
    Ok(builder
        .build()
        .map_err(|_| "cannot initialize event delivery transport")?)
}

/// Sign and post one event. `Ok(true)` means the subscriber acknowledged it.
pub(crate) async fn post(
    client: &Client,
    subscriber: &Subscriber,
    id: &str,
    body: &[u8],
) -> Result<bool> {
    let now: i64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let signature = subscriber
        .key
        .webhook()
        .sign(id, now, body)
        .map_err(|_| "cannot sign the event")?;
    let response = client
        .post(subscriber.url.clone())
        .header(CONTENT_TYPE, MEDIA_TYPE)
        .header(standardwebhooks::HEADER_WEBHOOK_ID, id)
        .header(standardwebhooks::HEADER_WEBHOOK_TIMESTAMP, now.to_string())
        .header(standardwebhooks::HEADER_WEBHOOK_SIGNATURE, signature)
        .body(body.to_vec())
        .send()
        .await;
    Ok(matches!(response, Ok(r) if r.status().is_success()))
}

struct Peer {
    client: Client,
    due: Instant,
    backoff: Duration,
}

/// Deliver until stopped. Returns the delay before the next sweep.
async fn sweep(
    db: &mut Store,
    events: &Events,
    peers: &mut HashMap<String, Peer>,
) -> Result<Duration> {
    let mut next = IDLE;
    for subscriber in &events.subscribers {
        let peer = peers
            .get_mut(&subscriber.name)
            .expect("peer per subscriber");
        let now = Instant::now();
        if peer.due > now {
            next = next.min(peer.due - now);
            continue;
        }
        let Some(row) = store::next_pending(db.connection(), &subscriber.name).await? else {
            continue;
        };
        let body = serde_json::to_vec(&envelope(&events.source, &row)?)?;
        if post(&peer.client, subscriber, &row.fact.id, &body).await? {
            store::acknowledge(db.connection(), &subscriber.name, row.seq).await?;
            peer.backoff = Duration::ZERO;
            next = Duration::ZERO;
        } else {
            peer.backoff = (peer.backoff * 2).clamp(Duration::from_secs(1), MAX_BACKOFF);
            peer.due = Instant::now() + peer.backoff;
            eprintln!(
                "gwad: subscriber {} did not acknowledge {}; retrying in {}s",
                subscriber.name,
                row.fact.id,
                peer.backoff.as_secs()
            );
        }
    }
    Ok(next)
}

pub(crate) fn start(events: Arc<Events>) -> Result<Delivery> {
    let mut peers = HashMap::new();
    for subscriber in &events.subscribers {
        peers.insert(
            subscriber.name.clone(),
            Peer {
                client: client(subscriber)?,
                due: Instant::now(),
                backoff: Duration::ZERO,
            },
        );
    }
    let names: Vec<String> = events.subscribers.iter().map(|s| s.name.clone()).collect();
    let (stop, mut rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut db: Option<Store> = None;
        let mut pruned = Instant::now() - PRUNE_EVERY;
        loop {
            let delay = async {
                if db.is_none() {
                    db = Some(Store::open().await?);
                }
                let store = db.as_mut().expect("connected");
                if pruned.elapsed() >= PRUNE_EVERY {
                    store::prune(store.connection(), &names).await?;
                    pruned = Instant::now();
                }
                sweep(store, &events, &mut peers).await
            };
            let delay = tokio::select! {
                biased;
                _ = &mut rx => break,
                result = delay => result.unwrap_or_else(|e| {
                    eprintln!("gwad: event outbox unavailable: {e}");
                    db = None;
                    Duration::from_secs(1)
                }),
            };
            tokio::select! {
                biased;
                _ = &mut rx => break,
                () = tokio::time::sleep(delay) => {}
            }
        }
    });
    Ok(Delivery { stop, task })
}
