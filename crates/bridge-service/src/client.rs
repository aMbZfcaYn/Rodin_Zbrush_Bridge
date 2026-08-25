use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Body;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE};
use hyper::{Method, Request, StatusCode, Uri};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::Value;

use crate::{BridgeDescriptor, ServiceError, ServiceResult};

const MAX_CONTROL_RESPONSE: usize = 1024 * 1024;

pub async fn send_control(
    descriptor: &BridgeDescriptor,
    command: &Value,
    timeout: Duration,
) -> ServiceResult<Value> {
    let uri: Uri = format!("http://127.0.0.1:{}/v1/command", descriptor.control_port)
        .parse()
        .map_err(|_| ServiceError::Control)?;
    let body = serde_json::to_vec(command).map_err(|_| ServiceError::Control)?;
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {}", descriptor.token))
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| ServiceError::Control)?;
    let mut connector = HttpConnector::new();
    connector.enforce_http(true);
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(connector);
    let bytes = tokio::time::timeout(timeout, async move {
        let response = client
            .request(request)
            .await
            .map_err(|_| ServiceError::Control)?;
        if response.status() != StatusCode::OK
            || response
                .body()
                .size_hint()
                .upper()
                .is_some_and(|size| size > MAX_CONTROL_RESPONSE as u64)
        {
            return Err(ServiceError::Control);
        }
        response
            .into_body()
            .collect()
            .await
            .map_err(|_| ServiceError::Control)
            .map(|body| body.to_bytes())
    })
    .await
    .map_err(|_| ServiceError::Control)??;
    if bytes.len() > MAX_CONTROL_RESPONSE {
        return Err(ServiceError::Control);
    }
    serde_json::from_slice(&bytes).map_err(|_| ServiceError::Control)
}

pub async fn is_healthy(descriptor: &BridgeDescriptor) -> bool {
    send_control(
        descriptor,
        &serde_json::json!({"command":"health"}),
        Duration::from_secs(1),
    )
    .await
    .is_ok_and(|response| {
        response.get("ok").and_then(Value::as_bool) == Some(true)
            && response.get("build_id").and_then(Value::as_str)
                == Some(descriptor.build_id.as_str())
    })
}
