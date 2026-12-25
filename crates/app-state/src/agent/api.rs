use std::sync::Arc;

use axum::extract::rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection, StringRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use super::{Access, BundledCore, Preferences, Sources, changes, config, control, core, diagnostics, records, runtime, settings};
use crate::docs::{Docs, Language, Page};
use crate::{Error, ErrorKind};

pub(super) const PREFIX: &str = "/api/v1";
const GUIDE: &str = "monobox/agent.md";
const CAPABILITIES: [&str; 24] = [
    "info", "docs", "schema", "status", "snapshot", "traffic", "outbounds", "groups", "mode", "providers", "connections", "logs", "profiles", "config",
    "settings", "system_proxy", "profiles_write", "remote_profiles", "settings_write", "backups", "core_control", "runtime_control", "diagnostics", "dns_queries",
];
pub(super) const DEFAULT_LIMIT: usize = 50;

#[derive(Clone)]
pub(super) struct Api {
    preferences: watch::Receiver<Option<Preferences>>,
    listening: watch::Receiver<()>,
    bundled: Arc<BundledCore>,
    pub(super) sources: Arc<Sources>,
}

impl Api {
    fn is_listening(&self) -> bool {
        self.listening.has_changed().is_ok()
    }
}

pub(super) fn router(preferences: watch::Receiver<Option<Preferences>>, listening: watch::Receiver<()>, bundled: Arc<BundledCore>, sources: Arc<Sources>) -> Router {
    let api = Api { preferences, listening, bundled, sources };
    let content_limit = || DefaultBodyLimit::max(helper_api::MAX_CONFIG_BYTES);
    let changes = Router::new()
        .route("/profiles", post(changes::create))
        .route("/profiles/{id}", patch(changes::edit))
        .route("/profiles/{id}", delete(changes::remove))
        .route("/profiles/{id}/content", put(changes::save).layer(content_limit()))
        .route("/profiles/{id}/duplicate", post(changes::duplicate))
        .route("/profiles/{id}/select", post(changes::select))
        .route("/profiles/{id}/update", post(changes::update))
        .route("/settings", patch(settings::edit))
        .route("/backups", post(changes::back_up))
        .route("/core/switches", put(core::switch))
        .route("/core/restart", post(core::restart))
        .route("/groups/{tag}/selection", put(control::select))
        .route("/mode", put(control::set_mode))
        .route("/providers/{tag}/update", post(control::update_provider))
        .route("/connections/{id}", delete(control::close_connection))
        .route("/connections/actions/close-all", post(control::close_all_connections))
        .route("/logs/actions/clear", post(control::clear_logs))
        .route("/dns/cache", delete(control::clear_dns_cache))
        .route_layer(middleware::from_fn_with_state(api.clone(), require_full_access));
    let routes = Router::new()
        .route("/info", get(info))
        .route("/capabilities", get(capabilities))
        .route("/agent.md", get(guide))
        .route("/docs", get(list))
        .route("/docs/search", get(search))
        .route("/docs/{*path}", get(read))
        .route("/schema.json", get(schema))
        .route("/status", get(runtime::status))
        .route("/snapshot", get(runtime::snapshot))
        .route("/traffic", get(runtime::traffic))
        .route("/outbounds", get(runtime::outbounds))
        .route("/groups", get(runtime::groups))
        .route("/groups/{tag}", get(runtime::group))
        .route("/mode", get(runtime::mode))
        .route("/providers", get(runtime::providers))
        .route("/providers/{tag}", get(runtime::provider))
        .route("/outbounds/{tag}/test", post(control::test_outbound))
        .route("/groups/actions/test", post(control::test_groups))
        .route("/providers/{tag}/test", post(control::test_provider))
        .route("/connections", get(records::connections))
        .route("/connections/{id}", get(records::connection))
        .route("/logs", get(records::logs))
        .route("/logs/startup", get(records::startup))
        .route("/dns/queries", get(diagnostics::queries))
        .route("/diagnostics/network", post(diagnostics::network))
        .route("/diagnostics/dns", post(diagnostics::query))
        .route("/profiles", get(config::profiles))
        .route("/profiles/{id}", get(config::profile))
        .route("/profiles/{id}/content", get(config::content))
        .route("/config/source", get(config::source))
        .route("/config/runtime", get(config::runtime))
        .route("/config/check", post(config::check).layer(content_limit()))
        .route("/settings", get(config::settings))
        .route("/system-proxy", get(config::system_proxy))
        .merge(changes);
    Router::new()
        .nest(PREFIX, routes)
        .fallback(async || Failure::new(StatusCode::NOT_FOUND, "no such endpoint"))
        .method_not_allowed_fallback(async || Failure::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"))
        .layer(middleware::from_fn_with_state(api.clone(), authorize))
        .with_state(api)
}

pub(super) struct Failure {
    status: StatusCode,
    message: String,
}

impl Failure {
    pub(super) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }

    pub(super) fn internal(error: impl ToString) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    }

    pub(super) fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }

    fn code(&self) -> &'static str {
        match self.status {
            StatusCode::BAD_REQUEST => "invalid_request",
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
            StatusCode::CONFLICT => "conflict",
            StatusCode::PAYLOAD_TOO_LARGE => "too_large",
            StatusCode::UNPROCESSABLE_ENTITY => "invalid_config",
            StatusCode::BAD_GATEWAY => "download_failed",
            StatusCode::SERVICE_UNAVAILABLE => "unavailable",
            _ => "internal",
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let body = Json(json!({ "error": { "code": self.code(), "message": self.message } }));
        match self.status {
            StatusCode::UNAUTHORIZED => (self.status, [(header::WWW_AUTHENTICATE, "Bearer")], body).into_response(),
            status => (status, body).into_response(),
        }
    }
}

impl From<QueryRejection> for Failure {
    fn from(rejection: QueryRejection) -> Self {
        Self::new(StatusCode::BAD_REQUEST, rejection.body_text())
    }
}

impl From<PathRejection> for Failure {
    fn from(rejection: PathRejection) -> Self {
        Self::new(StatusCode::BAD_REQUEST, rejection.body_text())
    }
}

impl From<StringRejection> for Failure {
    fn from(rejection: StringRejection) -> Self {
        Self::new(rejection.status(), rejection.body_text())
    }
}

impl From<BytesRejection> for Failure {
    fn from(rejection: BytesRejection) -> Self {
        Self::new(rejection.status(), rejection.body_text())
    }
}

impl From<JsonRejection> for Failure {
    fn from(rejection: JsonRejection) -> Self {
        let status = match rejection.status() {
            StatusCode::PAYLOAD_TOO_LARGE => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::BAD_REQUEST,
        };
        Self::new(status, rejection.body_text())
    }
}

async fn authorize(State(api): State<Api>, request: Request, next: Next) -> Response {
    let authorized = api.is_listening() && api.preferences.borrow().as_ref().is_some_and(|saved| bearer(request.headers()) == Some(saved.key.expose()));
    if authorized { next.run(request).await } else { Failure::new(StatusCode::UNAUTHORIZED, "missing or invalid access key").into_response() }
}

async fn require_full_access(State(api): State<Api>, request: Request, next: Next) -> Response {
    let full = api.preferences.borrow().as_ref().is_some_and(|saved| saved.access == Access::Full);
    if full { next.run(request).await } else { Failure::new(StatusCode::FORBIDDEN, "full access is required").into_response() }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, key) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(key.trim())
}

async fn info(State(api): State<Api>) -> Json<serde_json::Value> {
    Json(json!({
        "monobox_version": env!("CARGO_PKG_VERSION"),
        "bundled_core_version": api.bundled.version.get(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    }))
}

async fn capabilities(State(api): State<Api>) -> Json<serde_json::Value> {
    let access = api.preferences.borrow().as_ref().map(|saved| saved.access);
    Json(json!({ "access": access, "capabilities": CAPABILITIES }))
}

async fn guide(State(api): State<Api>) -> Result<Response, Failure> {
    Ok(markdown(with_docs(&api, |docs| docs.read(GUIDE, None)).await?.map_err(Failure::internal)?))
}

async fn list(State(api): State<Api>) -> Result<impl IntoResponse, Failure> {
    let documents = with_docs(&api, |docs| docs.list()).await?.map_err(Failure::internal)?;
    Ok(Json(json!({ "documents": documents })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
    lang: Option<Language>,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

async fn search(State(api): State<Api>, query: Result<Query<Search>, QueryRejection>) -> Result<impl IntoResponse, Failure> {
    let Query(Search { q, lang, limit }) = query?;
    if q.trim().is_empty() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "q is empty"));
    }
    let mut results = with_docs(&api, move |docs| docs.search(&q, lang)).await?.map_err(Failure::internal)?;
    let total = results.len();
    results.truncate(limit);
    Ok(Json(json!({ "total": total, "results": results })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    from: Option<String>,
}

async fn read(State(api): State<Api>, path: Result<Path<String>, PathRejection>, query: Result<Query<Read>, QueryRejection>) -> Result<Response, Failure> {
    let Path(path) = path?;
    let Query(Read { from }) = query?;
    let target = path.clone();
    let page = with_docs(&api, move |docs| docs.read(&path, from.as_deref())).await?;
    page.map(markdown).map_err(|error| match error.kind() {
        ErrorKind::FileNotFound => Failure::new(StatusCode::NOT_FOUND, format!("no such document: {target}")),
        _ => Failure::internal(error),
    })
}

async fn schema(State(api): State<Api>) -> Result<Response, Failure> {
    let schema = api.bundled.schema.get().ok_or_else(|| Failure::unavailable("the schema is not loaded"))?;
    Ok(Json(schema.document()).into_response())
}

async fn with_docs<T: Send + 'static>(api: &Api, call: impl FnOnce(Docs) -> Result<T, Error> + Send + 'static) -> Result<Result<T, Error>, Failure> {
    let docs = api.bundled.docs.clone().ok_or_else(|| Failure::unavailable("no docs are shipped with this build"))?;
    tokio::task::spawn_blocking(move || call(docs)).await.map_err(Failure::internal)
}

fn markdown(page: Page) -> Response {
    let location = format!("{PREFIX}/docs/{}", page.path);
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_owned()), (header::CONTENT_LOCATION, location)], page.content).into_response()
}
