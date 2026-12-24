use std::fmt;
use std::marker::PhantomData;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, PathRejection, StringRejection};
use axum::extract::{FromRequest, Path, State};
use axum::http::StatusCode;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::LibraryRead;
use super::api::{Api, Failure};
use super::config::{ensure_core, library_unavailable, profile_id, profile_json};
use crate::profiles::backup::{Contents, SavedBackup};
use crate::profiles::{Profile, ProfileId};
use crate::{Error, ErrorKind};

pub type Reply<T> = oneshot::Sender<Result<T, Error>>;

pub enum Request {
    Read(LibraryRead),
    Create { name: String, reply: Reply<Profile> },
    Rename { id: ProfileId, name: String, reply: Reply<Profile> },
    Save { id: ProfileId, content: String, reply: Reply<Applied> },
    Duplicate { id: ProfileId, reply: Reply<Profile> },
    Select { id: ProfileId, reply: Reply<Applied> },
    Remove { id: ProfileId, reply: Reply<()> },
    BackUp { contents: Contents, reply: Reply<SavedBackup> },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub changed: bool,
    pub restart_requested: bool,
}

async fn change<T>(api: &Api, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, Failure> {
    let (reply, result) = oneshot::channel();
    let _ = api.sources.requests.send(request(reply));
    result.await.map_err(|_| library_unavailable())?.map_err(failed)
}

fn failed(error: Error) -> Failure {
    let status = match error.kind() {
        ErrorKind::EmptyName => StatusCode::BAD_REQUEST,
        ErrorKind::ProfileNotFound => StatusCode::NOT_FOUND,
        ErrorKind::BuiltInProfile | ErrorKind::RemoteProfile | ErrorKind::ProfileInUse | ErrorKind::Restoring => StatusCode::CONFLICT,
        ErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorKind::CheckFailed | ErrorKind::InvalidProfile | ErrorKind::NotAProfile => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Failure::new(status, error.to_string())
}

pub(super) struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProfile {
    #[serde(default)]
    name: String,
}

pub(super) async fn create(State(api): State<Api>, request: axum::extract::Request) -> Result<(StatusCode, Json<Value>), Failure> {
    let (head, body) = request.into_parts();
    let body = Bytes::from_request(axum::extract::Request::from_parts(head.clone(), body), &()).await?;
    let NewProfile { name } = if body.is_empty() {
        NewProfile::default()
    } else {
        let Json(Object(profile)) = Json::from_request(axum::extract::Request::from_parts(head, body.into()), &()).await?;
        profile
    };
    let profile = change(&api, |reply| Request::Create { name, reply }).await?;
    Ok((StatusCode::CREATED, Json(profile_json(&profile))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewName {
    name: String,
}

pub(super) async fn rename(
    State(api): State<Api>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Object<NewName>>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let id = profile_id(path)?;
    let Json(Object(NewName { name })) = body?;
    let profile = change(&api, |reply| Request::Rename { id, name, reply }).await?;
    Ok(Json(profile_json(&profile)))
}

pub(super) async fn save(
    State(api): State<Api>,
    path: Result<Path<String>, PathRejection>,
    body: Result<String, StringRejection>,
) -> Result<Json<Applied>, Failure> {
    let id = profile_id(path)?;
    let content = body?;
    ensure_core(&api.sources.checker)?;
    change(&api, |reply| Request::Save { id, content, reply }).await.map(Json)
}

pub(super) async fn duplicate(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<(StatusCode, Json<Value>), Failure> {
    let id = profile_id(path)?;
    let copy = change(&api, |reply| Request::Duplicate { id, reply }).await?;
    Ok((StatusCode::CREATED, Json(profile_json(&copy))))
}

pub(super) async fn select(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Applied>, Failure> {
    let id = profile_id(path)?;
    change(&api, |reply| Request::Select { id, reply }).await.map(Json)
}

pub(super) async fn remove(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let id = profile_id(path)?;
    change(&api, |reply| Request::Remove { id, reply }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewBackup {
    settings: bool,
    profiles: bool,
}

pub(super) async fn back_up(State(api): State<Api>, body: Result<Json<Object<NewBackup>>, JsonRejection>) -> Result<(StatusCode, Json<Value>), Failure> {
    let Json(Object(NewBackup { settings, profiles })) = body?;
    if !settings && !profiles {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "settings and profiles are both false"));
    }
    let SavedBackup { path, size_bytes } = change(&api, |reply| Request::BackUp { contents: Contents { settings, profiles }, reply }).await?;
    Ok((StatusCode::CREATED, Json(json!({ "path": path, "size_bytes": size_bytes, "settings": settings, "profiles": profiles }))))
}
