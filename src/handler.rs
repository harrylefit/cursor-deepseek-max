use crate::convert::{self};

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct AppState {
    pub endpoint: String,
    pub verbose: bool,
    pub no_thinking: bool,
    pub last_reasoning: Mutex<Option<String>>,
}

pub async fn proxy_handler(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let (_parts, body) = req.into_parts();

    if method == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::OK)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "POST, GET, OPTIONS")
            .header("Access-Control-Allow-Headers", "*")
            .body(Body::empty())
            .unwrap();
    }

    if method == Method::GET && (path == "/v1/models" || path == "/models") {
        return handle_models().await;
    }

    let chat_paths = [
        "/v1/chat/completions",
        "/chat/completions",
        "/v1/chat",
        "/chat",
    ];
    if method == Method::POST && chat_paths.contains(&path.as_str()) {
        return handle_chat_completions(&state, method, path, headers, body).await;
    }

    if path.starts_with("/v1/") {
        let short_path = path[4..].to_string();
        if method == Method::POST
            && ["/chat/completions", "/chat"].contains(&short_path.as_str())
        {
            return handle_chat_completions(&state, method, path, headers, body).await;
        }
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "not found", "message": format!("path not supported: {}", path)})),
    )
        .into_response()
}

async fn handle_models() -> Response {
    let body = json!({
        "object": "list",
        "data": [
            {"id": "deepseek-v4-pro", "object": "model", "owned_by": "deepseek"},
            {"id": "deepseek-v4-flash", "object": "model", "owned_by": "deepseek"}
        ]
    });

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json");
    add_cors_headers(&mut builder);

    match builder.body(Body::from(serde_json::to_string(&body).unwrap_or_default())) {
        Ok(r) => r,
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn handle_chat_completions(
    state: &AppState,
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let api_key = match headers
        .get("Authorization")
        .and_then(|v: &HeaderValue| v.to_str().ok())
        .and_then(|v: &str| v.strip_prefix("Bearer "))
    {
        Some(key) => key.to_string(),
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "Missing Authorization: Bearer <api_key> header"})),
            )
                .into_response();
        }
    };

    let body_bytes = match axum::body::to_bytes(body, 1024 * 1024 * 100).await {
        Ok(bytes) => bytes,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("failed to read body: {}", e)})),
            )
                .into_response();
        }
    };

    let mut request_value: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("invalid JSON: {}", e)})),
            )
                .into_response();
        }
    };

    let is_stream = request_value
        .get("stream")
        .and_then(|s: &Value| s.as_bool())
        .unwrap_or(false);

    if state.no_thinking {
        request_value["thinking"] = json!({"type": "disabled"});
        request_value
            .as_object_mut()
            .map(|obj| obj.remove("reasoning_effort"));
        tracing::debug!("  thinking mode disabled");
    } else {
        request_value["reasoning_effort"] = json!("high");
        request_value["thinking"] = json!({"type": "enabled"});
    }

    let model = request_value
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("?");

    let msg_count = request_value
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);

    tracing::info!(
        "{} {}  model={}  messages={}  stream={}",
        method, path, model, msg_count, is_stream
    );

    if state.verbose {
        if let Some(msgs) = request_value
            .get("messages")
            .and_then(|v| v.as_array())
        {
            if let Some(last) = msgs.last() {
                let role = last.get("role").and_then(|v| v.as_str()).unwrap_or("?");
                let content = last
                    .get("content")
                    .and_then(|v| {
                        v.as_str()
                            .map(|s| s.to_string())
                            .or_else(|| serde_json::to_string(v).ok())
                    })
                    .unwrap_or_else(|| "-".to_string());
                let content_preview: String = content.chars().take(120).collect();
                let reasoning = last
                    .get("reasoning_content")
                    .and_then(|v| v.as_str())
                    .map(|r| {
                        let preview: String = r.chars().take(120).collect();
                        format!("  reasoning={preview}")
                    })
                    .unwrap_or_default();
                tracing::debug!(
                    "  last msg: role={}  content={}...{}",
                    role, content_preview, reasoning
                );
            }
        }
    }

    if let Some(messages) = request_value
        .get_mut("messages")
        .and_then(|v: &mut Value| v.as_array_mut())
    {
        let parsed_messages: Vec<crate::types::Message> =
            match serde_json::from_value(Value::Array(messages.clone())) {
                Ok(msgs) => msgs,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": format!("invalid messages: {}", e)})),
                    )
                        .into_response();
                }
            };

        let cached = state.last_reasoning.lock().await;
        let cached_ref: Option<&str> = cached.as_deref();
        let converted = convert::convert_messages(&parsed_messages, cached_ref);
        drop(cached);
        *messages = serde_json::to_value(converted)
            .map(|v: Value| v.as_array().cloned().unwrap_or_default())
            .unwrap_or_default();
    }

    if let Some(functions) = request_value
        .get_mut("functions")
        .and_then(|v: &mut Value| v.as_array())
    {
        let funcs: Vec<crate::types::Function> =
            match serde_json::from_value(Value::Array(functions.clone())) {
                Ok(funcs) => funcs,
                Err(_) => vec![],
            };
        if !funcs.is_empty() {
            let tools = convert::convert_functions_to_tools(&funcs);
            request_value["tools"] = serde_json::to_value(tools).unwrap_or(json!([]));
        }
        if let Some(obj) = request_value.as_object_mut() {
            obj.remove("functions");
        }
    }

    if let Some(tc) = request_value.get("tool_choice").cloned() {
        let tc_val = convert::convert_tool_choice(&Some(tc));
        if let Some(ref new_tc) = tc_val {
            request_value["tool_choice"] = new_tc.clone();
        } else if let Some(obj) = request_value.as_object_mut() {
            obj.remove("tool_choice");
        }
    }

    let upstream_url = format!("{}/chat/completions", state.endpoint);

    let client = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut req_builder = client
        .post(&upstream_url)
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/json");

    if is_stream {
        req_builder = req_builder.header("Accept", "text/event-stream");
    }

    if let Some(accept_language) = headers.get("Accept-Language") {
        req_builder = req_builder.header("Accept-Language", accept_language);
    }

    req_builder = req_builder.json(&request_value);

    if state.verbose {
        let body_str = serde_json::to_string(&request_value).unwrap_or_default();
        let preview: String = body_str.chars().take(500).collect();
        let suffix = if body_str.len() > 500 { "…" } else { "" };
        tracing::debug!(
            "  -> upstream body ({} chars): {}{}",
            body_str.len(), preview, suffix
        );
    }

    match req_builder.send().await {
        Ok(resp) => {
            let status = resp.status();
            let resp_headers = resp.headers().clone();

            if status.is_server_error() || status.is_client_error() {
                match resp.bytes().await {
                    Ok(body_bytes) => {
                        let body_str = String::from_utf8_lossy(&body_bytes);
                        let preview: String = body_str.chars().take(500).collect();
                        tracing::error!(
                            "  <- deepseek error {}: {}",
                            status, preview
                        );
                        let mut builder = Response::builder().status(status);
                        copy_response_headers(&mut builder, &resp_headers);
                        add_cors_headers(&mut builder);
                        match builder.body(Body::from(body_bytes)) {
                            Ok(r) => r,
                            Err(e) => {
                                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                                    .into_response()
                            }
                        }
                    }
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error": e.to_string()})),
                    )
                        .into_response(),
                }
            } else if is_stream {
                let mut builder = Response::builder().status(status);
                builder = builder
                    .header("Content-Type", "text/event-stream")
                    .header("Cache-Control", "no-cache")
                    .header("Connection", "keep-alive");
                add_cors_headers(&mut builder);

                let byte_stream = resp.bytes_stream().map(|chunk| {
                    chunk
                        .map(bytes::Bytes::from)
                        .map_err(|e: reqwest::Error| {
                            std::io::Error::new(std::io::ErrorKind::Other, e)
                        })
                });

                let body = Body::from_stream(byte_stream);

                match builder.body(body) {
                    Ok(r) => r,
                    Err(e) => {
                        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
                    }
                }
            } else {
                match resp.bytes().await {
                    Ok(body_bytes) => {
                        if let Ok(parsed) =
                            serde_json::from_slice::<Value>(&body_bytes)
                        {
                            if let Some(reasoning) = parsed
                                .get("choices")
                                .and_then(|c| c.as_array())
                                .and_then(|a| a.first())
                                .and_then(|c| c.get("message"))
                                .and_then(|m| m.get("reasoning_content"))
                                .and_then(|r| r.as_str())
                            {
                                if !reasoning.is_empty() {
                                    let mut cache = state.last_reasoning.lock().await;
                                    *cache = Some(reasoning.to_string());
                                    tracing::debug!("  cached reasoning_content");
                                }
                            }
                        }

                        let mut builder = Response::builder().status(status);
                        copy_response_headers(&mut builder, &resp_headers);
                        add_cors_headers(&mut builder);
                        match builder.body(Body::from(body_bytes)) {
                            Ok(r) => r,
                            Err(e) => {
                                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                                    .into_response()
                            }
                        }
                    }
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error": e.to_string()})),
                    )
                        .into_response(),
                }
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": format!("failed to reach DeepSeek: {}", e)})),
        )
            .into_response(),
    }
}

fn copy_response_headers(
    builder: &mut axum::http::response::Builder,
    headers: &HeaderMap,
) {
    for (name, value) in headers.iter() {
        let n = name.as_str().to_lowercase();
        match n.as_str() {
            "content-length" | "content-encoding" | "transfer-encoding" | "connection" => {
                continue;
            }
            _ => {}
        }
        if let Some(h) = builder.headers_mut() {
            h.insert(
                name.clone(),
                HeaderValue::from_bytes(value.as_bytes()).unwrap_or(HeaderValue::from_static("")),
            );
        }
    }
}

fn add_cors_headers(builder: &mut axum::http::response::Builder) {
    if let Some(h) = builder.headers_mut() {
        h.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        h.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("POST, GET, OPTIONS"),
        );
        h.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("*"),
        );
    }
}
