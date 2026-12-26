//! Axum HTTP/WebSocket routes matching `docs/architecture.md` with per-event authz.

use crate::invitations::{ChannelGrantSelection, create_invitation, redeem_invitation};
use crate::membership::revoke_member;
use crate::permissions::{GrantAccess, HomeAction, InviteRole, authorize, lookup_home_role};
use crate::security::{RateLimiter, validate_origin_and_csrf};
use crate::sessions::{SESSION_COOKIE_NAME, validate_session};
use crate::web_views::{list_filtered_summary, list_user_homes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tuya_domain::{ChannelId, Clock, HomeId, UserId};

const MOBILE_HTML: &str = include_str!("mobile.html");

/// Event emitted internally to WebSocket subscribers before per-subscriber grant checks.
#[derive(Debug, Clone)]
pub struct BroadcastEvent {
    pub home_id: HomeId,
    pub channel_id: Option<ChannelId>,
    pub revoked_user_id: Option<UserId>,
    pub payload: Value,
}

/// Control execution outcome returned by the daemon backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlOutcome {
    Confirmed { revision: u64 },
    Unknown { message: String },
    Offline { message: String },
}

/// Substitution boundary for executing authorized channel writes from HTTP routes.
pub trait WebControlBackend: Send + Sync {
    fn set_channel_state(
        &self,
        home_id: &HomeId,
        actor_id: &UserId,
        request_id: &str,
        channel_id: &ChannelId,
        value: bool,
    ) -> ControlOutcome;
}

/// Shared state mounted on the Axum web router.
pub struct WebAppState {
    pub public_origin: String,
    pub conn: Mutex<Connection>,
    pub csrf_tokens: Mutex<HashMap<String, String>>,
    pub rate_limiter: Mutex<RateLimiter>,
    pub clock: Arc<dyn Clock + Send + Sync>,
    pub control: Arc<dyn WebControlBackend>,
    pub events: broadcast::Sender<BroadcastEvent>,
}

/// Build the household HTTP/WebSocket router matching `docs/architecture.md`.
pub fn build_web_router(state: Arc<WebAppState>) -> Router {
    Router::new()
        .route("/", get(mobile_panel))
        .route("/v1/homes", get(get_homes))
        .route("/v1/homes/{home}/channels", get(get_channels))
        .route("/v1/homes/{home}/summary", get(get_summary))
        .route(
            "/v1/homes/{home}/channels/{channel}/state",
            put(put_channel_state),
        )
        .route("/v1/homes/{home}/invitations", post(post_invitation))
        .route("/v1/invitations/accept", post(post_accept_invitation))
        .route("/v1/homes/{home}/members/{user}", delete(delete_member))
        .route("/v1/events", get(ws_events))
        .with_state(state)
}

/// Recheck whether `user_id` may receive `event` in `home_id` right before delivery.
pub fn allow_event_delivery(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    event: &BroadcastEvent,
    now_ms: u64,
) -> Result<bool, crate::error::SharingError> {
    if &event.home_id != home_id {
        return Ok(false);
    }
    let Some(role) = lookup_home_role(conn, home_id, user_id, now_ms)? else {
        return Ok(false);
    };
    let Some(ref ch_id) = event.channel_id else {
        return Ok(true);
    };
    let grant_raw: Option<String> = conn
        .query_row(
            "SELECT access FROM grants WHERE home_id = ?1 AND user_id = ?2 AND channel_id = ?3;",
            params![home_id.as_str(), user_id.as_str(), ch_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| crate::error::SharingError::Storage(e.to_string()))?;
    let grant = grant_raw.as_deref().map(GrantAccess::parse).transpose()?;
    Ok(authorize(Some(role), HomeAction::ViewChannel { grant }))
}

fn no_store_response(mut resp: Response) -> Response {
    let headers = resp.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    no_store_response((status, Json(json!({ "code": code, "message": message }))).into_response())
}

fn extract_session_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        if let Some((name, value)) = part.trim().split_once('=')
            && name == SESSION_COOKIE_NAME
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

fn authenticate(state: &WebAppState, headers: &HeaderMap) -> Result<(String, UserId), Response> {
    let Some(token) = extract_session_token(headers) else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "session_expired",
            "Session missing or expired. Sign in again.",
        ));
    };
    let conn = state.conn.lock().map_err(|_| {
        json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "Storage unavailable.",
        )
    })?;
    let user_id = validate_session(&conn, &token, state.clock.now_ms()).map_err(|_| {
        json_error(
            StatusCode::UNAUTHORIZED,
            "session_expired",
            "Session expired or revoked. Sign in again.",
        )
    })?;
    Ok((token, user_id))
}

fn check_mutation_csrf(
    state: &WebAppState,
    headers: &HeaderMap,
    token: &str,
) -> Result<(), Response> {
    let req_origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let req_csrf = headers.get("x-csrf-token").and_then(|v| v.to_str().ok());
    let expected_csrf = state
        .csrf_tokens
        .lock()
        .ok()
        .and_then(|m| m.get(token).cloned())
        .unwrap_or_default();
    validate_origin_and_csrf(&state.public_origin, req_origin, &expected_csrf, req_csrf)
        .map_err(|err| json_error(StatusCode::FORBIDDEN, "csrf_or_origin", &err.to_string()))
}

async fn mobile_panel() -> Response {
    no_store_response(Html(MOBILE_HTML).into_response())
}

async fn get_homes(State(state): State<Arc<WebAppState>>, headers: HeaderMap) -> Response {
    let (_, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let result = state
        .conn
        .lock()
        .map_err(|_| "unavailable".to_owned())
        .and_then(|conn| {
            list_user_homes(&conn, &user_id, state.clock.now_ms()).map_err(|e| e.to_string())
        });
    match result {
        Ok(homes) => {
            no_store_response((StatusCode::OK, Json(json!({ "homes": homes }))).into_response())
        }
        Err(_) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        ),
    }
}

async fn get_channels(
    State(state): State<Arc<WebAppState>>,
    Path(home): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (_, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let Ok(home_id) = HomeId::new(home) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_home", "Invalid home id.");
    };
    let Ok(conn) = state.conn.lock() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        );
    };
    match list_filtered_summary(&conn, &home_id, &user_id, state.clock.now_ms()) {
        Ok(summary) => no_store_response(
            (
                StatusCode::OK,
                Json(json!({ "channels": summary.channels })),
            )
                .into_response(),
        ),
        Err(_) => json_error(StatusCode::FORBIDDEN, "forbidden", "Access denied."),
    }
}

async fn get_summary(
    State(state): State<Arc<WebAppState>>,
    Path(home): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (_, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let Ok(home_id) = HomeId::new(home) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_home", "Invalid home id.");
    };
    let Ok(conn) = state.conn.lock() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        );
    };
    match list_filtered_summary(&conn, &home_id, &user_id, state.clock.now_ms()) {
        Ok(summary) => no_store_response((StatusCode::OK, Json(summary)).into_response()),
        Err(_) => json_error(StatusCode::FORBIDDEN, "forbidden", "Access denied."),
    }
}

#[derive(Deserialize)]
struct SetStateBody {
    request_id: String,
    value: bool,
}

async fn put_channel_state(
    State(state): State<Arc<WebAppState>>,
    Path((home, channel)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<SetStateBody>,
) -> Response {
    let (token, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_mutation_csrf(&state, &headers, &token) {
        return resp;
    }
    let (Ok(home_id), Ok(channel_id)) = (HomeId::new(home), ChannelId::new(channel)) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_id",
            "Invalid home or channel id.",
        );
    };
    let may_control = {
        let Ok(conn) = state.conn.lock() else {
            return json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "sleeping",
                "Controller unavailable.",
            );
        };
        list_filtered_summary(&conn, &home_id, &user_id, state.clock.now_ms())
            .ok()
            .and_then(|s| s.channels.into_iter().find(|c| c.id == channel_id.as_str()))
            .is_some_and(|c| c.may_control)
    };
    if !may_control {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Control permission denied.",
        );
    }
    match state.control.set_channel_state(
        &home_id,
        &user_id,
        &body.request_id,
        &channel_id,
        body.value,
    ) {
        ControlOutcome::Confirmed { revision } => {
            let _ = state.events.send(BroadcastEvent {
                home_id,
                channel_id: Some(channel_id.clone()),
                revoked_user_id: None,
                payload: json!({
                    "event": "observation",
                    "channel": channel_id.as_str(),
                    "value": body.value,
                    "revision": revision,
                }),
            });
            no_store_response(
                (
                    StatusCode::OK,
                    Json(json!({ "status": "confirmed", "revision": revision })),
                )
                    .into_response(),
            )
        }
        ControlOutcome::Unknown { message } => no_store_response(
            (
                StatusCode::ACCEPTED,
                Json(json!({ "status": "unknown", "message": message })),
            )
                .into_response(),
        ),
        ControlOutcome::Offline { message } => {
            json_error(StatusCode::SERVICE_UNAVAILABLE, "offline", &message)
        }
    }
}

#[derive(Deserialize)]
struct GrantBody {
    channel_id: String,
    access: String,
}

#[derive(Deserialize)]
struct CreateInviteBody {
    role: String,
    #[serde(default)]
    grants: Vec<GrantBody>,
    expires_ms: u64,
    preview_confirmed: bool,
}

async fn post_invitation(
    State(state): State<Arc<WebAppState>>,
    Path(home): Path<String>,
    headers: HeaderMap,
    Json(body): Json<CreateInviteBody>,
) -> Response {
    let (token, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_mutation_csrf(&state, &headers, &token) {
        return resp;
    }
    let (Ok(home_id), Ok(role)) = (HomeId::new(home), InviteRole::parse(&body.role)) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "Invalid home or role.",
        );
    };
    let mut grants = Vec::with_capacity(body.grants.len());
    for g in body.grants {
        let (Ok(ch), Ok(acc)) = (ChannelId::new(g.channel_id), GrantAccess::parse(&g.access))
        else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Invalid grant entry.",
            );
        };
        grants.push(ChannelGrantSelection {
            channel_id: ch,
            access: acc,
        });
    }
    let Ok(mut conn) = state.conn.lock() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        );
    };
    let accept_url = format!("{}/accept", state.public_origin);
    match create_invitation(
        &mut conn,
        &home_id,
        &user_id,
        role,
        &grants,
        &accept_url,
        body.expires_ms,
        state.clock.now_ms(),
        body.preview_confirmed,
    ) {
        Ok(inv) => no_store_response(
            (
                StatusCode::CREATED,
                Json(json!({
                    "invitation_id": inv.invitation_id,
                    "fragment_url": inv.fragment_url,
                    "expires_ms": inv.preview.expires_ms,
                })),
            )
                .into_response(),
        ),
        Err(err) => json_error(StatusCode::FORBIDDEN, "invite_denied", &err.to_string()),
    }
}

#[derive(Deserialize)]
struct AcceptInviteBody {
    token: String,
}

async fn post_accept_invitation(
    State(state): State<Arc<WebAppState>>,
    headers: HeaderMap,
    Json(body): Json<AcceptInviteBody>,
) -> Response {
    let (session_tok, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_mutation_csrf(&state, &headers, &session_tok) {
        return resp;
    }
    if let Ok(mut limiter) = state.rate_limiter.lock()
        && let Err(err) =
            limiter.check_and_record(&format!("accept:{user_id}"), state.clock.now_ms())
    {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            &err.to_string(),
        );
    }
    let Ok(mut conn) = state.conn.lock() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        );
    };
    match redeem_invitation(&mut conn, Some(&user_id), &body.token, state.clock.now_ms()) {
        Ok(redeemed) => no_store_response(
            (
                StatusCode::OK,
                Json(json!({
                    "home_id": redeemed.home_id.as_str(),
                    "role": redeemed.role.as_str(),
                    "grants_copied": redeemed.grants_copied,
                })),
            )
                .into_response(),
        ),
        Err(err) => json_error(StatusCode::BAD_REQUEST, "invite_rejected", &err.to_string()),
    }
}

async fn delete_member(
    State(state): State<Arc<WebAppState>>,
    Path((home, user)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let (token, actor_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    if let Err(resp) = check_mutation_csrf(&state, &headers, &token) {
        return resp;
    }
    let (Ok(home_id), Ok(target_id)) = (HomeId::new(home), UserId::new(user)) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_id",
            "Invalid home or user id.",
        );
    };
    let Ok(mut conn) = state.conn.lock() else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "sleeping",
            "Controller unavailable.",
        );
    };
    match revoke_member(
        &mut conn,
        &home_id,
        &actor_id,
        &target_id,
        state.clock.now_ms(),
    ) {
        Ok(effect) => {
            let _ = state.events.send(BroadcastEvent {
                home_id,
                channel_id: None,
                revoked_user_id: Some(target_id),
                payload: json!({ "event": "revoked" }),
            });
            no_store_response(
                (
                    StatusCode::OK,
                    Json(json!({
                        "revoked": effect.revoked_user_id.as_str(),
                        "invalidated_invitations": effect.invalidated_invitations,
                        "cancelled_commands": effect.cancelled_commands,
                    })),
                )
                    .into_response(),
            )
        }
        Err(err) => json_error(StatusCode::FORBIDDEN, "forbidden", &err.to_string()),
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    home: String,
}

async fn ws_events(
    State(state): State<Arc<WebAppState>>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let (_, user_id) = match authenticate(&state, &headers) {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if origin != Some(state.public_origin.as_str()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_mismatch",
            "Invalid WebSocket origin.",
        );
    }
    let Ok(home_id) = HomeId::new(query.home) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_home", "Invalid home id.");
    };
    let snapshot = {
        let Ok(conn) = state.conn.lock() else {
            return json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "sleeping",
                "Controller unavailable.",
            );
        };
        match list_filtered_summary(&conn, &home_id, &user_id, state.clock.now_ms()) {
            Ok(s) => s,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "forbidden", "Access denied."),
        }
    };
    let mut rx = state.events.subscribe();
    let app = Arc::clone(&state);
    no_store_response(
        ws.on_upgrade(move |socket| async move {
            handle_ws_loop(socket, app, home_id, user_id, snapshot.channels, &mut rx).await;
        })
        .into_response(),
    )
}

async fn handle_ws_loop(
    mut socket: WebSocket,
    state: Arc<WebAppState>,
    home_id: HomeId,
    user_id: UserId,
    initial_channels: Vec<crate::web_views::ChannelViewDto>,
    rx: &mut broadcast::Receiver<BroadcastEvent>,
) {
    let snap = json!({ "event": "snapshot", "channels": initial_channels });
    if socket
        .send(Message::Text(snap.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    while let Ok(ev) = rx.recv().await {
        if ev.revoked_user_id.as_ref() == Some(&user_id) && ev.home_id == home_id {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        let allowed = state
            .conn
            .lock()
            .ok()
            .and_then(|conn| {
                allow_event_delivery(&conn, &home_id, &user_id, &ev, state.clock.now_ms()).ok()
            })
            .unwrap_or(false);
        if !allowed {
            continue;
        }
        if socket
            .send(Message::Text(ev.payload.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
}
