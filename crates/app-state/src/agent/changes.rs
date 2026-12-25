use std::fmt;
use std::marker::PhantomData;
use std::path::PathBuf;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, PathRejection, StringRejection};
use axum::extract::{FromRequest, Path, State};
use axum::http::StatusCode;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::oneshot;
use tonic::Code;
use utoipa::ToSchema;

use super::api::{Api, Failure};
use super::config::{Listed, ProfileDetails, ensure_core, library_unavailable, profile_id};
use super::{LibraryRead, SettingsEdit, Switches};
use crate::core::Live;
use crate::diagnostics::Diagnosis;
use crate::helper::CoreAction;
use crate::profiles::backup::{Contents, SavedBackup};
use crate::profiles::{Applied, DEFAULT_INTERVAL_MINUTES, Edit, ProfileId, RemoteSettings, Updated};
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

fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    let Object(fields) = Object::deserialize(deserializer)?;
    Ok(Some(fields))
}

pub(super) fn filled<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default + PartialEq>(deserializer: D) -> Result<Option<T>, D::Error> {
    let Object(fields) = Object::<T>::deserialize(deserializer)?;
    if fields == T::default() { Err(D::Error::custom("the object is empty")) } else { Ok(Some(fields)) }
}

#[derive(Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewProfile {
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    name: Option<String>,
    #[serde(default, deserialize_with = "object")]
    #[schema(nullable = false)]
    remote: Option<NewRemote>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewRemote {
    /// http or https. Downloaded and checked before the profile is created.
    url: String,
    #[serde(default = "auto_update")]
    #[schema(default = auto_update)]
    auto_update: bool,
    /// At least 15 is used.
    #[serde(default = "interval_minutes")]
    #[schema(default = interval_minutes)]
    interval_minutes: u32,
}

fn auto_update() -> bool {
    true
}

fn interval_minutes() -> u32 {
    DEFAULT_INTERVAL_MINUTES
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
pub(super) struct ProfileEdit {
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    name: Option<String>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    remote: Option<RemoteEdit>,
}

#[derive(Default, PartialEq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct RemoteEdit {
    /// http or https. A new one is downloaded and checked before anything changes.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    auto_update: Option<bool>,
    /// At least 15 is used.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    interval_minutes: Option<u32>,
}

#[utoipa::path(
    post,
    path = "/profiles",
    summary = "Create a profile",
    operation_id = "create_profile",
    description = "Local, from the default template, or remote when remote is given. It is not selected. A name in use gets a number.",
    request_body = NewProfile,
    responses((status = 201, body = ProfileDetails))
)]
pub(super) async fn create(State(api): State<Api>, request: axum::extract::Request) -> Result<(StatusCode, Json<ProfileDetails>), Failure> {
    let (head, body) = request.into_parts();
    let body = Bytes::from_request(axum::extract::Request::from_parts(head.clone(), body), &()).await?;
    let NewProfile { name, remote } = if body.is_empty() {
        NewProfile::default()
    } else {
        let Json(Object(fields)) = Json::from_request(axum::extract::Request::from_parts(head, body.into()), &()).await?;
        fields
    };
    let remote = remote.map(|NewRemote { url, auto_update, interval_minutes }| RemoteSettings { url, auto_update, interval_minutes });
    if remote.is_some() {
        ensure_core(&api.sources.checker)?;
    }
    let name = name.unwrap_or_default();
    let created = change(&api, |reply| Request::Create { name, remote, reply }).await?;
    Ok((StatusCode::CREATED, Json(created.into())))
}

#[derive(Serialize, ToSchema)]
pub(super) struct EditedProfile {
    #[serde(flatten)]
    profile: ProfileDetails,
    content_changed: bool,
    /// A start with the change was requested. /status has the outcome.
    restart_requested: bool,
}

#[utoipa::path(
    patch,
    path = "/profiles/{id}",
    summary = "Edit the name and remote settings of a profile",
    operation_id = "edit_profile",
    params(("id" = String, Path)),
    request_body = ProfileEdit,
    responses((status = 200, body = EditedProfile))
)]
pub(super) async fn edit(
    State(api): State<Api>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Object<ProfileEdit>>, JsonRejection>,
) -> Result<Json<EditedProfile>, Failure> {
    let id = profile_id(path)?;
    let Json(Object(ProfileEdit { name, remote })) = body?;
    let RemoteEdit { url, auto_update, interval_minutes } = remote.unwrap_or_default();
    let edit = Edit { name, url: url.map(|url| url.trim().to_owned()), auto_update, interval_minutes };
    if edit == Edit::default() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "nothing to change"));
    }
    let (listed, applied) = change(&api, |reply| Request::Edit { id, edit, reply }).await?;
    Ok(Json(EditedProfile { profile: listed.into(), content_changed: applied.changed, restart_requested: applied.restart_requested }))
}

#[utoipa::path(
    post,
    path = "/profiles/{id}/update",
    summary = "Download a remote profile again",
    description = "Answers after the download and check. The content is replaced as a whole.",
    operation_id = "update_profile",
    params(("id" = String, Path)),
    responses((status = 200, body = Updated))
)]
pub(super) async fn update(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Updated>, Failure> {
    let id = profile_id(path)?;
    ensure_core(&api.sources.checker)?;
    change(&api, |reply| Request::Update { id, reply }).await.map(Json)
}

#[utoipa::path(
    put,
    path = "/profiles/{id}/content",
    summary = "Save the text of a local profile",
    operation_id = "save_profile",
    description = "Kept byte for byte. Only the text as written is checked, without the overrides.",
    params(("id" = String, Path)),
    request_body(content = String, content_type = "text/plain"),
    responses((status = 200, body = Applied))
)]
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

#[utoipa::path(post, path = "/profiles/{id}/duplicate", summary = "Copy a profile into a local one", operation_id = "duplicate_profile", params(("id" = String, Path)), responses((status = 201, body = ProfileDetails)))]
pub(super) async fn duplicate(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<(StatusCode, Json<ProfileDetails>), Failure> {
    let id = profile_id(path)?;
    let copy = change(&api, |reply| Request::Duplicate { id, reply }).await?;
    Ok((StatusCode::CREATED, Json(copy.into())))
}

#[utoipa::path(post, path = "/profiles/{id}/select", summary = "Select a profile", operation_id = "select_profile", params(("id" = String, Path)), responses((status = 200, body = Applied)))]
pub(super) async fn select(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<Json<Applied>, Failure> {
    let id = profile_id(path)?;
    change(&api, |reply| Request::Select { id, reply }).await.map(Json)
}

#[utoipa::path(delete, path = "/profiles/{id}", summary = "Delete a profile that is not in use", operation_id = "delete_profile", params(("id" = String, Path)), responses((status = 204)))]
pub(super) async fn remove(State(api): State<Api>, path: Result<Path<String>, PathRejection>) -> Result<StatusCode, Failure> {
    let id = profile_id(path)?;
    change(&api, |reply| Request::Remove { id, reply }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(description = "At least one is true.")]
pub(super) struct NewBackup {
    settings: bool,
    profiles: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Backup {
    #[schema(value_type = String)]
    path: PathBuf,
    size_bytes: u64,
    settings: bool,
    profiles: bool,
}

#[utoipa::path(post, path = "/backups", summary = "Save a backup to the Downloads folder", request_body = NewBackup, responses((status = 201, body = Backup)))]
pub(super) async fn back_up(State(api): State<Api>, body: Result<Json<Object<NewBackup>>, JsonRejection>) -> Result<(StatusCode, Json<Backup>), Failure> {
    let Json(Object(NewBackup { settings, profiles })) = body?;
    if !settings && !profiles {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "settings and profiles are both false"));
    }
    let SavedBackup { path, size_bytes } = change(&api, |reply| Request::BackUp { contents: Contents { settings, profiles }, reply }).await?;
    Ok((StatusCode::CREATED, Json(Backup { path, size_bytes, settings, profiles })))
}
