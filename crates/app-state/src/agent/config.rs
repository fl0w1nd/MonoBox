use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection, StringRejection};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use helper_api::proto;
use serde::Deserialize;
use serde_json::{Value, json};
use singbox_config::Config;
use tokio::sync::oneshot;

use super::Request;
use super::api::{Api, Failure};
use super::runtime::{Now, Sources, merge, problems, subscription_json};
use crate::check::Checker;
use crate::events::Switch;
use crate::profiles::{DEFAULT_CONFIG, Overrides, Profile, ProfileId, Profiles, Settings, Source};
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

pub(super) async fn profiles(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let running = running_profile_id(&api.sources.now());
    library(&api.sources, move |library| {
        Json(json!({
            "selected": library.profiles.selected_profile_id(library.settings),
            "running": running,
            "profiles": library.list.iter().map(|profile| profile_json(&(library.listed)(profile))).collect::<Vec<_>>(),
        }))
    })
    .await
}

pub(super) async fn profile(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Value>, Failure> {
    find(&api, path, |library, profile| Json(profile_json(&(library.listed)(profile)))).await
}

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

pub(super) fn profile_json(Listed { profile, updating, failure }: &Listed) -> Value {
    let kind = match (&profile.source, profile.builtin) {
        (_, true) => "builtin",
        (Source::Local, false) => "local",
        (Source::Remote(_), false) => "remote",
    };
    let remote = profile.remote().map(|remote| {
        json!({
            "url": remote.url,
            "auto_update": remote.auto_update,
            "interval_minutes": remote.interval(),
            "updated_at_ms": remote.last_updated,
            "subscription": remote.subscription.as_ref().map(subscription_json),
            "updating": updating,
            "error": failure.as_ref().map(|failure| failure.error.to_string()),
            "failed_at_ms": failure.as_ref().map(|failure| failure.at),
        })
    });
    json!({
        "id": profile.id,
        "name": profile.name,
        "type": kind,
        "size_bytes": profile.file_metadata.map(|file| file.size),
        "modified_at_ms": profile.file_metadata.and_then(|file| file.modified),
        "remote": remote,
    })
}

pub(super) async fn source(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let running = running_config(&api).await?;
    Ok(Json(json!({ "invocation_id": running.invocation_id, "profile_id": running.profile_id, "content": running.config_json })))
}

pub(super) async fn runtime(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let running = running_config(&api).await?;
    let config = blocking(move || without_api_secret(&running.runtime_json)).await.map_err(Failure::internal)?;
    Ok(Json(json!({ "invocation_id": running.invocation_id, "profile_id": running.profile_id, "config": config })))
}

async fn running_config(api: &Api) -> Result<proto::RunningConfig, Failure> {
    (api.sources.running_config)().await.map_err(|error| match error.kind() {
        ErrorKind::CoreNotRunning | ErrorKind::HelperNotConnected => Failure::unavailable(error.to_string()),
        _ => Failure::internal(error),
    })
}

fn without_api_secret(runtime_json: &str) -> Result<Config, singbox_config::Error> {
    let mut config = Config::parse(runtime_json)?;
    if let Some(index) = config.overridden_api_service() {
        config.services[index].rest.shift_remove("secret");
    }
    Ok(config)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckQuery {
    #[serde(default)]
    target: Target,
    tun: Option<bool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    Source,
    Runtime,
    #[default]
    Both,
}

pub(super) async fn check(
    State(api): State<Api>,
    query: Result<Query<CheckQuery>, QueryRejection>,
    body: Result<String, StringRejection>,
) -> Result<Json<Value>, Failure> {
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
    let mut body = json!({ "tun": tun });
    for (target, verdict) in [("source", source), ("runtime", runtime)] {
        if let Some(verdict) = verdict {
            merge(&mut body, json!({ target: verdict }));
        }
    }
    Ok(Json(body))
}

pub(super) fn ensure_core(checker: &Checker) -> Result<(), Failure> {
    if checker.has_core() { Ok(()) } else { Err(Failure::unavailable("the bundled core is not available")) }
}

fn verdict(result: Result<(), Error>) -> Result<Value, Failure> {
    let error = match result {
        Ok(()) => None,
        Err(error) if matches!(error.kind(), ErrorKind::CheckFailed | ErrorKind::InvalidProfile | ErrorKind::NotAProfile) => Some(error.to_string()),
        Err(error) => return Err(Failure::internal(error)),
    };
    Ok(json!({ "valid": error.is_none(), "error": error }))
}

pub(super) async fn settings(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    library(&api.sources, |library| Json(settings_json(library.settings))).await
}

fn settings_json(settings: &Settings) -> Value {
    let overrides = settings.overrides.clone().with_default_ports();
    let Overrides { api, tun, dns_query_log, .. } = &overrides;
    json!({
        "system_proxy": settings.system_proxy,
        "tun": settings.tun,
        "auto_run": settings.auto_run,
        "overrides": {
            "proxy_port": overrides.proxy_port,
            "allow_lan": overrides.allow_lan,
            "api": {
                "port": api.port,
                "allow_lan": api.allow_lan,
                "allow_origin": api.allow_origin,
                "allow_private_network": api.allow_private_network,
                "web_dashboard": api.web_dashboard,
                "web_dashboard_url": api.web_dashboard_url,
            },
            "tun": {
                "address": tun.address,
                "route_exclude_address": tun.route_exclude_address,
                "exclude_apns": tun.exclude_apns,
                "strict_route": tun.strict_route,
                "dns_mode": tun.dns_mode,
            },
            "dns_query_log": dns_query_log,
        },
    })
}

pub(super) async fn system_proxy(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let enabled = library(&api.sources, |library| library.settings.system_proxy).await?;
    let state = api.sources.system_proxy.borrow().clone();
    let status = match SystemProxyStatus::new(enabled, state.as_ref()) {
        SystemProxyStatus::Off => "off",
        SystemProxyStatus::Applied => "applied",
        SystemProxyStatus::Waiting => "waiting",
    };
    Ok(Json(json!({
        "enabled": enabled,
        "state": status,
        "applied": state.map(|state| state.applied),
        "problems": problems(&api.sources, &[Switch::SystemProxy], str::to_owned),
    })))
}
