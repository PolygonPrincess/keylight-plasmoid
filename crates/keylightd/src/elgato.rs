use bytes::Bytes;
use http::{Method, Request as HttpRequest, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use keylight_core::color::{clamp_brightness, clamp_temperature};
use keylight_core::device::{
    format_default_display_name, normalize_device_id, LightInfo, LightPatch, LightState,
    ProbeErrorKind,
};
use serde_json::{Map, Value};
use std::error::Error as StdError;
use std::io::ErrorKind as IoErrorKind;
use std::time::Duration;
use thiserror::Error;
use tokio::net::TcpStream;

#[derive(Debug, Error)]
pub enum ElgatoError {
    #[error("device unreachable: {0}")]
    Unreachable(String),
    #[error("connection reset by device: {0}")]
    LightRefused(String),
    #[error("not an Elgato Key Light: {0}")]
    NotALight(String),
}

impl ElgatoError {
    pub fn kind(&self) -> ProbeErrorKind {
        match self {
            ElgatoError::Unreachable(_) => ProbeErrorKind::Unreachable,
            ElgatoError::LightRefused(_) => ProbeErrorKind::LightRefused,
            ElgatoError::NotALight(_) => ProbeErrorKind::NotALight,
        }
    }
}

fn classify_io_error(err: &std::io::Error) -> ElgatoError {
    match err.kind() {
        IoErrorKind::ConnectionReset
        | IoErrorKind::ConnectionAborted
        | IoErrorKind::BrokenPipe
        | IoErrorKind::UnexpectedEof => ElgatoError::LightRefused(err.to_string()),
        _ => ElgatoError::Unreachable(err.to_string()),
    }
}

fn classify_hyper_error(err: &hyper::Error) -> ElgatoError {
    if err.is_parse() || err.is_parse_status() {
        return ElgatoError::NotALight(err.to_string());
    }
    if err.is_incomplete_message()
        || err.is_closed()
        || err.is_canceled()
        || err.is_body_write_aborted()
    {
        return ElgatoError::LightRefused(err.to_string());
    }
    let mut source = err.source();
    while let Some(s) = source {
        if let Some(io_err) = s.downcast_ref::<std::io::Error>() {
            return classify_io_error(io_err);
        }
        source = s.source();
    }
    ElgatoError::Unreachable(err.to_string())
}

async fn http_request(
    ip: &str,
    port: u16,
    method: Method,
    path: &str,
    body: Option<Bytes>,
    timeout: Duration,
) -> Result<(StatusCode, Bytes), ElgatoError> {
    let addr = format!("{ip}:{port}");
    tokio::time::timeout(timeout, async {
        let stream = TcpStream::connect(&addr)
            .await
            .map_err(|e| classify_io_error(&e))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(|e| classify_hyper_error(&e))?;

        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = HttpRequest::builder()
            .method(method)
            .uri(path)
            .header(http::header::HOST, &addr)
            .header(http::header::CONNECTION, "close");

        let req_body = if let Some(bytes) = body {
            builder = builder.header(http::header::CONTENT_TYPE, "application/json");
            Full::new(bytes)
        } else {
            Full::new(Bytes::new())
        };

        let req = builder
            .body(req_body)
            .map_err(|e| ElgatoError::NotALight(e.to_string()))?;

        let resp = sender
            .send_request(req)
            .await
            .map_err(|e| classify_hyper_error(&e))?;
        let status = resp.status();
        let collected = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| classify_hyper_error(&e))?;
        Ok((status, collected.to_bytes()))
    })
    .await
    .map_err(|_| ElgatoError::Unreachable(format!("timed out after {:.1}s", timeout.as_secs_f64())))?
}

fn extract_id_from_accessory_info(obj: &Map<String, Value>) -> Option<String> {
    for key in ["macAddress", "mac", "serialNumber"] {
        if let Some(raw) = obj.get(key).and_then(|v| v.as_str()) {
            if let Some(norm) = normalize_device_id(raw) {
                return Some(norm);
            }
        }
    }
    None
}

/// Probe `GET /elgato/accessory-info` with timeout `max(http_timeout_s, 3.0s)`.
pub async fn probe(ip: &str, port: u16, http_timeout_s: f64) -> Result<LightInfo, ElgatoError> {
    let timeout = Duration::from_secs_f64(http_timeout_s.max(3.0));
    let (status, body) =
        http_request(ip, port, Method::GET, "/elgato/accessory-info", None, timeout).await?;

    if status != StatusCode::OK {
        return Err(ElgatoError::NotALight(format!(
            "unexpected HTTP status {status}"
        )));
    }

    let json: Value = serde_json::from_slice(&body)
        .map_err(|e| ElgatoError::NotALight(format!("invalid JSON: {e}")))?;
    let obj = json
        .as_object()
        .ok_or_else(|| ElgatoError::NotALight("expected JSON object".to_string()))?;

    let id = extract_id_from_accessory_info(obj)
        .ok_or_else(|| ElgatoError::NotALight("missing macAddress/mac/serialNumber".to_string()))?;

    let product_name = obj
        .get("productName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ElgatoError::NotALight("missing productName".to_string()))?
        .to_string();

    let display_name = format_default_display_name(
        &product_name,
        &id,
        obj.get("displayName").and_then(|v| v.as_str()),
    );

    let firmware_version = obj
        .get("firmwareVersion")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let hardware_board_type = obj
        .get("hardwareBoardType")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);

    Ok(LightInfo {
        id,
        product_name,
        display_name,
        firmware_version,
        hardware_board_type,
    })
}

fn parse_lights_response(body: &[u8]) -> Result<LightState, ElgatoError> {
    let json: Value = serde_json::from_slice(body)
        .map_err(|e| ElgatoError::NotALight(format!("invalid lights JSON: {e}")))?;
    let obj = json
        .as_object()
        .ok_or_else(|| ElgatoError::NotALight("lights payload is not an object".to_string()))?;
    let first = obj
        .get("lights")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_object())
        .ok_or_else(|| ElgatoError::NotALight("missing lights[0]".to_string()))?;

    let on = first
        .get("on")
        .and_then(|v| v.as_i64().map(|n| n != 0).or_else(|| v.as_bool()))
        .unwrap_or(false);

    let brightness = first
        .get("brightness")
        .and_then(|v| v.as_i64())
        .map(|n| clamp_brightness(n as i32))
        .unwrap_or(100);

    let temperature = first
        .get("temperature")
        .and_then(|v| v.as_i64())
        .map(|n| clamp_temperature(n as i32))
        .unwrap_or(143);

    Ok(LightState {
        on,
        brightness,
        temperature,
    }
    .clamped())
}

/// Read-only `GET /elgato/lights`. Never writes defaults back to the device.
pub async fn get_lights(ip: &str, port: u16, http_timeout_s: f64) -> Result<LightState, ElgatoError> {
    let timeout = Duration::from_secs_f64(http_timeout_s.max(0.5));
    let (status, body) =
        http_request(ip, port, Method::GET, "/elgato/lights", None, timeout).await?;
    if status != StatusCode::OK {
        return Err(ElgatoError::NotALight(format!(
            "GET /elgato/lights returned {status}"
        )));
    }
    parse_lights_response(&body)
}

/// Update `PUT /elgato/lights` with clamped brightness/temperature fields.
pub async fn set_lights(
    ip: &str,
    port: u16,
    http_timeout_s: f64,
    patch: LightPatch,
) -> Result<LightState, ElgatoError> {
    let timeout = Duration::from_secs_f64(http_timeout_s.max(0.5));
    let mut light_obj = Map::new();
    if let Some(on) = patch.on {
        light_obj.insert("on".to_string(), Value::from(if on { 1 } else { 0 }));
    }
    if let Some(brightness) = patch.brightness {
        light_obj.insert(
            "brightness".to_string(),
            Value::from(clamp_brightness(brightness as i32)),
        );
    }
    if let Some(temperature) = patch.temperature {
        light_obj.insert(
            "temperature".to_string(),
            Value::from(clamp_temperature(temperature as i32)),
        );
    }

    let payload = serde_json::json!({
        "numberOfLights": 1,
        "lights": [Value::Object(light_obj)],
    });
    let body = Bytes::from(serde_json::to_vec(&payload).unwrap_or_default());

    let (status, resp_body) =
        http_request(ip, port, Method::PUT, "/elgato/lights", Some(body), timeout).await?;
    if status != StatusCode::OK {
        return Err(ElgatoError::NotALight(format!(
            "PUT /elgato/lights returned {status}"
        )));
    }
    parse_lights_response(&resp_body)
}
