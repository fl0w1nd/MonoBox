use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;

use super::api::{Api, Failure};
use super::changes::{Object, failed};
use crate::dashboard::source_test_key;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    selected: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewMode {
    current: String,
}

pub(super) async fn select(
    State(api): State<Api>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Object<Selection>>, JsonRejection>,
) -> Result<StatusCode, Failure> {
    let Path(group) = path?;
    let Json(Object(Selection { selected })) = body?;
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.select(session, group, selected).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn set_mode(State(api): State<Api>, body: Result<Json<Object<NewMode>>, JsonRejection>) -> Result<StatusCode, Failure> {
    let Json(Object(NewMode { current })) = body?;
    let (session, modes) = api.sources.now().control(|received| received.modes, |s| s.modes.clone())?;
    let modes = modes.ok_or_else(|| Failure::new(StatusCode::CONFLICT, "the configuration has no modes to switch between"))?;
    if !modes.list.contains(&current) {
        return Err(Failure::new(StatusCode::BAD_REQUEST, format!("no such mode: {current}")));
    }
    api.sources.core.set_mode(session, current).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn test_outbound(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let Path(tag) = path?;
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.url_test(session, tag).await.map_err(failed)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn test_groups(State(api): State<Api>) -> Result<StatusCode, Failure> {
    let (session, ()) = api.sources.now().control(|received| received.groups, |_| ())?;
    api.sources.core.url_test_all(session).await.map_err(failed)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn test_provider(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let Path(tag) = path?;
    let (session, nodes) = api.sources.now().control(|received| received.providers, |s| {
        s.providers.iter().find(|provider| provider.tag == tag).map(|provider| provider.items.iter().map(|node| node.tag.clone()).collect())
    })?;
    let nodes = nodes.ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("no such provider: {tag}")))?;
    api.sources.core.test_nodes(session, source_test_key(Some(&tag)), nodes).await.map_err(failed)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn update_provider(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let Path(tag) = path?;
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.update_provider(session, tag).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn close_connection(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let Path(id) = path?;
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.close_connection(session, id).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn close_all_connections(State(api): State<Api>) -> Result<StatusCode, Failure> {
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.close_all_connections(session).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn clear_logs(State(api): State<Api>) -> Result<StatusCode, Failure> {
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.clear_logs(session).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn clear_dns_cache(State(api): State<Api>) -> Result<StatusCode, Failure> {
    let (session, ()) = api.sources.now().control(|_| true, |_| ())?;
    api.sources.core.clear_dns_cache(session).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
