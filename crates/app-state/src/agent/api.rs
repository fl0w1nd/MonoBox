use std::sync::Arc;

use axum::extract::rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection, StringRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouterExt};
use utoipa_axum::routes;

use super::{Access, BundledCore, Preferences, Sources, changes, config, control, core, diagnostics, records, runtime, settings, spec};
use crate::docs::{Docs, Entry, Language, Match, Page};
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
    let changing = OpenApiRouter::new()
        .routes(spec::with_optional_body(routes!(changes::create)))
        .routes(routes!(changes::edit))
        .routes(routes!(changes::remove))
        .routes(routes!(changes::save).layer(content_limit()))
        .routes(routes!(changes::duplicate))
        .routes(routes!(changes::select))
        .routes(routes!(changes::update))
        .routes(routes!(settings::edit))
        .routes(routes!(changes::back_up))
        .routes(routes!(core::switch))
        .routes(routes!(core::restart))
        .routes(routes!(control::select))
        .routes(routes!(control::set_mode))
        .routes(routes!(control::update_provider))
        .routes(routes!(control::close_connection))
        .routes(routes!(control::close_all_connections))
        .routes(routes!(control::clear_logs))
        .routes(routes!(control::clear_dns_cache))
        .route_layer(middleware::from_fn_with_state(api.clone(), require_full_access));
    let reading = OpenApiRouter::new()
        .routes(routes!(info))
        .routes(routes!(capabilities))
        .routes(routes!(guide))
        .routes(routes!(list))
        .routes(routes!(search))
        .routes(routes!(read))
        .routes(routes!(schema))
        .routes(routes!(runtime::status))
        .routes(routes!(runtime::snapshot))
        .routes(routes!(runtime::traffic))
        .routes(routes!(runtime::outbounds))
        .routes(routes!(runtime::groups))
        .routes(routes!(runtime::group))
        .routes(routes!(runtime::mode))
        .routes(routes!(runtime::providers))
        .routes(routes!(runtime::provider))
        .routes(routes!(control::test_outbound))
        .routes(routes!(control::test_groups))
        .routes(routes!(control::test_provider))
        .routes(routes!(records::connections))
        .routes(routes!(records::connection))
        .routes(routes!(records::logs))
        .routes(routes!(records::startup))
        .routes(routes!(diagnostics::queries))
        .routes(routes!(diagnostics::network))
        .routes(routes!(diagnostics::query))
        .routes(routes!(config::profiles))
        .routes(routes!(config::profile))
        .routes(routes!(config::content))
        .routes(routes!(config::source))
        .routes(routes!(config::runtime))
        .routes(routes!(config::check).layer(content_limit()))
        .routes(routes!(config::settings))
        .routes(routes!(config::system_proxy));
    let (routes, document) = spec::split(spec::needs(reading, Access::ReadOnly).merge(spec::needs(changing, Access::Full)));
    let routes = routes.route("/openapi.json", get(async move || Json(document)));
    Router::new()
        .nest(PREFIX, routes)
        .fallback(async || Failure::new(StatusCode::NOT_FOUND, "no such endpoint"))
        .method_not_allowed_fallback(async || Failure::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"))
        .layer(middleware::from_fn_with_state(api.clone(), authorize))
        .with_state(api)
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ErrorCode {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    MethodNotAllowed,
    Conflict,
    TooLarge,
    InvalidConfig,
    DownloadFailed,
    Unavailable,
    Internal,
}

#[derive(Serialize, ToSchema)]
struct ErrorDetails {
    code: ErrorCode,
    message: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ErrorBody {
    error: ErrorDetails,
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

    fn code(&self) -> ErrorCode {
        match self.status {
            StatusCode::BAD_REQUEST => ErrorCode::InvalidRequest,
            StatusCode::UNAUTHORIZED => ErrorCode::Unauthorized,
            StatusCode::FORBIDDEN => ErrorCode::Forbidden,
            StatusCode::NOT_FOUND => ErrorCode::NotFound,
            StatusCode::METHOD_NOT_ALLOWED => ErrorCode::MethodNotAllowed,
            StatusCode::CONFLICT => ErrorCode::Conflict,
            StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::TooLarge,
            StatusCode::UNPROCESSABLE_ENTITY => ErrorCode::InvalidConfig,
            StatusCode::BAD_GATEWAY => ErrorCode::DownloadFailed,
            StatusCode::SERVICE_UNAVAILABLE => ErrorCode::Unavailable,
            _ => ErrorCode::Internal,
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let body = Json(ErrorBody { error: ErrorDetails { code: self.code(), message: self.message } });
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

#[derive(Serialize, ToSchema)]
struct Versions {
    monobox_version: &'static str,
    /// The core the documentation and schema.json belong to, or null while unknown.
    bundled_core_version: Option<String>,
    os: &'static str,
    arch: &'static str,
}

#[utoipa::path(get, path = "/info", summary = "Versions and platform", responses((status = 200, body = Versions)))]
async fn info(State(api): State<Api>) -> Json<Versions> {
    Json(Versions {
        monobox_version: env!("CARGO_PKG_VERSION"),
        bundled_core_version: api.bundled.version.get().cloned(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    })
}

#[derive(Serialize, ToSchema)]
struct Capabilities {
    access: Option<Access>,
    capabilities: [&'static str; CAPABILITIES.len()],
}

#[utoipa::path(get, path = "/capabilities", summary = "Access and supported features", responses((status = 200, body = Capabilities)))]
async fn capabilities(State(api): State<Api>) -> Json<Capabilities> {
    let access = api.preferences.borrow().as_ref().map(|saved| saved.access);
    Json(Capabilities { access, capabilities: CAPABILITIES })
}

#[utoipa::path(get, path = "/agent.md", summary = "Guide to MonoBox for agents", responses((status = 200, body = String, content_type = "text/markdown")))]
async fn guide(State(api): State<Api>) -> Result<Response, Failure> {
    Ok(markdown(with_docs(&api, |docs| docs.read(GUIDE, None)).await?.map_err(Failure::internal)?))
}

#[derive(Serialize, ToSchema)]
struct Documents {
    documents: Vec<Entry>,
}

#[utoipa::path(get, path = "/docs", summary = "Bundled documents", operation_id = "documents", responses((status = 200, body = Documents)))]
async fn list(State(api): State<Api>) -> Result<Json<Documents>, Failure> {
    let documents = with_docs(&api, |docs| docs.list()).await?.map_err(Failure::internal)?;
    Ok(Json(Documents { documents }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Search {
    q: String,
    /// Both languages by default.
    #[param(inline)]
    lang: Option<Language>,
    #[serde(default = "default_limit")]
    #[param(default = json!(DEFAULT_LIMIT))]
    limit: usize,
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[derive(Serialize, ToSchema)]
struct SearchResults {
    total: usize,
    results: Vec<Match>,
}

#[utoipa::path(get, path = "/docs/search", summary = "Search the documents", operation_id = "search_documents", params(Search), responses((status = 200, body = SearchResults)))]
async fn search(State(api): State<Api>, query: Result<Query<Search>, QueryRejection>) -> Result<Json<SearchResults>, Failure> {
    let Query(Search { q, lang, limit }) = query?;
    if q.trim().is_empty() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "q is empty"));
    }
    let mut results = with_docs(&api, move |docs| docs.search(&q, lang)).await?.map_err(Failure::internal)?;
    let total = results.len();
    results.truncate(limit);
    Ok(Json(SearchResults { total, results }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Read {
    from: Option<String>,
}

#[utoipa::path(get, path = "/docs/{*path}", summary = "One document", description = "The path is one of /docs, or a link of a document, percent-encoded when relative.", operation_id = "document", params(("path" = String, Path), Read), responses((status = 200, body = String, content_type = "text/markdown")))]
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

#[utoipa::path(get, path = "/schema.json", summary = "JSON Schema of the sing-box configuration", responses((status = 200, body = Object)))]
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
