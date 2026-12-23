//! JSON-RPC 2.0 + WebSocket API server (`dc-rpc`) built on `axum`.
//! Replaces legacy `eiskaltdcpp-daemon` (`jsoncpp` / `jsonrpc-cpp` / `xmlrpcserver`).

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use dc_core::{DcEngineHandle, SearchQuery};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Clone)]
pub struct RpcState {
    pub engine: DcEngineHandle,
    pub shutdown: Arc<Notify>,
}

#[derive(Debug, Deserialize)]
pub struct RpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct RpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcErrorObj>,
}

#[derive(Debug, Serialize)]
pub struct RpcErrorObj {
    pub code: i32,
    pub message: String,
}

impl RpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(RpcErrorObj {
                code,
                message: message.into(),
            }),
        }
    }
}

pub fn router(engine: DcEngineHandle, shutdown: Arc<Notify>) -> Router {
    let state = RpcState { engine, shutdown };
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/jsonrpc", post(handle_jsonrpc))
        .route("/ws", get(handle_ws))
        .with_state(state)
}

async fn handle_jsonrpc(
    State(state): State<RpcState>,
    Json(req): Json<RpcRequest>,
) -> Json<RpcResponse> {
    let id = req.id.clone().unwrap_or(Value::Null);
    let resp = dispatch_method(&state, &req.method, &req.params, id).await;
    Json(resp)
}

async fn handle_ws(ws: WebSocketUpgrade, State(state): State<RpcState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| ws_loop(socket, state))
}

async fn ws_loop(mut socket: WebSocket, state: RpcState) {
    let mut rx = state.engine.subscribe();
    while let Ok(evt) = rx.recv().await {
        if let Ok(text) = serde_json::to_string(&evt) {
            if socket.send(Message::Text(text)).await.is_err() {
                break;
            }
        }
    }
}

pub async fn dispatch_method(
    state: &RpcState,
    method: &str,
    params: &Value,
    id: Value,
) -> RpcResponse {
    let eng = &state.engine;
    match method {
        "show.version" => RpcResponse::ok(
            id,
            json!({ "version": env!("CARGO_PKG_VERSION"), "name": "frostdc" }),
        ),
        "show.ratio" => {
            let snap = eng.snapshot();
            RpcResponse::ok(
                id,
                json!({
                    "share_files": snap.share_files,
                    "share_bytes": snap.share_bytes,
                    "dht_nodes": snap.dht_nodes,
                    "geoip_loaded": snap.geoip_loaded,
                    "hubs_connected": snap.hubs.iter().filter(|h| h.connected).count(),
                }),
            )
        }
        "hub.add" => {
            let Some(url) = params.get("huburl").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: huburl");
            };
            match eng.connect_hub(url, Vec::new()).await {
                Ok(()) => RpcResponse::ok(id, json!(true)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "hub.del" => {
            let Some(url) = params.get("huburl").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: huburl");
            };
            eng.disconnect_hub(url).await;
            RpcResponse::ok(id, json!(true))
        }
        "hub.list" => {
            let snap = eng.snapshot();
            let list: Vec<Value> = snap
                .hubs
                .into_iter()
                .map(|h| {
                    json!({
                        "url": h.url,
                        "name": h.name,
                        "status": h.status,
                        "connected": h.connected,
                        "users": h.users.len(),
                    })
                })
                .collect();
            RpcResponse::ok(id, json!(list))
        }
        "hub.say" => {
            let Some(url) = params.get("huburl").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: huburl");
            };
            let Some(msg) = params.get("message").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: message");
            };
            match eng.send_hub_message(url, msg).await {
                Ok(()) => RpcResponse::ok(id, json!(true)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "hub.pm" => {
            let (Some(url), Some(nick), Some(msg)) = (
                params.get("huburl").and_then(|v| v.as_str()),
                params.get("nick").and_then(|v| v.as_str()),
                params.get("message").and_then(|v| v.as_str()),
            ) else {
                return RpcResponse::err(id, -32602, "missing params: huburl, nick, message");
            };
            match eng.send_pm(url, nick, msg).await {
                Ok(()) => RpcResponse::ok(id, json!(true)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "search.send" => {
            let text = params
                .get("searchstring")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let tth = params
                .get("tth")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            eng.search(SearchQuery {
                text,
                tth,
                ..Default::default()
            })
            .await;
            RpcResponse::ok(id, json!(true))
        }
        "search.getresults" => {
            let results = eng.snapshot().search_results;
            RpcResponse::ok(id, json!(results))
        }
        "search.clear" => {
            eng.clear_search_results();
            RpcResponse::ok(id, json!(true))
        }
        "magnet.add" => {
            let Some(uri) = params.get("magnet").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: magnet");
            };
            match eng.add_magnet(uri).await {
                Ok(m) => RpcResponse::ok(id, json!({ "tth": m.tth.to_base32(), "name": m.name })),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "queue.add" => {
            let Some(tth) = params.get("tth").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: tth");
            };
            let name = params
                .get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or(tth);
            let size = params.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            match eng.add_queue_item(tth, name, size) {
                Ok(()) => RpcResponse::ok(id, json!(true)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "queue.list" => RpcResponse::ok(id, json!(eng.snapshot().queue)),
        "queue.remove" => {
            let Some(tth) = params.get("tth").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: tth");
            };
            match eng.remove_queue_item(tth) {
                Ok(n) => RpcResponse::ok(id, json!(n)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "share.add" => {
            let Some(dir) = params.get("directory").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: directory");
            };
            let vname = params
                .get("virtname")
                .and_then(|v| v.as_str())
                .unwrap_or("Share");
            match eng.add_share_dir(vname, dir) {
                Ok(()) => RpcResponse::ok(id, json!(true)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "share.del" => {
            let Some(dir) = params.get("directory").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: directory");
            };
            match eng.remove_share_dir(dir) {
                Ok(n) => RpcResponse::ok(id, json!(n)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "share.list" => match eng.storage().list_share_roots() {
            Ok(roots) => RpcResponse::ok(id, json!(roots)),
            Err(e) => RpcResponse::err(id, -32000, e.to_string()),
        },
        "share.refresh" => {
            eng.refresh_share_async();
            RpcResponse::ok(id, json!(true))
        }
        "hublist.refresh" => {
            let (count, errors) = eng.refresh_hublists().await;
            RpcResponse::ok(id, json!({ "count": count, "errors": errors }))
        }
        "hublist.get" => RpcResponse::ok(id, json!(eng.snapshot().public_hubs)),
        "dht.status" => {
            let snap = eng.snapshot();
            RpcResponse::ok(
                id,
                json!({ "enabled": snap.config.enable_dht, "nodes": snap.dht_nodes }),
            )
        }
        "geoip.update" => match eng.update_geoip().await {
            Ok(bytes) => RpcResponse::ok(id, json!({ "bytes": bytes })),
            Err(e) => RpcResponse::err(id, -32000, e.to_string()),
        },
        "geoip.lookup" => {
            let Some(ip) = params.get("ip").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: ip");
            };
            RpcResponse::ok(id, json!(eng.geoip().lookup_str(ip)))
        }
        "config.migrate" => {
            let Some(dir) = params.get("legacy_dir").and_then(|v| v.as_str()) else {
                return RpcResponse::err(id, -32602, "missing param: legacy_dir");
            };
            match eng.migrate_legacy(Path::new(dir)) {
                Ok(rep) => RpcResponse::ok(id, json!(rep)),
                Err(e) => RpcResponse::err(id, -32000, e.to_string()),
            }
        }
        "daemon.stop" => {
            state.shutdown.notify_waiters();
            RpcResponse::ok(id, json!(true))
        }
        other => RpcResponse::err(id, -32601, format!("method not found: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_core::DcEngine;
    use dc_storage::AppPaths;
    use tempfile::TempDir;

    #[tokio::test]
    async fn jsonrpc_show_version_and_queue_flow() {
        let dir = TempDir::new().unwrap();
        let mut paths = AppPaths::discover(Some(dir.path()));
        paths.downloads_dir = dir.path().join("dl");
        let engine = DcEngine::start(paths).await.unwrap();
        let state = RpcState {
            engine: engine.handle(),
            shutdown: Arc::new(Notify::new()),
        };

        let ver = dispatch_method(&state, "show.version", &json!({}), json!(1)).await;
        assert!(ver.error.is_none());
        assert_eq!(ver.result.unwrap()["name"], "frostdc");

        let add = dispatch_method(
            &state,
            "queue.add",
            &json!({ "tth": "LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ", "filename": "empty.txt", "size": 0 }),
            json!(2),
        )
        .await;
        assert!(add.error.is_none());

        let list = dispatch_method(&state, "queue.list", &json!({}), json!(3)).await;
        assert_eq!(list.result.unwrap().as_array().unwrap().len(), 1);

        let unknown = dispatch_method(&state, "no.such.method", &json!({}), json!(4)).await;
        assert_eq!(unknown.error.unwrap().code, -32601);

        engine.handle().shutdown().await;
    }
}
