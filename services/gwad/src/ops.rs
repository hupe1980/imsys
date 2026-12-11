//! Probes and metrics for an orchestrator, on a listener of their own (OPS-1):
//! `/livez`, `/readyz` and OpenMetrics `/metrics`. Metric names carry the
//! platform's `imsys_` prefix; the scraper's `job` label names the service.
//! They carry counts, never a gateway, metering point, employee or reading, and
//! nothing else answers there, so the desk itself stays on loopback behind its
//! credentials.
use crate::Result;
use axum::{
    Router,
    extract::{MatchedPath, Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use prometheus_client::{
    encoding::{EncodeLabelSet, text::encode},
    metrics::{
        counter::Counter,
        family::Family,
        gauge::Gauge,
        histogram::{Histogram, exponential_buckets},
        info::Info,
    },
    registry::{Registry, Unit},
};
use sqlx::PgPool;
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

/// How long a probe or a scrape waits for PostgreSQL.
const DATABASE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RequestLabels {
    route: String,
    status: u16,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RouteLabels {
    route: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct AuthenticationLabels {
    kind: &'static str,
    outcome: &'static str,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct SubscriberLabels {
    subscriber: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct BuildLabels {
    version: &'static str,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct StateLabels {
    state: &'static str,
}

type Latency = Family<RouteLabels, Histogram, fn() -> Histogram>;

/// The desk's probes and metric registry.
pub(crate) struct Ops {
    registry: Registry,
    pool: PgPool,
    /// Configured subscriber names: operator configuration, not personal data.
    subscribers: Vec<String>,
    requests: Family<RequestLabels, Counter>,
    latency: Latency,
    database_up: Gauge,
    receipts_open: Gauge,
    undelivered: Family<SubscriberLabels, Gauge>,
    gateways: Family<StateLabels, Gauge>,
    unsynchronized: Gauge,
    silent: Gauge,
    expiring: Gauge,
    alarms: Gauge,
    authentications: Family<AuthenticationLabels, Counter>,
    /// One database check at a time: concurrent probes and scrapes reuse the
    /// last result, so a flood on this listener cannot drain the pool that
    /// employee sign-in shares.
    checking: tokio::sync::Mutex<()>,
}

fn latency_histogram() -> Histogram {
    Histogram::new(exponential_buckets(0.001, 2.5, 10))
}

impl Ops {
    pub(crate) fn new(pool: PgPool, subscribers: Vec<String>, dispatch: bool) -> Arc<Self> {
        let mut registry = Registry::with_prefix("imsys");
        registry.register(
            "build",
            "The gwad version; the scraper's job label names the service",
            Info::new(BuildLabels {
                version: env!("CARGO_PKG_VERSION"),
            }),
        );
        let requests = Family::<RequestLabels, Counter>::default();
        registry.register(
            "http_server_requests",
            "API requests by route template and status",
            requests.clone(),
        );
        let latency: Latency = Family::new_with_constructor(latency_histogram);
        registry.register_with_unit(
            "http_server_request_duration",
            "API latency by route template",
            Unit::Seconds,
            latency.clone(),
        );
        let enabled: Gauge = Gauge::default();
        enabled.set(dispatch.into());
        registry.register(
            "dispatch_enabled",
            "1 when this desk owns its callback listeners and can dispatch",
            enabled,
        );
        let database_up: Gauge = Gauge::default();
        registry.register(
            "database_up",
            "1 when the last scrape reached PostgreSQL",
            database_up.clone(),
        );
        let receipts_open: Gauge = Gauge::default();
        registry.register(
            "dispatch_receipts_open",
            "Dispatch receipts queued, running or waiting to retry (at most 1000)",
            receipts_open.clone(),
        );
        let undelivered = Family::<SubscriberLabels, Gauge>::default();
        registry.register(
            "events_undelivered",
            "Events a configured subscriber has not acknowledged",
            undelivered.clone(),
        );
        let gateways = Family::<StateLabels, Gauge>::default();
        registry.register(
            "gateways",
            "Commissioned gateways, active or retired",
            gateways.clone(),
        );
        let unsynchronized: Gauge = Gauge::default();
        registry.register(
            "gateways_clock_unsynchronized",
            "Active gateways whose last state read reported an invalid clock",
            unsynchronized.clone(),
        );
        let silent: Gauge = Gauge::default();
        registry.register(
            "gateways_silent",
            "Active gateways that have not answered an order for 24 hours, or never",
            silent.clone(),
        );
        let expiring: Gauge = Gauge::default();
        registry.register(
            "gateways_certificate_expiring",
            "Active gateways whose TLS certificate expires within 90 days, or has expired",
            expiring.clone(),
        );
        let alarms: Gauge = Gauge::default();
        registry.register(
            "alarms_open",
            "Gateway alarms nobody has acknowledged",
            alarms.clone(),
        );
        let authentications = Family::<AuthenticationLabels, Counter>::default();
        registry.register(
            "authentications",
            "API authentications by kind (credential, session, account) and outcome",
            authentications.clone(),
        );
        Arc::new(Self {
            registry,
            pool,
            subscribers,
            requests,
            latency,
            database_up,
            receipts_open,
            undelivered,
            gateways,
            unsynchronized,
            silent,
            expiring,
            alarms,
            authentications,
            checking: tokio::sync::Mutex::new(()),
        })
    }

    /// Count one authentication; the labels never name a person, account or token.
    pub(crate) fn authenticated(&self, kind: &'static str, outcome: &'static str) {
        self.authentications
            .get_or_create(&AuthenticationLabels { kind, outcome })
            .inc();
    }

    async fn database(&self) -> bool {
        let Ok(_check) = self.checking.try_lock() else {
            return self.database_up.get() == 1;
        };
        let up = tokio::time::timeout(DATABASE_WAIT, sqlx::query("SELECT 1").execute(&self.pool))
            .await
            .is_ok_and(|r| r.is_ok());
        self.database_up.set(up.into());
        up
    }

    /// Refresh the database gauges; on failure keep the last values and say so.
    async fn refresh(&self) {
        let Ok(_check) = self.checking.try_lock() else {
            return;
        };
        let counts = tokio::time::timeout(DATABASE_WAIT, async {
            let open: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM gwad.dispatch_receipts
                 WHERE state IN ('queued','running','retry_wait')",
            )
            .fetch_one(&self.pool)
            .await?;
            let undelivered: Vec<(String, i64)> = sqlx::query_as(
                "SELECT s, (SELECT count(*) FROM gwad.outbox o WHERE NOT EXISTS
                   (SELECT FROM gwad.deliveries d WHERE d.subscriber=s AND d.seq=o.seq))
                 FROM unnest($1::text[]) s",
            )
            .bind(&self.subscribers)
            .fetch_all(&self.pool)
            .await?;
            let fleet: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
                "SELECT count(*) FILTER (WHERE r.active), count(*) FILTER (WHERE NOT r.active),
                   count(*) FILTER (WHERE r.active AND s.state->'clock'->>'synchronized'='false'),
                   count(*) FILTER (WHERE r.active AND (g.last_contact IS NULL OR g.last_contact < statement_timestamp()-interval '24 hours')),
                   count(*) FILTER (WHERE r.active AND r.certificate_expires < statement_timestamp()+interval '90 days'),
                   (SELECT count(*) FROM gwad.alarms WHERE acknowledged_at IS NULL)
                 FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
                 LEFT JOIN gwad.gateway_state s ON s.gateway_id=g.id",
            )
            .fetch_one(&self.pool)
            .await?;
            Ok::<_, sqlx::Error>((open, undelivered, fleet))
        })
        .await;
        match counts {
            Ok(Ok((
                open,
                undelivered,
                (active, retired, unsynchronized, silent, expiring, alarms),
            ))) => {
                self.database_up.set(1);
                self.receipts_open.set(open);
                for (state, count) in [("active", active), ("retired", retired)] {
                    self.gateways
                        .get_or_create(&StateLabels { state })
                        .set(count);
                }
                self.unsynchronized.set(unsynchronized);
                self.silent.set(silent);
                self.expiring.set(expiring);
                self.alarms.set(alarms);
                for (subscriber, count) in undelivered {
                    self.undelivered
                        .get_or_create(&SubscriberLabels { subscriber })
                        .set(count);
                }
            }
            _ => {
                self.database_up.set(0);
            }
        }
    }

    fn exposition(&self) -> std::result::Result<String, std::fmt::Error> {
        let mut text = String::new();
        encode(&mut text, &self.registry)?;
        Ok(text)
    }

    fn router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/livez", get(|| async { "ok\n" }))
            .route(
                "/readyz",
                get(async |State(ops): State<Arc<Self>>| {
                    if ops.database().await {
                        (StatusCode::OK, "ready\n")
                    } else {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "not ready: database unavailable\n",
                        )
                    }
                }),
            )
            .route(
                "/metrics",
                get(async |State(ops): State<Arc<Self>>| {
                    ops.refresh().await;
                    match ops.exposition() {
                        Ok(text) => (
                            [(
                                header::CONTENT_TYPE,
                                "application/openmetrics-text; version=1.0.0; charset=utf-8",
                            )],
                            text,
                        )
                            .into_response(),
                        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    }
                }),
            )
            .with_state(self)
    }
}

/// Bind the operations listener and serve it in the background.
pub(crate) async fn listen(address: SocketAddr, ops: Arc<Ops>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("OPS http://{}/metrics", listener.local_addr()?);
    let app = ops.router();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("gwad: operations listener stopped: {e}");
        }
    });
    Ok(())
}

/// Count each API request and its latency by route template and status. The
/// template (`/api/v1/orders/{id}`) is the only label, never the raw path.
pub(crate) async fn track(State(ops): State<Arc<Ops>>, req: Request, next: Next) -> Response {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_owned();
    let started = Instant::now();
    let response = next.run(req).await;
    ops.latency
        .get_or_create(&RouteLabels {
            route: route.clone(),
        })
        .observe(started.elapsed().as_secs_f64());
    ops.requests
        .get_or_create(&RequestLabels {
            route,
            status: response.status().as_u16(),
        })
        .inc();
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, middleware, routing::get};
    use tower::ServiceExt;

    fn ops() -> Arc<Ops> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/unused")
            .unwrap();
        Ops::new(pool, vec!["meterstore".into()], true)
    }

    async fn fetch(app: &Router, path: &str) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn probes_answer_and_nothing_else_does() {
        let app = ops().router();
        assert_eq!(fetch(&app, "/livez").await, (StatusCode::OK, "ok\n".into()));
        assert_eq!(
            fetch(&app, "/readyz").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        for path in ["/", "/api/v1/orders", "/api/v1/openapi.json"] {
            assert_eq!(fetch(&app, path).await.0, StatusCode::NOT_FOUND, "{path}");
        }
        let (status, text) = fetch(&app, "/metrics").await;
        assert_eq!(status, StatusCode::OK);
        for line in [
            "imsys_build_info{version=",
            "imsys_dispatch_enabled 1",
            "imsys_database_up 0",
            "# EOF",
        ] {
            assert!(text.contains(line), "{line} missing in\n{text}");
        }
    }

    #[tokio::test]
    async fn concurrent_checks_share_one_database_attempt() {
        let ops = ops();
        let held = ops.checking.lock().await;
        // While a check is running, others answer from the last result at once.
        let started = Instant::now();
        assert!(!ops.database().await);
        ops.refresh().await;
        assert!(started.elapsed() < Duration::from_millis(100));
        drop(held);
    }

    #[tokio::test]
    async fn requests_are_labelled_by_template_never_by_path() {
        let ops = ops();
        let api = Router::new()
            .route("/api/v1/orders/{id}", get(|| async { "order" }))
            .route_layer(middleware::from_fn_with_state(ops.clone(), track));
        for id in [
            "1",
            "0e5453540000000001",
            "DE0001234567890123456789012345678",
        ] {
            fetch(&api, &format!("/api/v1/orders/{id}")).await;
        }
        let (_, text) = fetch(&ops.router(), "/metrics").await;
        assert!(text.contains(
            r#"imsys_http_server_requests_total{route="/api/v1/orders/{id}",status="200"} 3"#
        ));
        assert!(text.contains(
            "imsys_http_server_request_duration_seconds_count{route=\"/api/v1/orders/{id}\"} 3"
        ));
        for private in ["0e5453540000000001", "DE0001234567890123456789012345678"] {
            assert!(!text.contains(private), "{private} leaked into metrics");
        }
    }
}
