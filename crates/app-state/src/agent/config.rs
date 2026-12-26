use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection, StringRejection};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use helper_api::proto;
use serde::{Deserialize, Serialize};
use singbox_config::Config;
use tokio::sync::oneshot;
use utoipa::{IntoParams, ToSchema};

use super::Request;
use super::api::{Api, Failure};
use super::runtime::{Now, Problem, Sources, Subscription};
use super::spec;
use crate::check::Checker;
use crate::problems;
use crate::profiles::{
    ApiOverrides, CacheFileOverrides, ClashApiOverrides, DEFAULT_CONFIG, DnsCacheMode, DnsCacheOverrides, DnsMode, DnsQueryLogOverrides, NatBehavior,
    Overrides, Profile, ProfileId, Profiles, Settings, Source, TunOverrides,
};
use crate::proxy_switch::SystemProxyStatus;
use crate::remote::{UpdateError, Updates};
use crate::{Error, ErrorKind, blocking};

pub struct Library<'a> {
    pub list: &'a [Profile],
    pub listed: &'a dyn Fn(&Profile) -> Listed,
    pub profiles: &'a Profiles,
    pub settings: &'a Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub profile: Profile,
    pub updating: bool,
    pub failure: Option<UpdateError>,
}

impl Listed {
    pub fn new<T>(profile: &Profile, updates: &Updates<T>) -> Self {
        Self { profile: profile.clone(), updating: updates.is_updating(profile.id), failure: updates.error(profile.id).cloned() }
    }
}

pub type LibraryRead = Box<dyn FnOnce(Library<'_>) + Send>;

async fn library<T: Send + 'static>(sources: &Sources, read: impl FnOnce(Library<'_>) -> T + Send + 'static) -> Result<T, Failure> {
    let (tx, rx) = oneshot::channel();
    let _ = sources.requests.send(Request::Read(Box::new(move |library| {
        let _ = tx.send(read(library));
    })));
    rx.await.map_err(|_| library_unavailable())
}

pub(super) fn library_unavailable() -> Failure {
    Failure::unavailable("the profiles and settings are not available")
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum ProfileKind {
    Builtin,
    Local,
    Remote,
}

#[derive(Serialize, ToSchema)]
struct RemoteDetails {
    url: String,
    auto_update: bool,
    interval_minutes: u32,
    updated_at_ms: i64,
    subscription: Option<Subscription>,
    updating: bool,
    /// Why the last update failed, until one succeeds or MonoBox quits.
    error: Option<String>,
    failed_at_ms: Option<i64>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = Profile)]
pub(super) struct ProfileDetails {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: ProfileKind,
    size_bytes: Option<u64>,
    modified_at_ms: Option<i64>,
    remote: Option<RemoteDetails>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = Profiles)]
pub(super) struct ProfileList {
    selected: String,
    running: Option<String>,
    profiles: Vec<ProfileDetails>,
}

#[utoipa::path(get, path = "/profiles", summary = "All profiles, the selected one and the running one", responses((status = 200, body = ProfileList)))]
pub(super) async fn profiles(State(api): State<Api>) -> Result<Json<ProfileList>, Failure> {
    let running = running_profile_id(&api.sources.now());
    library(&api.sources, move |library| {
        Json(ProfileList {
            selected: library.profiles.selected_profile_id(library.settings).to_string(),
            running,
            profiles: library.list.iter().map(|profile| (library.listed)(profile).into()).collect(),
        })
    })
    .await
}

#[utoipa::path(get, path = "/profiles/{id}", summary = "One profile", params(("id" = String, Path)), responses((status = 200, body = ProfileDetails)))]
pub(super) async fn profile(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<ProfileDetails>, Failure> {
    find(&api, path, |library, profile| Json((library.listed)(profile).into())).await
}

#[utoipa::path(get, path = "/profiles/{id}/content", summary = "Text of a profile", operation_id = "profile_content", params(("id" = String, Path)), responses((status = 200, body = String, content_type = "text/plain")))]
pub(super) async fn content(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Response, Failure> {
    let file: Option<PathBuf> = find(&api, path, |library, profile| (!profile.builtin).then(|| library.profiles.content_path(profile.id))).await?;
    let content = match file {
        Some(path) => tokio::fs::read(&path).await.map_err(|error| Failure::internal(Error::io(&path, &error)))?,
        None => DEFAULT_CONFIG.into(),
    };
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], content).into_response())
}

async fn find<T: Send + 'static>(
    api: &Api,
    path: Result<Path<String>, PathRejection>,
    read: impl FnOnce(&Library<'_>, &Profile) -> T + Send + 'static,
) -> Result<T, Failure> {
    let id = profile_id(path)?;
    let found = library(&api.sources, move |library| library.list.iter().find(|profile| profile.id == id).map(|profile| read(&library, profile))).await?;
    found.ok_or_else(|| no_such_profile(id))
}

pub(super) fn profile_id(path: Result<Path<String>, PathRejection>) -> Result<ProfileId, Failure> {
    let Path(text) = path?;
    text.parse().map_err(|_| no_such_profile(text))
}

fn no_such_profile(id: impl std::fmt::Display) -> Failure {
    Failure::new(StatusCode::NOT_FOUND, format!("no such profile: {id}"))
}

fn running_profile_id(now: &Now) -> Option<String> {
    now.running_status().ok().map(|status| status.profile_id.clone())
}

impl From<Listed> for ProfileDetails {
    fn from(Listed { profile, updating, failure }: Listed) -> Self {
        let kind = match (&profile.source, profile.builtin) {
            (_, true) => ProfileKind::Builtin,
            (Source::Local, false) => ProfileKind::Local,
            (Source::Remote(_), false) => ProfileKind::Remote,
        };
        let remote = profile.remote().map(|remote| RemoteDetails {
            url: remote.url.clone(),
            auto_update: remote.auto_update,
            interval_minutes: remote.interval(),
            updated_at_ms: remote.last_updated,
            subscription: remote.subscription.as_ref().map(Subscription::from),
            updating,
            error: failure.as_ref().map(|failure| failure.error.to_string()),
            failed_at_ms: failure.as_ref().map(|failure| failure.at),
        });
        Self {
            id: profile.id.to_string(),
            size_bytes: profile.file_metadata.map(|file| file.size),
            modified_at_ms: profile.file_metadata.and_then(|file| file.modified),
            name: profile.name,
            kind,
            remote,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub(super) struct RunningSource {
    invocation_id: u64,
    profile_id: String,
    content: String,
}

#[utoipa::path(get, path = "/config/source", summary = "Profile text the running core started from", operation_id = "running_source", responses((status = 200, body = RunningSource)))]
pub(super) async fn source(State(api): State<Api>) -> Result<Json<RunningSource>, Failure> {
    let running = running_config(&api).await?;
    Ok(Json(RunningSource { invocation_id: running.invocation_id, profile_id: running.profile_id, content: running.config_json }))
}

#[derive(Serialize, ToSchema)]
pub(super) struct RunningRuntime {
    invocation_id: u64,
    profile_id: String,
    /// Without the secrets that MonoBox sets for the core API and the Clash API.
    #[schema(value_type = Object)]
    config: Config,
}

#[utoipa::path(get, path = "/config/runtime", summary = "Configuration the core runs, with the overrides applied", operation_id = "running_config", responses((status = 200, body = RunningRuntime)))]
pub(super) async fn runtime(State(api): State<Api>) -> Result<Json<RunningRuntime>, Failure> {
    let running = running_config(&api).await?;
    let config = blocking(move || without_injected_secrets(&running.config_json, &running.runtime_json)).await.map_err(Failure::internal)?;
    Ok(Json(RunningRuntime { invocation_id: running.invocation_id, profile_id: running.profile_id, config }))
}

async fn running_config(api: &Api) -> Result<proto::RunningConfig, Failure> {
    (api.sources.running_config)().await.map_err(|error| match error.kind() {
        ErrorKind::CoreNotRunning | ErrorKind::HelperNotConnected => Failure::unavailable(error.to_string()),
        _ => Failure::internal(error),
    })
}

fn without_injected_secrets(config_json: &str, runtime_json: &str) -> Result<Config, singbox_config::Error> {
    let mut config = Config::parse(runtime_json)?;
    if let Some(index) = config.overridden_api_service() {
        config.services[index].rest.shift_remove("secret");
    }
    let own = Config::parse(config_json)?.experimental.and_then(|experimental| experimental.rest.get("clash_api")?.get("secret").cloned());
    if let Some(clash_api) = config.experimental.as_mut().and_then(|experimental| experimental.rest.get_mut("clash_api")?.as_object_mut())
        && clash_api.get("secret") != own.as_ref()
    {
        clash_api.shift_remove("secret");
    }
    Ok(config)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct CheckQuery {
    /// The text as written, with the overrides applied, or both by default.
    #[serde(default)]
    #[param(inline)]
    target: Target,
    /// Apply the overrides as if TUN were on or off. The current switch by default.
    tun: Option<bool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CheckTarget)]
enum Target {
    Source,
    Runtime,
    #[default]
    Both,
}

#[derive(Serialize, ToSchema)]
struct Verdict {
    valid: bool,
    error: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[schema(description = "Only the checked targets are present.")]
pub(super) struct CheckResult {
    tun: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    source: Option<Verdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    runtime: Option<Verdict>,
}

#[utoipa::path(
    post,
    path = "/config/check",
    summary = "Check a configuration with the bundled core",
    operation_id = "check_config",
    description = "An invalid configuration is a result with status 200. Nothing is started, bound or downloaded, so a valid one can still fail to start. Relative paths are not found, because the check runs in a temporary directory.",
    params(CheckQuery),
    request_body(content = String, content_type = "text/plain"),
    responses((status = 200, body = CheckResult))
)]
pub(super) async fn check(
    State(api): State<Api>,
    query: Result<Query<CheckQuery>, QueryRejection>,
    body: Result<String, StringRejection>,
) -> Result<Json<CheckResult>, Failure> {
    let Query(CheckQuery { target, tun }) = query?;
    let content: Arc<str> = body?.into();
    let checker = &api.sources.checker;
    ensure_core(checker)?;
    let (overrides, switched_on) = library(&api.sources, move |library| {
        let settings = library.settings;
        ((target != Target::Source).then(|| settings.overrides.clone()), settings.tun)
    })
    .await?;
    let tun = tun.unwrap_or(switched_on);
    let source = async {
        match target {
            Target::Runtime => Ok(None),
            Target::Source | Target::Both => verdict(checker.clone().check(content.clone()).await).map(Some),
        }
    };
    let runtime = async {
        match overrides {
            Some(overrides) => verdict(checker.clone().runtime(content.clone(), overrides, tun).await).map(Some),
            None => Ok(None),
        }
    };
    let (source, runtime) = tokio::try_join!(source, runtime)?;
    Ok(Json(CheckResult { tun, source, runtime }))
}

pub(super) fn ensure_core(checker: &Checker) -> Result<(), Failure> {
    if checker.has_core() { Ok(()) } else { Err(Failure::unavailable("the bundled core is not available")) }
}

fn verdict(result: Result<(), Error>) -> Result<Verdict, Failure> {
    let error = match result {
        Ok(()) => None,
        Err(error) if matches!(error.kind(), ErrorKind::CheckFailed | ErrorKind::InvalidProfile | ErrorKind::NotAProfile) => Some(error.to_string()),
        Err(error) => return Err(Failure::internal(error)),
    };
    Ok(Verdict { valid: error.is_none(), error })
}

#[derive(Serialize, ToSchema)]
struct ApiSettings {
    port: u16,
    allow_lan: bool,
    allow_origin: Vec<String>,
    allow_private_network: Option<bool>,
    web_dashboard: Option<bool>,
    web_dashboard_url: String,
    web_dashboard_update_hours: Option<u32>,
    web_dashboard_http_client: String,
}

#[derive(Serialize, ToSchema)]
struct TunSettings {
    address: Vec<String>,
    /// Added to the exclusions of the profile.
    route_exclude_address: Vec<String>,
    exclude_apns: bool,
    strict_route: Option<bool>,
    #[schema(schema_with = spec::dns_mode)]
    dns_mode: Option<DnsMode>,
    route_address: Vec<String>,
    route_address_set: Vec<String>,
    route_exclude_address_set: Vec<String>,
    mtu: Option<u32>,
    udp_timeout_seconds: Option<u32>,
    #[schema(schema_with = spec::nat_behavior)]
    udp_mapping: Option<NatBehavior>,
    #[schema(schema_with = spec::nat_behavior)]
    udp_filtering: Option<NatBehavior>,
    udp_nat_max: Option<u32>,
}

#[derive(Serialize, ToSchema)]
struct DnsCacheSettings {
    #[schema(schema_with = spec::dns_cache_mode)]
    mode: Option<DnsCacheMode>,
    optimistic_timeout_hours: u32,
    capacity: Option<u32>,
}

#[derive(Serialize, ToSchema)]
struct CacheFileSettings {
    path: String,
    store_dns: Option<bool>,
    store_fakeip: Option<bool>,
    buffer_size_mib: Option<u32>,
    flush_interval_seconds: Option<u32>,
}

/// Without the secret.
#[derive(Serialize, ToSchema)]
struct ClashApiSettings {
    external_controller: String,
    default_mode: String,
    allow_origin: Vec<String>,
    allow_private_network: Option<bool>,
    external_ui: String,
    external_ui_download_url: String,
    external_ui_download_detour: String,
}

#[derive(Serialize, ToSchema)]
struct DnsQueryLogSettings {
    enabled: bool,
    memory_only: bool,
    memory_size: u32,
    retention_hours: u32,
    max_size_mib: u32,
    flush_interval_seconds: u32,
}

#[derive(Serialize, ToSchema)]
struct OverrideSettings {
    proxy_port: u16,
    /// The local proxy accepts other devices, without authentication.
    allow_lan: bool,
    api: ApiSettings,
    tun: TunSettings,
    dns_cache: DnsCacheSettings,
    cache_file: CacheFileSettings,
    unified_delay: Option<bool>,
    clash_api: ClashApiSettings,
    dns_query_log: DnsQueryLogSettings,
}

#[derive(Serialize, ToSchema)]
#[schema(as = Settings)]
pub(super) struct SettingsDetails {
    system_proxy: bool,
    tun: bool,
    /// Restore the switches when MonoBox starts.
    auto_run: bool,
    overrides: OverrideSettings,
}

impl From<&Settings> for SettingsDetails {
    fn from(settings: &Settings) -> Self {
        let Overrides { proxy_port, allow_lan, api, tun, dns_cache, cache_file, unified_delay, clash_api, dns_query_log } =
            settings.overrides.clone().with_default_ports();
        Self {
            system_proxy: settings.system_proxy,
            tun: settings.tun,
            auto_run: settings.auto_run,
            overrides: OverrideSettings {
                proxy_port,
                allow_lan,
                api: api.into(),
                tun: tun.into(),
                dns_cache: dns_cache.into(),
                cache_file: cache_file.into(),
                unified_delay,
                clash_api: clash_api.into(),
                dns_query_log: dns_query_log.into(),
            },
        }
    }
}

macro_rules! listed {
    ($from:ident => $to:ident { $($field:ident,)* } $(without $secret:ident)?) => {
        impl From<$from> for $to {
            fn from($from { $($field,)* $($secret: _,)? }: $from) -> Self {
                Self { $($field,)* }
            }
        }
    };
}

listed!(ApiOverrides => ApiSettings {
    port, allow_lan, allow_origin, allow_private_network, web_dashboard, web_dashboard_url, web_dashboard_update_hours, web_dashboard_http_client,
} without secret);
listed!(TunOverrides => TunSettings {
    address, route_exclude_address, exclude_apns, strict_route, dns_mode, route_address, route_address_set, route_exclude_address_set, mtu,
    udp_timeout_seconds, udp_mapping, udp_filtering, udp_nat_max,
});
listed!(DnsCacheOverrides => DnsCacheSettings { mode, optimistic_timeout_hours, capacity, });
listed!(CacheFileOverrides => CacheFileSettings { path, store_dns, store_fakeip, buffer_size_mib, flush_interval_seconds, });
listed!(ClashApiOverrides => ClashApiSettings {
    external_controller, default_mode, allow_origin, allow_private_network, external_ui, external_ui_download_url, external_ui_download_detour,
} without secret);
listed!(DnsQueryLogOverrides => DnsQueryLogSettings { enabled, memory_only, memory_size, retention_hours, max_size_mib, flush_interval_seconds, });

#[utoipa::path(get, path = "/settings", summary = "Switches, auto run and overrides", description = "An override that is null, an empty list or an empty text is not set: the value of the profile applies.", responses((status = 200, body = SettingsDetails)))]
pub(super) async fn settings(State(api): State<Api>) -> Result<Json<SettingsDetails>, Failure> {
    library(&api.sources, |library| Json(library.settings.into())).await
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum ProxyState {
    Off,
    Applied,
    Waiting,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SystemProxy {
    enabled: bool,
    /// Waiting: switched on, but not applied yet.
    state: ProxyState,
    applied: Option<Vec<String>>,
    problems: Vec<Problem>,
}

#[utoipa::path(get, path = "/system-proxy", summary = "State of the system proxy", responses((status = 200, body = SystemProxy)))]
pub(super) async fn system_proxy(State(api): State<Api>) -> Result<Json<SystemProxy>, Failure> {
    let enabled = library(&api.sources, |library| library.settings.system_proxy).await?;
    let state = api.sources.system_proxy.borrow().clone();
    Ok(Json(SystemProxy {
        enabled,
        state: match SystemProxyStatus::new(enabled, state.as_ref()) {
            SystemProxyStatus::Off => ProxyState::Off,
            SystemProxyStatus::Applied => ProxyState::Applied,
            SystemProxyStatus::Waiting => ProxyState::Waiting,
        },
        problems: problems::system_proxy(state.as_ref()).into_iter().map(Problem::new).collect(),
        applied: state.map(|state| state.applied),
    }))
}
