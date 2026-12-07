//! Serve one API route through the desk's shell, then call it the way a
//! client would and see the guard and problem details at work.
//!
//! `cargo run -p gwa-service --example hello`
use axum::{Json, Router, http::StatusCode, routing::get};
use gwa_service::{ApiError, Desk, problem};
use std::io::{Read, Write};
use std::net::TcpStream;

async fn meter(
    axum::extract::Path(id): axum::extract::Path<u32>,
) -> Result<Json<serde_json::Value>, ApiError> {
    match id {
        // An exact decimal, as a string: never a float.
        7 => Ok(Json(
            serde_json::json!({ "meter": 7, "value": "1234.5", "unit": "Wh" }),
        )),
        _ => Err(problem(StatusCode::NOT_FOUND, "No meter with this ID.")),
    }
}

fn get_raw(address: std::net::SocketAddr, host: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let status = answer.lines().next().unwrap_or_default().to_owned();
    let body = answer.split("\r\n\r\n").nth(1).unwrap_or_default();
    format!("{status}  {body}")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let api = Router::new().route("/v1/meters/{id}", get(meter));
    let desk = Desk::bind("127.0.0.1:0".parse().unwrap())?;
    let address = desk.address();
    tokio::spawn(desk.serve(api, Router::new(), None, None));

    let host = address.to_string();
    let calls = [
        (host.as_str(), "/api/v1/meters/7"),     // the handler's answer
        (host.as_str(), "/api/v1/meters/8"),     // the handler's problem
        (host.as_str(), "/api/v1/meters/seven"), // the framework's refusal, as a problem
        ("evil.example", "/api/v1/meters/7"),    // a request naming another host
    ];
    for (host, path) in calls {
        let answer = tokio::task::spawn_blocking({
            let host = host.to_owned();
            move || get_raw(address, &host, path)
        })
        .await
        .unwrap();
        println!("{path:24} {answer}");
    }
    Ok(())
}
