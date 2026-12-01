//! The desk's REST API under `/api/v1`, described by the published OpenAPI
//! document, and the listener that serves it with the built desk.
use super::{
    Result, background,
    ops::{self, Ops},
    store::{Job, Reused, State as JobState, Store, receipts::Admission, valid_reference},
};
use super::{
    commission::Provisioning,
    store::access::Operator,
    workforce::{self, Workforce},
};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, Request, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use gwa_core::{ProfileWindow, parse_recipient};
use gwa_service::{ApiError, Desk, DeskFiles, invalid, problem, unavailable};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, sync::Arc};

type BoundCallbacks = Arc<Vec<String>>;
type Reply = std::result::Result<Json<Value>, ApiError>;

/// The published contract, served as it is on the site.
pub(crate) const OPENAPI: &str = include_str!("../../../site/static/contracts/api/v1/openapi.json");
/// Where the API is mounted; the OpenAPI document's server URL.
const BASE: &str = "/api/v1";

/// Every path `/api/v1` serves and its methods. The OpenAPI document must list
/// exactly these (tested below), so the contract and the router cannot drift.
fn operations() -> [(&'static str, MethodRouter<BoundCallbacks>); 8] {
    [
        ("/reads", get(queue).post(submit)),
        ("/reads/{id}", get(detail)),
        ("/reads/{id}/dispatches", post(run_job)),
        ("/reads/{id}/dispatches/{number}", get(monitor)),
        ("/reads/{id}/supersede", post(rollover)),
        ("/gateways", get(gateways_page)),
        ("/gateways/{recipient}", get(gateway_detail)),
        ("/session", get(session)),
    ]
}

fn api(access: DeskAccess, callbacks: BoundCallbacks, ops: Option<Arc<Ops>>) -> Router {
    let routes = operations()
        .into_iter()
        .fold(Router::new(), |router, (path, method)| {
            router.route(path, method)
        })
        .route_layer(middleware::from_fn_with_state(access, employee_access))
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
}

pub async fn serve(options: Options) -> Result<()> {
    let workforce = Workforce::load().await?;
    let files = options
        .desk
        .as_deref()
        .map(DeskFiles::load)
        .transpose()
        .map_err(|e| format!("--desk: {e}"))?;
    let desk = Desk::bind(options.address)?;
    let mut listeners = BTreeMap::new();
    let mut owns_callbacks = true;
    let provisioning = Provisioning::load()?;
    let events = provisioning.events.map(Arc::new);
    for endpoint in provisioning.listeners {
        match gwa_core::CallbackListener::bind(endpoint).await {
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
            .keys()
            .map(ToString::to_string)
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
    };
    let api = api(access, callbacks, ops);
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
        result = desk.serve(api, files, login) => result,
        signal = background::shutdown_signal() => signal,
        () = Store::reap_expired(), if workforce.is_some() => Err(std::io::Error::other("workforce session cleanup stopped")),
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
        "writable": user.writable,
        "has_scope": user.has_scope,
        "csrf": csrf.map(|Extension(token)| token.0),
    }))
}

async fn employee_access(
    State(access): State<DeskAccess>,
    mut request: Request,
    next: Next,
) -> std::result::Result<Response, ApiError> {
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
    let writable_request = !matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    // Read the credential before taking a database connection, so an anonymous
    // request never waits for one.
    let user = if let Some(auth) = &access.workforce {
        let secret = workforce::session(request.headers()).ok_or_else(denied)?;
        let mut connection = access.pool.acquire().await.map_err(service_unavailable)?;
        let user = Store::authenticate_session(&mut connection, secret, auth.issuer())
            .await
            .map_err(service_unavailable)?
            .ok_or_else(denied)?;
        if writable_request && !auth.allows_write(request.headers(), secret) {
            return Err(problem(
                StatusCode::FORBIDDEN,
                "Refresh the desk before trying again.",
            ));
        }
        let csrf = SessionCsrf(workforce::csrf(secret));
        request.extensions_mut().insert(csrf);
        user
    } else {
        let key = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(denied)?
            .to_owned();
        let mut connection = access.pool.acquire().await.map_err(service_unavailable)?;
        Store::authenticate(&mut connection, &key)
            .await
            .map_err(service_unavailable)?
            .ok_or_else(denied)?
    };
    if !user.writable && writable_request {
        return Err(problem(
            StatusCode::FORBIDDEN,
            "A dispatcher credential is required.",
        ));
    }
    request.extensions_mut().insert(user);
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
    state: Option<String>,
    dispatch_state: Option<String>,
    recipient: Option<String>,
    pin: Option<String>,
    before: Option<i64>,
    after: Option<i64>,
}

async fn queue(Extension(user): Extension<Operator>, Query(q): Query<Search>) -> Reply {
    if q.before.is_some() && q.after.is_some() {
        return Err(invalid("Choose a single page direction."));
    }
    if let Some(s) = q.state.as_deref()
        && !matches!(
            s,
            "pending" | "succeeded" | "meter_unavailable" | "superseded"
        )
    {
        return Err(invalid("Unknown read status."));
    }
    if let Some(value) = q.dispatch_state.as_deref()
        && !matches!(
            value,
            "queued" | "running" | "retry_wait" | "completed" | "stopped" | "closed"
        )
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
    let mut store = employee_store(&user).await?;
    let page = store
        .page(
            q.state.as_deref(),
            q.dispatch_state.as_deref(),
            recipient,
            q.pin.as_deref(),
            q.before,
            q.after,
        )
        .await
        .map_err(service_unavailable)?;
    Ok(Json(
        json!({"reads": page.jobs, "next": page.next, "previous": page.previous}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GatewaysQuery {
    #[serde(default)]
    search: String,
    status: Option<String>,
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
    let page = employee_store(&user)
        .await?
        .inventory_page(q.search.trim(), active, q.after.as_deref())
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
        "No such read or gateway in your assignments.",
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
        .map(|i| json!({"metering_point": i.metering_point, "units": i.units}));
    Ok(Json(json!({
        "name": current.route.name,
        "recipient": hex(&id),
        "revision": current.revision,
        "active": current.active,
        "pin": current.route.pin,
        "history": history,
        "installation": installation,
    })))
}

fn service_unavailable(error: impl std::fmt::Display) -> ApiError {
    eprintln!("gwad: {error}");
    unavailable("Gateway records are unavailable. Retry shortly.").retry_after(1)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|n| format!("{n:02x}")).collect()
}

fn read_url(id: i64) -> String {
    format!("{BASE}/reads/{id}")
}

fn describe(job: Job) -> Json<Value> {
    let mut obj = json!({
        "id": job.id.to_string(),
        "recipient": hex(&job.recipient),
        "pin": hex(&job.pin),
        "window_start": job.window.first(),
        "created_by": job.created_by,
        "created_by_id": job.created_by_id,
        "replaced_by": job.replaced_by,
        "replaced_by_id": job.replaced_by_id,
        "predecessor": job.predecessor.map(|n| n.to_string()),
        "revision": job.revision,
        "metering_point": job.metering_point,
        "client_reference": job.client_reference,
        "erased": job.erased,
    });
    obj["state"] = match job.state {
        JobState::Pending => json!("pending"),
        JobState::MeterUnavailable => json!("meter_unavailable"),
        JobState::Succeeded(rows) => {
            // Exact decimals: coefficient × 10^scale, the coefficient as a string.
            obj["records"] = rows
                .iter()
                .map(|r| {
                    json!({
                        "reference_utc": r.reference_utc,
                        "measured_utc": r.measured_utc,
                        "coefficient": r.coefficient.to_string(),
                        "scale": r.scale,
                        "meter_status": r.meter_status,
                    })
                })
                .collect();
            json!("succeeded")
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
        "unknown GWA job ID" | "unknown gateway recipient"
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
struct NewRead {
    client_reference: String,
    recipient: String,
    revision: i64,
    window_start: i64,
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
fn reference(headers: &HeaderMap, body: &NewRead) -> std::result::Result<(), ApiError> {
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
    headers: HeaderMap,
    input: std::result::Result<Json<NewRead>, JsonRejection>,
) -> std::result::Result<Response, ApiError> {
    let Json(input) = input.map_err(|rejection| {
        invalid(format!(
            "Send client_reference, recipient, revision and window_start as JSON: {}",
            rejection.body_text()
        ))
    })?;
    reference(&headers, &input)?;
    let window = ProfileWindow::new(input.window_start).map_err(invalid)?;
    // Events report instants in RFC 3339, which ends with year 9999.
    if input.window_start > 253_402_298_100 {
        return Err(invalid("The window must end by 9999-12-31T23:59:59Z."));
    }
    let id = parse_recipient(&input.recipient).map_err(|_| not_found())?;
    let mut store = employee_store(&user).await?;
    let job = store
        .submit(&input.client_reference, id, Some(input.revision), window)
        .await
        .map_err(operation_error)?;
    // A repeat returns the original acknowledgement, status included (REF-4).
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, read_url(job.id))],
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
        Admission::NotFound => Err(not_found()),
        Admission::Unauthorized => Err(problem(
            StatusCode::UNAUTHORIZED,
            "Sign in with a current employee credential.",
        )),
        Admission::Forbidden => Err(problem(
            StatusCode::FORBIDDEN,
            "A dispatcher credential is required.",
        )),
        Admission::Conflict => Err(problem(
            StatusCode::CONFLICT,
            if callbacks.is_empty() {
                "Callback listener unavailable. Restore the configured listener, then refresh this read."
            } else {
                "Refresh this read to review its latest receipt and commissioned target."
            },
        )
        .location(read_url(id))),
        Admission::Busy => Err(unavailable(
            "This read is busy. Retry the same dispatch decision in one second.",
        )
        .retry_after(1)),
        Admission::Full => Err(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "The dispatch queue is full. Retry this decision in five seconds.",
        )
        .retry_after(5)),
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

    fn body(reference: &str) -> NewRead {
        NewRead {
            client_reference: reference.into(),
            recipient: "0e5453540000000001".into(),
            revision: 1,
            window_start: 0,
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
                axum::http::Request::get(format!("{BASE}/reads"))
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
    async fn a_database_failure_is_a_fixed_problem() {
        let response = router()
            .oneshot(
                axum::http::Request::get(format!("{BASE}/reads"))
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
                if method == "get" && !matches!(path.as_str(), "/session" | "/openapi.json") {
                    assert_eq!(level, Some("read"), "{method} {path}");
                    assert!(operation["x-mcp"]["tool"].is_string(), "{path}");
                } else {
                    assert!(operation.get("x-mcp").is_none(), "{method} {path}");
                }
            }
        }
    }
}
