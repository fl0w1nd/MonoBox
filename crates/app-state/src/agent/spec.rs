use std::ops::RangeInclusive;

use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use utoipa::openapi::path::PathItem;
use utoipa::openapi::schema::{Object, ObjectBuilder, SchemaType, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{ContentBuilder, Info, OpenApi, Ref, RefOr, Required, ResponseBuilder, Server};
use utoipa::{PartialSchema, ToSchema};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter};

use super::Access;
use super::api::{Api, DEFAULT_LIMIT, ErrorBody, PREFIX};
use super::diagnostics::MAX_LIMIT;
use crate::profiles::{DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsMode};

const ACCESS_KEY: &str = "access_key";

pub(super) fn dns_mode() -> Object {
    let names = DnsMode::ALL.iter().map(|mode| json!(mode)).chain([Value::Null]);
    ObjectBuilder::new()
        .schema_type(SchemaType::from_iter([Type::String, Type::Null]))
        .enum_values(Some(names))
        .description(Some("Null leaves the value of the profile."))
        .build()
}

fn within(range: RangeInclusive<u32>) -> Object {
    ObjectBuilder::new().schema_type(Type::Integer).minimum(Some(*range.start())).maximum(Some(*range.end())).build()
}

pub(super) fn history_limit() -> Object {
    ObjectBuilder::new().schema_type(Type::Integer).minimum(Some(1)).maximum(Some(MAX_LIMIT)).default(Some(json!(DEFAULT_LIMIT))).build()
}

pub(super) fn memory_size() -> Object {
    within(DNS_QUERY_LOG_MEMORY_SIZE)
}

pub(super) fn retention_hours() -> Object {
    within(DNS_QUERY_LOG_RETENTION_HOURS)
}

pub(super) fn max_size_mib() -> Object {
    within(DNS_QUERY_LOG_SIZE_MIB)
}

pub(super) fn flush_interval_seconds() -> Object {
    within(DNS_QUERY_LOG_FLUSH_SECONDS)
}

pub(super) fn with_optional_body((schemas, mut paths, router): UtoipaMethodRouter<Api>) -> UtoipaMethodRouter<Api> {
    for body in paths.paths.values_mut().filter_map(|item| item.post.as_mut()?.request_body.as_mut()) {
        if let RefOr::T(body) = body {
            body.required = Some(Required::False);
        }
    }
    (schemas, paths, router)
}

pub(super) fn needs(mut router: OpenApiRouter<Api>, access: Access) -> OpenApiRouter<Api> {
    let failure = ResponseBuilder::new()
        .description("The request failed.")
        .content("application/json", ContentBuilder::new().schema(Some(Ref::from_schema_name(ErrorBody::name()))).build())
        .build();
    for item in router.get_openapi_mut().paths.paths.values_mut() {
        let PathItem { get, put, post, delete, patch, .. } = item;
        for operation in [get, put, post, delete, patch].into_iter().flatten() {
            operation.security = Some(vec![SecurityRequirement::new(ACCESS_KEY, [json!(access).as_str().unwrap_or_default()])]);
            for (status, response) in &mut operation.responses.responses {
                let reason = status.parse().ok().and_then(|status: StatusCode| status.canonical_reason());
                if let (RefOr::T(response), Some(reason)) = (response, reason)
                    && response.description.is_empty()
                {
                    response.description = reason.into();
                }
            }
            operation.responses.responses.insert("default".into(), RefOr::T(failure.clone()));
        }
    }
    router
}

pub(super) fn split(router: OpenApiRouter<Api>) -> (Router<Api>, OpenApi) {
    let (router, OpenApi { mut paths, components, .. }) = router.split_for_parts();
    paths.paths = paths.paths.into_iter().map(|(path, item)| (path.replace("{*", "{"), item)).collect();
    let mut components = components.unwrap_or_default();
    let mut schemas = vec![(ErrorBody::name().into_owned(), ErrorBody::schema())];
    ErrorBody::schemas(&mut schemas);
    components.schemas.extend(schemas);
    let key = HttpBuilder::new().scheme(HttpAuthScheme::Bearer).description(Some("The roles of an operation name the access it needs.")).build();
    components.add_security_scheme(ACCESS_KEY, SecurityScheme::Http(key));
    let mut document = OpenApi::new(Info::new("MonoBox Agent API", env!("CARGO_PKG_VERSION")), paths);
    document.components = Some(components);
    document.servers = Some(vec![Server::new(PREFIX)]);
    (router, document)
}
