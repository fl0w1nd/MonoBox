use std::fmt;
use std::marker::PhantomData;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, PathRejection, StringRejection};
use axum::extract::{FromRequest, Path, State};
use axum::http::StatusCode;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tonic::Code;

use super::{CoreAction, LibraryRead, SettingsEdit, Switches};
use super::api::{Api, Failure};
use super::config::{Listed, ensure_core, library_unavailable, profile_id, profile_json};
use super::runtime::merge;
use crate::core::Live;
use crate::diagnostics::Diagnosis;
use crate::profiles::backup::{Contents, SavedBackup};
use crate::profiles::{DEFAULT_INTERVAL_MINUTES, Edit, ProfileId, RemoteSettings};
use crate::{Error, ErrorKind};

pub type Reply<T> = oneshot::Sender<Result<T, Error>>;

pub enum Request {
    Read(LibraryRead),
    Create { name: String, remote: Option<RemoteSettings>, reply: Reply<Listed> },
    Edit { id: ProfileId, edit: Edit, reply: Reply<(Listed, Applied)> },
    Update { id: ProfileId, reply: Reply<Updated> },
    Save { id: ProfileId, content: String, reply: Reply<Applied> },
    Duplicate { id: ProfileId, reply: Reply<Listed> },
    Select { id: ProfileId, reply: Reply<Applied> },
    Remove { id: ProfileId, reply: Reply<()> },
    EditSettings { edit: SettingsEdit, reply: Reply<Applied> },
    BackUp { contents: Contents, reply: Reply<SavedBackup> },
    Switch { switches: Switches, reply: Reply<CoreAction> },
    Restart { reply: Reply<CoreAction> },
    Diagnose { reply: oneshot::Sender<Live<Diagnosis>> },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub changed: bool,
    pub restart_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Updated {
    #[serde(flatten)]
    pub applied: Applied,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

pub(super) async fn change<T>(api: &Api, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, Failure> {
    let (reply, result) = oneshot::channel();
    let _ = api.sources.requests.send(request(reply));
    result.await.map_err(|_| library_unavailable())?.map_err(failed)
}

pub(super) fn failed(error: Error) -> Failure {
    let status = match error.kind() {
        ErrorKind::EmptyName | ErrorKind::InvalidUrl | ErrorKind::InvalidDomain => StatusCode::BAD_REQUEST,
        ErrorKind::ProfileNotFound | ErrorKind::CoreStatus(Code::NotFound) => StatusCode::NOT_FOUND,
        ErrorKind::BuiltInProfile
        | ErrorKind::RemoteProfile
        | ErrorKind::LocalProfile
        | ErrorKind::ProfileInUse
        | ErrorKind::ProfileUpdating
        | ErrorKind::ProfileChanged
        | ErrorKind::CoreRunning
        | ErrorKind::CoreNotRunning
        | ErrorKind::Restoring
        | ErrorKind::Superseded
        | ErrorKind::CoreStatus(Code::InvalidArgument | Code::Aborted) => StatusCode::CONFLICT,
        ErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorKind::CheckFailed | ErrorKind::InvalidProfile | ErrorKind::NotAProfile => StatusCode::UNPROCESSABLE_ENTITY,
        ErrorKind::DownloadFailed
        | ErrorKind::DownloadTimeout
        | ErrorKind::CannotConnect { .. }
        | ErrorKind::ServerStatus(_)
        | ErrorKind::CoreStatus(Code::FailedPrecondition) => StatusCode::BAD_GATEWAY,
        ErrorKind::CoreUnavailable | ErrorKind::HelperNotConnected | ErrorKind::Unsupported => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    Failure::new(status, error.to_string())
}

pub(super) struct Object<T>(pub(super) T);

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

pub(super) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

pub(super) fn filled<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default + PartialEq>(deserializer: D) -> Result<Option<T>, D::Error> {
    let Object(fields) = Object::<T>::deserialize(deserializer)?;
    if fields == T::default() { Err(D::Error::custom("the object is empty")) } else { Ok(Some(fields)) }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Fields {
    #[serde(deserialize_with = "present")]
    name: Option<String>,
    #[serde(deserialize_with = "filled")]
    remote: Option<RemoteFields>,
}

#[derive(Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RemoteFields {
    #[serde(deserialize_with = "present")]
    url: Option<String>,
    #[serde(deserialize_with = "present")]
    auto_update: Option<bool>,
    #[serde(deserialize_with = "present")]
    interval_minutes: Option<u32>,
}

impl RemoteFields {
    fn settings(self) -> Result<RemoteSettings, Failure> {
        Ok(RemoteSettings {
            url: self.url.ok_or_else(|| Failure::new(StatusCode::BAD_REQUEST, "remote.url is missing"))?,
            auto_update: self.auto_update.unwrap_or(true),
            interval_minutes: self.interval_minutes.unwrap_or(DEFAULT_INTERVAL_MINUTES),
        })
    }
}

pub(super) async fn create(State(api): State<Api>, request: axum::extract::Request) -> Result<(StatusCode, Json<Value>), Failure> {
    let (head, body) = request.into_parts();
    let body = Bytes::from_request(axum::extract::Request::from_parts(head.clone(), body), &()).await?;
    let Fields { name, remote } = if body.is_empty() {
        Fields::default()
    } else {
        let Json(Object(fields)) = Json::from_request(axum::extract::Request::from_parts(head, body.into()), &()).await?;
        fields
    };
    let remote = remote.map(RemoteFields::settings).transpose()?;
    if remote.is_some() {
        ensure_core(&api.sources.checker)?;
    }
    let name = name.unwrap_or_default();
    let created = change(&api, |reply| Request::Create { name, remote, reply }).await?;
    Ok((StatusCode::CREATED, Json(profile_json(&created))))
}

pub(super) async fn edit(
    State(api): State<Api>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Object<Fields>>, JsonRejection>,
) -> Result<Json<Value>, Failure> {
    let id = profile_id(path)?;
    let Json(Object(Fields { name, remote })) = body?;
    let RemoteFields { url, auto_update, interval_minutes } = remote.unwrap_or_default();
    let edit = Edit { name, url: url.map(|url| url.trim().to_owned()), auto_update, interval_minutes };
    if edit == Edit::default() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "nothing to change"));
    }
    let (listed, applied) = change(&api, |reply| Request::Edit { id, edit, reply }).await?;
    let mut body = profile_json(&listed);
    merge(&mut body, json!({ "content_changed": applied.changed, "restart_requested": applied.restart_requested }));
    Ok(Json(body))
}

pub(super) async fn update(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Updated>, Failure> {
    let id = profile_id(path)?;
    ensure_core(&api.sources.checker)?;
    change(&api, |reply| Request::Update { id, reply }).await.map(Json)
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
