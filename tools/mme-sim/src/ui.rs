use crate::state::State as Meter;
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::{get, post},
};
use mme::DisplayPeriod;
use serde::Deserialize;
use serde_json::{Value, json};
use sim_console::{ApiError, invalid, problem, unavailable};
use smgw_lmn::simulator::Protocol;
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Device {
    pub meter: Arc<Mutex<Meter>>,
    pub address: SocketAddr,
    pub protocol: Protocol,
    pub writable: bool,
    pub persistent: bool,
}

pub fn routes(device: Device) -> Router {
    Router::new()
        .route("/meter", get(snapshot))
        .route("/meter/advance", post(advance))
        .route("/meter/display", get(display))
        .route("/meter/display/clear", post(clear_display))
        .with_state(device)
}

async fn snapshot(State(device): State<Device>) -> Result<Json<Value>, ApiError> {
    let state = device.meter.lock().map_err(|_| unavailable("meter busy"))?;
    Ok(Json(
        json!({"address":device.address,"protocol":device.protocol.name(),"writable":device.writable,"persistent":device.persistent,
        "readings":state.meter.readings().map(|r|json!({"utc":r.utc,"dwh":r.import_dwh})).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
struct Advance {
    delta: u32,
    count: u32,
    expected: i64,
}

async fn advance(
    State(device): State<Device>,
    Json(input): Json<Advance>,
) -> Result<Json<Value>, ApiError> {
    if !device.writable {
        return Err(invalid("This meter uses a fixed fixture."));
    }
    let mut meter = device.meter.lock().map_err(|_| unavailable("meter busy"))?;
    if meter.meter.current().utc != input.expected {
        return Err(problem(
            axum::http::StatusCode::CONFLICT,
            "Meter advanced in another session. Refresh and review the interval.",
        ));
    }
    let r = meter.advance(input.delta, input.count).map_err(invalid)?;
    Ok(Json(json!({"utc":r.utc,"dwh":r.import_dwh})))
}

#[derive(Deserialize)]
struct PeriodQuery {
    period: String,
    age: u16,
}
async fn display(
    State(device): State<Device>,
    Query(q): Query<PeriodQuery>,
) -> Result<Json<Value>, ApiError> {
    let period = match q.period.as_str() {
        "day" => DisplayPeriod::Day,
        "week" => DisplayPeriod::Week,
        "month" => DisplayPeriod::Month,
        "year" => DisplayPeriod::Year,
        _ => return Err(invalid("Unknown display period")),
    };
    let meter = device.meter.lock().map_err(|_| unavailable("meter busy"))?;
    Ok(Json(
        json!({"period":q.period,"origin":meter.display_origin().map_err(unavailable)?,"utc":meter.meter.current().utc,"writable":device.writable,"reading":meter.display(period,q.age).map_err(invalid)?.map(|(start,end,dwh)|json!({"start":start,"end":end,"dwh":dwh}))}),
    ))
}

#[derive(Deserialize)]
struct ClearDisplay {
    expected: i64,
    confirm: bool,
}
async fn clear_display(
    State(device): State<Device>,
    Json(input): Json<ClearDisplay>,
) -> Result<Json<Value>, ApiError> {
    if !device.writable || !input.confirm {
        return Err(invalid(
            "Clear requires a writable meter and explicit confirmation.",
        ));
    }
    let mut state = device.meter.lock().map_err(|_| unavailable("meter busy"))?;
    if state.meter.current().utc != input.expected {
        return Err(problem(
            axum::http::StatusCode::CONFLICT,
            "Meter advanced. Refresh and review the reset time.",
        ));
    }
    state.clear_display(input.expected).map_err(unavailable)?;
    Ok(Json(json!({"origin":input.expected})))
}
