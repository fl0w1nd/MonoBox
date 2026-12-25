use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::api::{Api, Failure};
use super::changes::{Object, Request, change};
use crate::helper::CoreAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Switches {
    pub system_proxy: bool,
    pub tun: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Requested {
    /// What was requested of the core. /status has the outcome.
    action: CoreAction,
}

#[utoipa::path(put, path = "/core/switches", summary = "Set both switches, which starts, restarts or stops the core", operation_id = "set_switches", request_body = Switches, responses((status = 200, body = Requested)))]
pub(super) async fn switch(State(api): State<Api>, body: Result<Json<Object<Switches>>, JsonRejection>) -> Result<Json<Requested>, Failure> {
    let Json(Object(switches)) = body?;
    let action = change(&api, |reply| Request::Switch { switches, reply }).await?;
    Ok(Json(Requested { action }))
}

#[utoipa::path(post, path = "/core/restart", summary = "Restart the running core", operation_id = "restart_core", responses((status = 200, body = Requested)))]
pub(super) async fn restart(State(api): State<Api>) -> Result<Json<Requested>, Failure> {
    let action = change(&api, |reply| Request::Restart { reply }).await?;
    Ok(Json(Requested { action }))
}
