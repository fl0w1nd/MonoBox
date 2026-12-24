use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::api::{Api, Failure};
use super::changes::{Object, Request, change};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Switches {
    pub system_proxy: bool,
    pub tun: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreAction {
    None,
    Start,
    Stop,
    Restart,
    SystemProxy,
}

pub(super) async fn switch(State(api): State<Api>, body: Result<Json<Object<Switches>>, JsonRejection>) -> Result<Json<Value>, Failure> {
    let Json(Object(switches)) = body?;
    let action = change(&api, |reply| Request::Switch { switches, reply }).await?;
    Ok(Json(json!({ "action": action })))
}

pub(super) async fn restart(State(api): State<Api>) -> Result<Json<Value>, Failure> {
    let action = change(&api, |reply| Request::Restart { reply }).await?;
    Ok(Json(json!({ "action": action })))
}
