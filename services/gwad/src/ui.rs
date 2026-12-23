//! The desk's REST API under `/api/v1`, described by the published OpenAPI
//! document, and the listener that serves it with the built desk.
use super::{
    Result, background,
    ops::{self, Ops},
    store::{
        Job, Kind, Reused, State as JobState, Store,
        inventory::HealthFilter,
        limit::{self, ControlPath, Failure},
        queue::{DISPATCH_STATES, OrderFilter, STATES},
        receipts::Admission,
        valid_reference,
    },
};
use super::{
    commission::Provisioning,
    store::{access::Operator, accounts::Client},
    workforce::{self, Workforce},
};
use axum::{
    Extension, Json, Router,
    extract::{MatchedPath, Path, Query, Request, State, rejection::JsonRejection},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use gwa_service::oauth::{
    AccessTokens as Tokens, Refused, ResourceDescription, bearer_challenge, challenge,
};
use gwa_service::{ApiError, Desk, DeskFiles, invalid, problem, unavailable};
use serde::Deserialize;
use serde_json::{Value, json};
use smgw_wan::{ProfileWindow, control::Limit, parse_recipient};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, sync::Arc};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

type BoundCallbacks = Arc<Vec<String>>;
type Reply = std::result::Result<Json<Value>, ApiError>;

/// The published contract, served as it is on the site.
pub(crate) const OPENAPI: &str = include_str!("../../../schemas/api/v1/openapi.json");
/// Where the API is mounted; the OpenAPI document's server URL.
const BASE: &str = "/api/v1";

/// Every path `/api/v1` serves and its methods. The OpenAPI document must list
/// exactly these (tested below), so the contract and the router cannot drift.
fn operations() -> [(&'static str, MethodRouter<BoundCallbacks>); 13] {
    [
        ("/orders", get(queue).post(submit)),
        ("/queues", get(queues)),
        ("/orders/{id}", get(detail)),
        ("/orders/{id}/dispatches", post(run_job)),
        ("/orders/{id}/dispatches/{number}", get(monitor)),
        ("/orders/{id}/supersede", post(rollover)),
        ("/gateways", get(gateways_page)),
        ("/gateways/{recipient}", get(gateway_detail)),
        ("/gateways/{recipient}/state", get(gateway_state)),
        ("/gateways/{recipient}/log", get(gateway_log)),
        ("/alarms/{id}/acknowledge", post(acknowledge)),
        ("/events", get(event_feed)),
        ("/session", get(session)),
    ]
}

fn api(access: DeskAccess, callbacks: BoundCallbacks, ops: Option<Arc<Ops>>) -> Router {
    let challenge = access.challenge("");
    let routes = operations()
        .into_iter()
        .fold(Router::new(), |router, (path, method)| {
            router.route(path, method)
        })
        .route_layer(middleware::from_fn_with_state(access, employee_access))
        .route_layer(middleware::from_fn_with_state(challenge, self::challenge))
        // The contract is public: the site publishes the same document.
        .route(
            "/openapi.json",
            get(|| async { ([(header::CONTENT_TYPE, "application/json")], OPENAPI) }),
        )
        .with_state(callbacks);
    let routes = match ops {
        Some(ops) => routes.route_layer(middleware::from_fn_with_state(ops, ops::track)),
        None => routes,
    };
    Router::new().nest("/v1", routes)
}

/// `gwad ui` options.
pub struct Options {
    pub address: SocketAddr,
    /// The built desk (`web/desk/dist`); without it the desk serves the API only.
    pub desk: Option<PathBuf>,
    pub ops: Option<SocketAddr>,
    /// Serve the read operations as MCP tools at `/mcp`.
    pub mcp: bool,
}

pub async fn serve(options: Options) -> Result<()> {
    let workforce = Workforce::load().await?;
    super::store::management::watched()?;
    let files = options
        .desk
        .as_deref()
        .map(DeskFiles::load)
        .transpose()
        .map_err(|e| format!("--desk: {e}"))?;
    let desk = Desk::bind(options.address)?;
    // The desk's resource identifier: the audience of a platform's token (RFC 8707).
    let resource = workforce.as_ref().map_or_else(
        || format!("http://{}", desk.address()),
        |w| w.origin().to_owned(),
    );
    let tokens = match std::env::var_os("GWAD_ACCOUNTS_CONFIG") {
        Some(path) => Some(Arc::new(
            Tokens::load(std::path::Path::new(&path), resource.clone()).await?,
        )),
        None => None,
    };
    let mut listeners = BTreeMap::new();
    let mut owns_callbacks = true;
    let provisioning = Provisioning::load()?;
    let events = provisioning.events.map(Arc::new);
    for endpoint in provisioning.listeners {
        match smgw_wan::gwa::CallbackListener::bind(endpoint).await {
            Ok(listener) => {
                listeners.insert(endpoint, listener);
            }
            Err(error) => {
                eprintln!("gwad: dispatch suspended; callback {endpoint} unavailable: {error}");
                owns_callbacks = false;
                listeners.clear();
                break;
            }
        }
    }
    let callbacks = Arc::new(
        listeners
            .values()
            .map(|l: &smgw_wan::gwa::CallbackListener| l.local_addr().to_string())
            .collect::<Vec<_>>(),
    );
    let pool = Store::authentication_pool()?;
    let ops = match options.ops {
        Some(at) => {
            let subscribers = events
                .as_ref()
                .map(|e| e.subscribers.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_default();
            let ops = Ops::new(pool.clone(), subscribers, owns_callbacks);
            ops::listen(at, ops.clone()).await?;
            Some(ops)
        }
        None => None,
    };
    let access = DeskAccess {
        pool,
        workforce: workforce.clone(),
        tokens: tokens.clone(),
        ops: ops.clone(),
    };
    let source = FeedSource(events.as_ref().map(|e| e.source.clone().into()));
    let api = api(access.clone(), callbacks, ops).layer(Extension(source));
    let agents = if options.mcp {
        let tools = crate::mcp::tools()?;
        tools.verify(&api).await?;
        let origin = workforce.as_ref().map(|w| w.origin());
        let challenge = access.challenge("/mcp");
        crate::mcp::server(tools, api.clone())
            .router(origin)
            .route_layer(middleware::from_fn_with_state(access, agent_access))
            .route_layer(middleware::from_fn_with_state(challenge, self::challenge))
    } else {
        Router::new()
    };
    let agents = agents.merge(protected_resource(&resource, tokens.as_deref()));
    let worker = owns_callbacks.then(|| background::start(Arc::new(listeners)));
    let delivery = events
        .as_ref()
        .map(|events| crate::events::delivery::start(events.clone()))
        .transpose()?;
    let (inbound_stop, inbound_stopped) = tokio::sync::oneshot::channel::<()>();
    let inbound = events
        .as_ref()
        .and_then(|e| e.inbound.map(|address| (address, e.clone())))
        .map(|(address, events)| {
            tokio::spawn(async move {
                let stopped = async move {
                    let _ = inbound_stopped.await;
                };
                if let Err(e) = crate::events::inbound::serve(address, events, stopped).await {
                    eprintln!("gwad: inbound event listener on {address} stopped: {e}");
                }
            })
        });
    let login = workforce.as_ref().map(|provider| gwa_service::Workforce {
        routes: provider.router(),
        origin: provider.origin(),
    });
    let outcome = tokio::select! {
        result = desk.serve(api, agents, files, login) => result,
        signal = background::shutdown_signal() => signal,
        () = Store::reap_expired(), if workforce.is_some() || tokens.is_some() => Err(std::io::Error::other("expired credential cleanup stopped")),
    };
    if let Some(worker) = worker {
        worker.shutdown().await;
    }
    if let Some(delivery) = delivery {
        delivery.shutdown().await;
    }
    let _ = inbound_stop.send(());
    if let Some(inbound) = inbound {
        let _ = inbound.await;
    }
    Ok(outcome?)
}

#[derive(Clone)]
struct DeskAccess {
    pool: sqlx::PgPool,
    workforce: Option<Arc<Workforce>>,
    /// Platform accounts' token issuers (D-019); `None` serves no account.
    tokens: Option<Arc<Tokens>>,
    ops: Option<Arc<Ops>>,
}

impl DeskAccess {
    /// The `WWW-Authenticate` challenge for a `401` on `path` (`""` for the API),
    /// or none when the desk takes no bearer token at all.
    fn challenge(&self, path: &str) -> Option<Arc<str>> {
        match (&self.tokens, &self.workforce) {
            (Some(tokens), _) => Some(bearer_challenge(tokens.resource(), path).into()),
            (None, None) => Some("Bearer".into()),
            (None, Some(_)) => None,
        }
    }
}

/// RFC 9728 metadata for the API and for `/mcp`.
fn protected_resource(resource: &str, tokens: Option<&Tokens>) -> Router {
    gwa_service::oauth::protected_resource(
        resource,
        tokens.into_iter().flat_map(|t| t.issuers()),
        ResourceDescription {
            name: "imsys GWA desk",
            documentation: "https://hupe1980.github.io/imsys/guide/api/",
        },
    )
}

#[derive(Clone)]
struct SessionCsrf(String);

async fn session(
    Extension(user): Extension<Operator>,
    csrf: Option<Extension<SessionCsrf>>,
) -> Json<Value> {
    Json(json!({
        "employee": user.label,
        "employee_id": user.employee,
        "authtype": if user.account { "service_account" } else { "user" },
        "writable": user.writable,
        "has_scope": user.has_scope,
        "csrf": csrf.map(|Extension(token)| token.0),
    }))
}

type Identity<'h> = std::result::Result<(Operator, Option<&'h str>), ApiError>;

/// Who the request's credential belongs to, and the session secret when the
/// desk signs in through the organization. Counted by kind and outcome.
async fn identify<'h>(access: &DeskAccess, headers: &'h HeaderMap) -> Identity<'h> {
    let (kind, identity) = authenticate(access, headers).await;
    if let Some(ops) = &access.ops {
        let outcome = match &identity {
            Ok(_) => "accepted",
            Err(e) if e.status == StatusCode::SERVICE_UNAVAILABLE => "unavailable",
            Err(_) => "refused",
        };
        ops.authenticated(kind, outcome);
    }
    identity
}

async fn authenticate<'h>(
    access: &DeskAccess,
    headers: &'h HeaderMap,
) -> (&'static str, Identity<'h>) {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    // A platform's access token is a JWT; employee credentials and sessions never are.
    if let (Some(tokens), Some(token)) = (&access.tokens, bearer.filter(|t| t.contains('.'))) {
        return ("account", account(access, tokens, token).await);
    }
    let kind = if access.workforce.is_some() {
        "session"
    } else {
        "credential"
    };
    (kind, employee(access, headers).await)
}

async fn account<'h>(access: &DeskAccess, tokens: &Tokens, token: &str) -> Identity<'h> {
    let refused = || {
        problem(
            StatusCode::UNAUTHORIZED,
            "The desk does not accept this token.",
        )
    };
    let client = match tokens.verify(token).await {
        Ok(client) => client,
        Err(Refused::KeysUnavailable) => {
            return Err(
                unavailable("The identity provider cannot be reached. Retry shortly.")
                    .retry_after(5),
            );
        }
        Err(_) => return Err(refused()),
    };
    let mut connection = access.pool.acquire().await.map_err(service_unavailable)?;
    let client = Client {
        issuer: &client.issuer,
        client_id: &client.client_id,
        expires: client.expires,
    };
    let user = Store::authenticate_account(&mut connection, token, client)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(refused)?;
    Ok((user, None))
}

async fn employee<'h>(access: &DeskAccess, headers: &'h HeaderMap) -> Identity<'h> {
    let denied = || {
        problem(
            StatusCode::UNAUTHORIZED,
            if access.workforce.is_some() {
                "Sign in to the desk to continue."
            } else {
                "Sign in with a current employee credential."
            },
        )
    };
    // Read the credential before taking a database connection, so an anonymous
    // request never waits for one.
    if let Some(auth) = &access.workforce {
        let secret = workforce::session(headers).ok_or_else(denied)?;
        let mut connection = access.pool.acquire().await.map_err(service_unavailable)?;
        let user = Store::authenticate_session(&mut connection, secret, auth.issuer())
            .await
            .map_err(service_unavailable)?
            .ok_or_else(denied)?;
        return Ok((user, Some(secret)));
    }
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(denied)?;
    let mut connection = access.pool.acquire().await.map_err(service_unavailable)?;
    let user = Store::authenticate(&mut connection, key)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(denied)?;
    Ok((user, None))
}

async fn employee_access(
    State(access): State<DeskAccess>,
    mut request: Request,
    next: Next,
) -> std::result::Result<Response, ApiError> {
    let writable_request = !matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let (user, secret) = identify(&access, request.headers()).await?;
    if let (Some(auth), Some(secret)) = (&access.workforce, secret) {
        if writable_request && !auth.allows_write(request.headers(), secret) {
            return Err(problem(
                StatusCode::FORBIDDEN,
                "Refresh the desk before trying again.",
            ));
        }
        let csrf = SessionCsrf(workforce::csrf(secret));
        request.extensions_mut().insert(csrf);
    }
    if !user.writable && writable_request {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "A dispatcher credential is required.",
        ));
    }
    // A platform places orders and reads; placing a limit also dispatches it. The
    // dispatch and supersede operations stay a person's decision (constitution P6).
    let places_order = request.method() == Method::POST
        && request
            .extensions()
            .get::<MatchedPath>()
            .is_some_and(|p| p.as_str().ends_with("/orders"));
    if user.account && writable_request && !places_order {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "A platform account reads and places orders; every other decision stays with people.",
        ));
    }
    request.extensions_mut().insert(user);
    Ok(next.run(request).await)
}

/// `/mcp` admits a signed-in viewer only. Every tool reads, and an agent
/// platform holding a dispatcher's credential could also use it on the write
/// routes, so agents get viewer credentials. Each call is authorized again as
/// its caller when the tool forwards it.
async fn agent_access(
    State(access): State<DeskAccess>,
    request: Request,
    next: Next,
) -> std::result::Result<Response, ApiError> {
    let (user, _) = identify(&access, request.headers()).await?;
    if user.writable {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "Use a viewer credential for agents; dispatch stays with people.",
        ));
    }
    Ok(next.run(request).await)
}

async fn employee_store(user: &Operator) -> std::result::Result<Store, ApiError> {
    Ok(Store::open()
        .await
        .map_err(service_unavailable)?
        .acting_as(user))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    kind: Option<String>,
    state: Option<String>,
    dispatch_state: Option<String>,
    recipient: Option<String>,
    pin: Option<String>,
    search: Option<String>,
    settled_after: Option<String>,
    #[serde(default)]
    in_force: bool,
    before: Option<i64>,
    after: Option<i64>,
}

/// A filter's RFC 3339 instant in Unix seconds.
fn filter_instant(name: &str, at: Option<&str>) -> std::result::Result<Option<i64>, ApiError> {
    at.map(|at| OffsetDateTime::parse(at, &Rfc3339).map(OffsetDateTime::unix_timestamp))
        .transpose()
        .map_err(|_| invalid(format!("{name} is an RFC 3339 instant.")))
}

async fn queues(Extension(user): Extension<Operator>) -> Reply {
    let queues = employee_store(&user)
        .await?
        .queues()
        .await
        .map_err(service_unavailable)?;
    Ok(Json(json!(queues)))
}

async fn queue(Extension(user): Extension<Operator>, Query(q): Query<Search>) -> Reply {
    if q.before.is_some() && q.after.is_some() {
        return Err(invalid("Choose a single page direction."));
    }
    if let Some(s) = q.state.as_deref()
        && !STATES.contains(&s)
    {
        return Err(invalid("Unknown order status."));
    }
    let kind = q
        .kind
        .as_deref()
        .map(|k| Kind::parse(k).ok_or_else(|| invalid("Unknown order kind.")))
        .transpose()?;
    if let Some(value) = q.dispatch_state.as_deref()
        && !DISPATCH_STATES.contains(&value)
    {
        return Err(invalid("Unknown dispatch status."));
    }
    let recipient = q
        .recipient
        .as_deref()
        .map(parse_recipient)
        .transpose()
        .map_err(invalid)?;
    if let Some(pin) = &q.pin
        && (recipient.is_none() || pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid(
            "Enter a recipient and a 64-digit SHA-256 fingerprint.",
        ));
    }
    if q.search
        .as_deref()
        .is_some_and(|s| s.is_empty() || s.len() > 256 || s.chars().any(char::is_control))
    {
        return Err(invalid("Enter a client reference or a metering point."));
    }
    let settled_after = filter_instant("settled_after", q.settled_after.as_deref())?;
    let mut store = employee_store(&user).await?;
    let page = store
        .page(
            OrderFilter {
                kind,
                state: q.state.as_deref(),
                dispatch_state: q.dispatch_state.as_deref(),
                recipient,
                pin: q.pin.as_deref(),
                search: q.search.as_deref(),
                settled_after,
                in_force: q.in_force,
            },
            q.before,
            q.after,
        )
        .await
        .map_err(service_unavailable)?;
    Ok(Json(
        json!({"orders": page.jobs, "next": page.next, "previous": page.previous}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GatewaysQuery {
    #[serde(default)]
    search: String,
    status: Option<String>,
    contact_before: Option<String>,
    clock: Option<String>,
    firmware: Option<String>,
    alarm: Option<String>,
    certificate_before: Option<String>,
    after: Option<String>,
}

async fn gateways_page(
    Extension(user): Extension<Operator>,
    Query(q): Query<GatewaysQuery>,
) -> Reply {
    if q.search.len() > 256 || q.search.chars().any(char::is_control) {
        return Err(invalid("Enter a gateway name or an 18-digit recipient."));
    }
    let active = match q.status.as_deref() {
        Some("active") => Some(true),
        Some("retired") => Some(false),
        None => None,
        _ => return Err(invalid("Choose active or retired gateways.")),
    };
    let contact_before = filter_instant("contact_before", q.contact_before.as_deref())?;
    let certificate_before = filter_instant("certificate_before", q.certificate_before.as_deref())?;
    if q.clock.as_deref().is_some_and(|c| c != "unsynchronized") {
        return Err(invalid("The clock filter is unsynchronized."));
    }
    if q.alarm.as_deref().is_some_and(|a| a != "open") {
        return Err(invalid("The alarm filter is open."));
    }
    if q.firmware
        .as_deref()
        .is_some_and(|f| f.len() > 256 || f.chars().any(char::is_control))
    {
        return Err(invalid("Enter a firmware version."));
    }
    let health = HealthFilter {
        contact_before,
        unsynchronized: q.clock.is_some(),
        firmware: q.firmware.filter(|f| !f.is_empty()),
        open_alarm: q.alarm.is_some(),
        certificate_before,
    };
    let page = employee_store(&user)
        .await?
        .gateways(q.search.trim(), active, &health, q.after.as_deref())
        .await
        .map_err(|e| {
            if e.is::<sqlx::Error>() {
                service_unavailable(e)
            } else {
                invalid("Invalid or stale directory cursor. Restart the gateway search.")
            }
        })?;
    Ok(Json(json!(page)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    before: Option<i64>,
}

fn not_found() -> ApiError {
    problem(
        StatusCode::NOT_FOUND,
        "No such order or gateway in your assignments.",
    )
}

async fn gateway_detail(
    Extension(user): Extension<Operator>,
    Path(recipient): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Reply {
    let id = parse_recipient(&recipient).map_err(|_| not_found())?;
    if q.before.is_some_and(|n| n < 1) {
        return Err(invalid("Invalid history cursor."));
    }
    let mut store = employee_store(&user).await?;
    let current = store
        .current_route(id)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(not_found)?;
    let history = store
        .inventory_history(id, q.before)
        .await
        .map_err(service_unavailable)?;
    let installation = store
        .installation(id)
        .await
        .map_err(service_unavailable)?
        .map(|i| {
            json!({
                "metering_point": i.metering_point,
                "units": i.units,
                "control_path": i.control_path.map(ControlPath::as_str),
                "relay_contacts": i.relay_contacts,
                "zero_feed_in_since": i.zero_feed_in_since,
            })
        });
    Ok(Json(json!({
        "name": current.route.name,
        "recipient": hex(&id),
        "revision": current.revision,
        "active": current.active,
        "pin": current.route.pin,
        "tr_edition": current.route.tr_edition,
        "tr_certificate": current.route.tr_certificate,
        "certificate_expires": current.route.certificate_expires,
        "history": history,
        "installation": installation,
    })))
}

async fn gateway_state(
    Extension(user): Extension<Operator>,
    Path(recipient): Path<String>,
) -> Reply {
    let id = parse_recipient(&recipient).map_err(|_| not_found())?;
    let view = employee_store(&user)
        .await?
        .gateway_state(id)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(not_found)?;
    Ok(Json(json!(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogSearch {
    log: Option<String>,
    #[serde(default)]
    search: String,
    before: Option<i64>,
}

async fn gateway_log(
    Extension(user): Extension<Operator>,
    Path(recipient): Path<String>,
    Query(q): Query<LogSearch>,
) -> Reply {
    let id = parse_recipient(&recipient).map_err(|_| not_found())?;
    let log = match q.log.as_deref() {
        None | Some("system") => "system",
        Some("calibration") => "calibration",
        _ => return Err(invalid("Choose the system or calibration log.")),
    };
    let search = q.search.trim();
    if search.len() > 256 || search.chars().any(char::is_control) {
        return Err(invalid("Search for an event code or an argument."));
    }
    let page = employee_store(&user)
        .await?
        .gateway_log(id, log, search, q.before)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(not_found)?;
    Ok(Json(json!(page)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acknowledgement {
    note: String,
}

async fn acknowledge(
    Extension(user): Extension<Operator>,
    Path(id): Path<i64>,
    input: std::result::Result<Json<Acknowledgement>, JsonRejection>,
) -> std::result::Result<StatusCode, ApiError> {
    let Json(input) = input.map_err(|_| invalid("Send a note as JSON."))?;
    let note = input.note.trim();
    if note.is_empty() || note.len() > 256 || note.chars().any(char::is_control) {
        return Err(invalid("Say in 1 to 256 bytes what was done."));
    }
    employee_store(&user)
        .await?
        .acknowledge_alarm(id, note)
        .await
        .map_err(operation_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The desk's CloudEvents `source`, when its policy configures events.
#[derive(Clone)]
struct FeedSource(Option<Arc<str>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feed {
    cursor: Option<String>,
    limit: Option<i64>,
}

async fn event_feed(
    Extension(user): Extension<Operator>,
    source: Option<Extension<FeedSource>>,
    Query(q): Query<Feed>,
) -> Reply {
    let limit = q.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(invalid("limit is 1 to 500."));
    }
    let source = source
        .and_then(|Extension(FeedSource(source))| source)
        .ok_or_else(|| unavailable("This desk has no event source configured."))?;
    let items = employee_store(&user)
        .await?
        .event_feed(&source, q.cursor.as_deref(), limit)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(|| {
            problem(
                StatusCode::GONE,
                "The desk no longer holds this event. Read the gateways again, then follow the feed without a cursor.",
            )
        })?;
    // An empty page returns the cursor it was asked with, so a consumer always
    // stores what it gets.
    let next = items
        .last()
        .map_or_else(|| json!(q.cursor), |event| event["id"].clone());
    Ok(Json(json!({"items": items, "next_cursor": next})))
}

fn service_unavailable(error: impl std::fmt::Display) -> ApiError {
    eprintln!("gwad: {error}");
    unavailable("Gateway records are unavailable. Retry shortly.").retry_after(1)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|n| format!("{n:02x}")).collect()
}

fn order_url(id: i64) -> String {
    format!("{BASE}/orders/{id}")
}

/// Times are the gateway's, in UTC seconds like the order's others.
fn describe_limit(order: &limit::Order) -> Value {
    let cap = order.request.limit.cap;
    json!({
        "direction": order.request.limit.direction.as_str(),
        "max_power_watts": cap.map(|c| c.watts),
        "duration_seconds": cap.map(|c| c.seconds),
        "test": order.request.test,
        "control_path": order.control_path.as_str(),
        "sent_at": order.sent.map(|m| m.at),
        "sent_sequence": order.sent.map(|m| m.record),
        "answered_at": order.answered.map(|m| m.at),
        "answered_sequence": order.answered.map(|m| m.record),
        "ends_at": order.ends_at,
        "ended_at": order.ended_at,
        "end_reason": order.end_reason,
    })
}

fn describe(job: Job) -> Json<Value> {
    let mut obj = json!({
        "id": job.id.to_string(),
        "recipient": hex(&job.recipient),
        "pin": hex(&job.pin),
        "kind": job.kind.as_str(),
        "window_start": job.window.map(|w| w.first()),
        "created_by": job.created_by,
        "created_by_id": job.created_by_id,
        "replaced_by": job.replaced_by,
        "replaced_by_id": job.replaced_by_id,
        "predecessor": job.predecessor.map(|n| n.to_string()),
        "revision": job.revision,
        "metering_point": job.metering_point,
        "client_reference": job.client_reference,
        "erased": job.erased,
        "created_at": job.created_at,
        "limit": job.limit.as_ref().map(describe_limit),
    });
    obj["state"] = match job.state {
        JobState::Pending => json!("pending"),
        JobState::Accepted => json!("accepted"),
        JobState::Completed => json!("completed"),
        JobState::Failed(refusal) => {
            let code = refusal.as_ref().map(ToString::to_string);
            obj["failure"] = json!(if job.kind == Kind::Limit {
                Failure::of(code.as_deref()).as_str().replace('-', "_")
            } else if refusal.is_some_and(|r| r.is_meter_unavailable()) {
                "meter_unavailable".into()
            } else {
                "refused".into()
            });
            obj["refusal"] = json!(code);
            json!("failed")
        }
        JobState::Superseded {
            successor,
            replacement_pin,
            reason,
        } => {
            obj["successor"] = json!(successor.to_string());
            obj["replacement_pin"] = json!(hex(&replacement_pin));
            obj["reason"] = json!(reason);
            json!("superseded")
        }
    };
    Json(obj)
}

fn operation_error(e: Box<dyn std::error::Error + Send + Sync>) -> ApiError {
    let msg = e.to_string();
    if matches!(
        msg.as_str(),
        "unknown order ID" | "unknown gateway recipient"
    ) {
        not_found()
    } else if e.is::<Reused>() {
        problem(StatusCode::UNPROCESSABLE_ENTITY, msg)
    } else if let Some(error) = e.downcast_ref::<sqlx::Error>() {
        // lock_not_available: an identical request still holds the reference.
        if error.as_database_error().and_then(|d| d.code()).as_deref() == Some("55P03") {
            problem(
                StatusCode::CONFLICT,
                "The same request is still being processed. Retry it unchanged.",
            )
            .retry_after(1)
        } else {
            service_unavailable(e)
        }
    } else {
        problem(StatusCode::CONFLICT, msg)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptHistory {
    receipts_before: Option<i32>,
}

async fn detail(
    Extension(user): Extension<Operator>,
    State(callbacks): State<BoundCallbacks>,
    Path(id): Path<i64>,
    Query(q): Query<ReceiptHistory>,
) -> Reply {
    if q.receipts_before.is_some_and(|n| n < 1) {
        return Err(invalid("Invalid receipt history cursor."));
    }
    let mut store = employee_store(&user).await?;
    let mut receipts = store
        .receipt_history(id, q.receipts_before)
        .await
        .map_err(service_unavailable)?;
    let more = receipts.len() > 20;
    receipts.truncate(20);
    let latest_page;
    let latest = if q.receipts_before.is_some() {
        latest_page = store
            .receipt_history(id, None)
            .await
            .map_err(service_unavailable)?;
        latest_page.first()
    } else {
        receipts.first()
    };
    let job = store.get(id).await.map_err(operation_error)?;
    let route = store
        .current_route(job.recipient)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(not_found)?;
    let callback_available = callbacks.contains(&route.route.callback.to_string());
    let needs_target_review = latest
        .is_some_and(|r| r.state == "stopped" && r.reason.as_deref() == Some("target_changed"));
    let can_dispatch = user.writable
        && matches!(job.state, JobState::Pending)
        && route.active
        && route.revision == job.revision
        && callback_available
        && (!needs_target_review || super::commissioned(&job, &route.route).is_ok())
        && latest.is_none_or(|receipt| receipt.state == "stopped" && receipt.number < i32::MAX);
    let mut description = describe(job);
    let obj = &mut description.0;
    obj["can_dispatch"] = json!(can_dispatch);
    obj["callback_available"] = json!(callback_available);
    obj["receipt"] = json!(latest);
    obj["receipts_next"] = json!(receipts.last().filter(|_| more).map(|r| r.number));
    obj["receipts"] = json!(receipts);
    obj["gateway_name"] = json!(route.route.name);
    obj["current_revision"] = json!(route.revision);
    obj["active"] = json!(route.active);
    let mut attempts = store.attempts(id).await.map_err(operation_error)?;
    for attempt in &mut attempts {
        if let Some(map) = attempt.as_object_mut()
            && let Some(employee) = map.remove("employeeId")
        {
            map.insert("employee_id".into(), employee);
        }
    }
    obj["attempts"] = json!(attempts);
    Ok(description)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewOrder {
    client_reference: String,
    recipient: String,
    revision: i64,
    kind: String,
    window_start: Option<i64>,
    limit: Option<NewLimit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewLimit {
    direction: String,
    max_power_watts: Option<u32>,
    duration_seconds: Option<u32>,
    #[serde(default)]
    test: bool,
}

impl NewLimit {
    fn request(&self) -> std::io::Result<limit::Request> {
        Ok(limit::Request {
            limit: Limit::new(
                self.direction.parse()?,
                self.max_power_watts,
                self.duration_seconds,
            )?,
            test: self.test,
        })
    }
}

/// The reference in `Idempotency-Key`: an RFC 8941 string (`"ref"`), as the IETF
/// draft defines the field, or the bare value. Exactly one field is allowed.
fn idempotency_key(headers: &HeaderMap) -> std::result::Result<String, ApiError> {
    let mut values = headers.get_all("idempotency-key").iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return Err(invalid(
            "Send the client reference once in the Idempotency-Key header.",
        ));
    };
    let malformed = || invalid("Idempotency-Key must be printable ASCII.");
    let text = value.to_str().map_err(|_| malformed())?;
    let Some(quoted) = text.strip_prefix('"') else {
        return Ok(text.to_owned());
    };
    let inner = quoted.strip_suffix('"').ok_or_else(malformed)?;
    let mut key = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped @ ('"' | '\\')) => key.push(escaped),
                _ => return Err(malformed()),
            },
            '"' => return Err(malformed()),
            c => key.push(c),
        }
    }
    Ok(key)
}

/// The REF-3 and REF-1 checks that need no database: the header is present,
/// names the body's reference, and the reference is well formed.
fn reference(headers: &HeaderMap, body: &NewOrder) -> std::result::Result<(), ApiError> {
    if idempotency_key(headers)? != body.client_reference {
        return Err(invalid("Idempotency-Key must equal client_reference."));
    }
    if !valid_reference(&body.client_reference) {
        return Err(invalid(
            "client_reference has 1 to 128 printable ASCII characters and no space at either end.",
        ));
    }
    Ok(())
}

async fn submit(
    Extension(user): Extension<Operator>,
    State(callbacks): State<BoundCallbacks>,
    headers: HeaderMap,
    input: std::result::Result<Json<NewOrder>, JsonRejection>,
) -> std::result::Result<Response, ApiError> {
    let Json(input) = input.map_err(|rejection| {
        invalid(format!(
            "Send client_reference, recipient, revision and kind as JSON: {}",
            rejection.body_text()
        ))
    })?;
    reference(&headers, &input)?;
    let kind = Kind::parse(&input.kind).ok_or_else(|| {
        invalid(
            "Choose historic, on_demand, state, system_log, calibration_log or limit as the kind.",
        )
    })?;
    if kind.delivers() != input.window_start.is_some() {
        return Err(invalid(
            "window_start belongs to historic and on_demand orders, and they need it.",
        ));
    }
    let limit = input
        .limit
        .as_ref()
        .map(NewLimit::request)
        .transpose()
        .map_err(invalid)?;
    if (kind == Kind::Limit) != limit.is_some() {
        return Err(invalid("limit belongs to limit orders, and they need it."));
    }
    let window = input
        .window_start
        .map(ProfileWindow::new)
        .transpose()
        .map_err(invalid)?;
    // Events report instants in RFC 3339, which ends with year 9999.
    if input.window_start.is_some_and(|s| s > 253_402_298_100) {
        return Err(invalid("The window must end by 9999-12-31T23:59:59Z."));
    }
    let id = parse_recipient(&input.recipient).map_err(|_| not_found())?;
    let mut store = employee_store(&user).await?;
    let (reference, revision) = (&input.client_reference, Some(input.revision));
    let job = match limit {
        Some(request) => store.submit_limit(reference, id, revision, request).await,
        None => store.submit(reference, id, revision, kind, window).await,
    }
    .map_err(operation_error)?;
    // A platform's limit cannot wait for a person. Repeating the request after a
    // refusal here finds the stored order and dispatches it.
    if user.account && kind == Kind::Limit {
        let admission = store
            .accept_dispatch(job.id, 0, &callbacks)
            .await
            .map_err(service_unavailable)?;
        match admission {
            Admission::Accepted(_) => {}
            Admission::Conflict if callbacks.is_empty() => {
                return Err(unavailable(
                    "The limit is stored but cannot be sent: the desk holds no callback listener. Repeat the request.",
                )
                .retry_after(5));
            }
            refused => return Err(refused_dispatch(&refused, job.id, &callbacks)),
        }
    }
    // A repeat returns the original acknowledgement, status included (REF-4).
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, order_url(job.id))],
        describe(job),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchDecision {
    after: i32,
}

async fn monitor(
    Extension(user): Extension<Operator>,
    Path((id, number)): Path<(i64, i32)>,
) -> Reply {
    let receipt = employee_store(&user)
        .await?
        .receipt(id, number)
        .await
        .map_err(service_unavailable)?
        .ok_or_else(not_found)?;
    Ok(Json(json!(receipt)))
}

async fn run_job(
    Extension(user): Extension<Operator>,
    State(callbacks): State<BoundCallbacks>,
    Path(id): Path<i64>,
    decision: std::result::Result<Json<DispatchDecision>, JsonRejection>,
) -> std::result::Result<Response, ApiError> {
    let Json(input) =
        decision.map_err(|_| invalid("Provide the reviewed receipt number in after."))?;
    if !(0..i32::MAX).contains(&input.after) {
        return Err(invalid("Receipt number is out of range."));
    }
    let mut store = employee_store(&user).await?;
    let admission = store
        .accept_dispatch(id, input.after, &callbacks)
        .await
        .map_err(service_unavailable)?;
    match admission {
        Admission::Accepted(receipt) => {
            let status = if receipt.is_open() {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            Ok((
                status,
                [(header::LOCATION, receipt.monitor.clone())],
                Json(receipt),
            )
                .into_response())
        }
        refused => Err(refused_dispatch(&refused, id, &callbacks)),
    }
}

/// Why a dispatch was not admitted.
fn refused_dispatch(admission: &Admission, id: i64, callbacks: &BoundCallbacks) -> ApiError {
    match admission {
        Admission::NotFound => not_found(),
        Admission::Unauthorized => problem(
            StatusCode::UNAUTHORIZED,
            "Sign in with a current employee credential.",
        ),
        Admission::Forbidden => problem(
            StatusCode::FORBIDDEN,
            "A dispatcher credential is required.",
        ),
        Admission::Conflict if callbacks.is_empty() => problem(
            StatusCode::CONFLICT,
            "Callback listener unavailable. Restore the configured listener, then refresh this order.",
        )
        .location(order_url(id)),
        Admission::Conflict => problem(
            StatusCode::CONFLICT,
            "Refresh this order to review its latest receipt and commissioned target.",
        )
        .location(order_url(id)),
        Admission::Full => problem(
            StatusCode::TOO_MANY_REQUESTS,
            "The dispatch queue is full. Retry this decision in five seconds.",
        )
        .retry_after(5),
        Admission::Busy | Admission::Accepted(_) => {
            unavailable("This order is busy. Retry the same dispatch decision in one second.")
                .retry_after(1)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renewal {
    reason: String,
    revision: i64,
}

async fn rollover(
    Extension(user): Extension<Operator>,
    Path(id): Path<i64>,
    Json(input): Json<Renewal>,
) -> Reply {
    let mut store = employee_store(&user).await?;
    store.get(id).await.map_err(operation_error)?;
    let job = store
        .supersede(id, input.revision, &input.reason)
        .await
        .map_err(operation_error)?;
    Ok(describe(job))
}

/// The API router over an unreachable database, for tests that need routing
/// and authentication only.
#[cfg(test)]
pub(crate) fn test_api() -> Router {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(300))
        .connect_lazy("postgres://127.0.0.1:1/unused")
        .expect("a lazy pool");
    api(
        DeskAccess {
            pool,
            workforce: None,
            tokens: None,
            ops: None,
        },
        Arc::default(),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Method};
    use std::collections::BTreeSet;
    use tower::ServiceExt;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append("idempotency-key", value.parse().unwrap());
        }
        map
    }

    fn body(reference: &str) -> NewOrder {
        NewOrder {
            client_reference: reference.into(),
            recipient: "0e5453540000000001".into(),
            revision: 1,
            kind: "historic".into(),
            window_start: Some(0),
            limit: None,
        }
    }

    #[test]
    fn idempotency_key_accepts_the_draft_string_and_the_bare_value() {
        assert_eq!(idempotency_key(&headers(&["order-7"])).unwrap(), "order-7");
        assert_eq!(
            idempotency_key(&headers(&["\"order-7\""])).unwrap(),
            "order-7"
        );
        assert_eq!(
            idempotency_key(&headers(&[r#""say \"hi\" \\ bye""#])).unwrap(),
            r#"say "hi" \ bye"#
        );
        for bad in [r#""open"#, r#""in"side""#, r#""bad \n escape""#] {
            assert_eq!(
                idempotency_key(&headers(&[bad])).unwrap_err().status,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
    }

    #[test]
    fn a_missing_repeated_or_different_key_is_a_bad_request() {
        for (fields, reference) in [
            (vec![], "a"),
            (vec!["a", "a"], "a"),
            (vec!["b"], "a"),
            (vec!["\"a \""], "a "),
            (vec!["\"\""], ""),
        ] {
            let error = reference_check(&fields, reference);
            assert_eq!(error, Some(StatusCode::BAD_REQUEST), "{fields:?}");
        }
        assert_eq!(reference_check(&["\"order 7\""], "order 7"), None);
        assert_eq!(reference_check(&["order#7/b"], "order#7/b"), None);
    }

    fn reference_check(fields: &[&str], client_reference: &str) -> Option<StatusCode> {
        reference(&headers(fields), &body(client_reference))
            .err()
            .map(|p| p.status)
    }

    fn document() -> Value {
        serde_json::from_str(OPENAPI).expect("the OpenAPI document is JSON")
    }

    fn sample(path: &str) -> String {
        path.replace("{id}", "1")
            .replace("{number}", "1")
            .replace("{recipient}", "0e5453540000000001")
    }

    fn router() -> Router {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(300))
            .connect_lazy("postgres://127.0.0.1:1/unused")
            .unwrap();
        let access = DeskAccess {
            pool,
            workforce: None,
            tokens: None,
            ops: None,
        };
        Router::new()
            .nest("/api", api(access, Arc::default(), None))
            .layer(axum::middleware::from_fn(gwa_service::problems))
    }

    async fn status(app: &Router, method: &Method, path: &str) -> StatusCode {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(format!("{BASE}{}", sample(path)))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn the_openapi_document_lists_exactly_the_served_operations() {
        let doc = document();
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(doc["servers"][0]["url"], BASE);
        let paths = doc["paths"].as_object().unwrap();
        let documented: BTreeSet<&str> = paths.keys().map(String::as_str).collect();
        let served: BTreeSet<&str> = operations()
            .iter()
            .map(|(path, _)| *path)
            .chain(["/openapi.json"])
            .collect();
        assert_eq!(documented, served);
        // Without the credential layer, a served method fails on its missing
        // employee (500) and an unserved one is 405, so the methods must match too.
        let bare = operations()
            .into_iter()
            .fold(Router::new(), |router, (path, method)| {
                router.route(path, method)
            })
            .with_state(BoundCallbacks::default());
        let app = Router::new().nest("/api/v1", bare);
        for (path, item) in paths.iter().filter(|(path, _)| *path != "/openapi.json") {
            for method in [Method::GET, Method::POST, Method::PUT, Method::DELETE] {
                let listed = item.get(method.as_str().to_lowercase()).is_some();
                let answer = status(&app, &method, path).await;
                assert_ne!(answer, StatusCode::NOT_FOUND, "{method} {path}");
                assert_eq!(
                    answer != StatusCode::METHOD_NOT_ALLOWED,
                    listed,
                    "{method} {path} answered {answer}"
                );
            }
        }
    }

    #[tokio::test]
    async fn only_the_document_is_public_and_errors_are_problems() {
        let app = router();
        assert_eq!(
            status(&app, &Method::GET, "/openapi.json").await,
            StatusCode::OK
        );
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::get(format!("{BASE}/orders"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        // RFC 6750 §3: the scheme, and with a presented credential, why.
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        let presented = app
            .clone()
            .oneshot(
                axum::http::Request::get(format!("{BASE}/orders"))
                    .header(header::AUTHORIZATION, "Bearer not-a-credential")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            presented.headers()[header::WWW_AUTHENTICATE],
            "Bearer error=\"invalid_token\""
        );
        let unknown = app
            .oneshot(
                axum::http::Request::get(format!("{BASE}/meters"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            unknown.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    #[tokio::test]
    async fn rfc_9728_metadata_names_the_desk_and_its_issuers() {
        for (path, resource) in [
            (
                gwa_service::oauth::METADATA.to_owned(),
                "https://desk.example",
            ),
            (
                format!("{}/mcp", gwa_service::oauth::METADATA),
                "https://desk.example/mcp",
            ),
        ] {
            let response = protected_resource("https://desk.example", None)
                .oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let metadata: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(metadata["resource"], resource);
            // A desk without an issuer serves no platform account.
            assert_eq!(metadata["authorization_servers"], json!([]));
            assert_eq!(metadata["bearer_methods_supported"], json!(["header"]));
        }
    }

    #[test]
    fn a_limit_body_caps_for_a_time_or_lifts() {
        let limit = |body: Value| {
            serde_json::from_value::<NewLimit>(body)
                .map_err(std::io::Error::from)
                .and_then(|l| l.request())
        };
        let cap =
            json!({"direction": "consumption", "max_power_watts": 4200, "duration_seconds": 900});
        assert!(!limit(cap).unwrap().test);
        assert!(
            limit(json!({"direction": "production"}))
                .unwrap()
                .limit
                .cap
                .is_none()
        );
        for bad in [
            json!({"max_power_watts": 4200, "duration_seconds": 900}),
            json!({"direction": "both"}),
            json!({"direction": "consumption", "max_power_watts": 4200}),
            json!({"direction": "consumption", "max_power_watts": 4.2, "duration_seconds": 900}),
            json!({"direction": "consumption", "max_power_watts": -1, "duration_seconds": 900}),
            json!({"direction": "consumption", "device": "x"}),
        ] {
            assert!(limit(bad.clone()).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_database_failure_is_a_fixed_problem() {
        let response = router()
            .oneshot(
                axum::http::Request::get(format!("{BASE}/orders"))
                    .header(header::AUTHORIZATION, format!("Bearer {}", "a".repeat(64)))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let problem: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            problem["detail"],
            "Gateway records are unavailable. Retry shortly."
        );
    }

    #[test]
    fn agents_see_read_operations_only() {
        let doc = document();
        for (path, item) in doc["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                let level = operation["x-mcp"]["level"].as_str();
                // The event feed is for platforms: it hands out households' events in bulk.
                if method == "get"
                    && !matches!(path.as_str(), "/session" | "/openapi.json" | "/events")
                {
                    assert_eq!(level, Some("read"), "{method} {path}");
                    assert!(operation["x-mcp"]["tool"].is_string(), "{path}");
                } else {
                    assert!(operation.get("x-mcp").is_none(), "{method} {path}");
                }
            }
        }
    }
}
