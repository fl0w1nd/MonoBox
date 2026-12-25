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
use crate::profiles::{
    CACHE_FILE_BUFFER_SIZE_MIB, CACHE_FILE_FLUSH_SECONDS, DNS_CACHE_CAPACITY, DNS_OPTIMISTIC_TIMEOUT_HOURS, DNS_QUERY_LOG_FLUSH_SECONDS,
    DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsCacheMode, DnsMode, NatBehavior, TUN_MTU, TUN_UDP_NAT_MAX,
    TUN_UDP_TIMEOUT_SECONDS, WEB_DASHBOARD_UPDATE_HOURS,
};

const ACCESS_KEY: &str = "access_key";

fn nullable_names(names: impl Iterator<Item = &'static str>) -> Object {
    ObjectBuilder::new()
        .schema_type(SchemaType::from_iter([Type::String, Type::Null]))
        .enum_values(Some(names.map(Value::from).chain([Value::Null])))
        .build()
}

pub(super) fn dns_mode() -> Object {
    nullable_names(DnsMode::ALL.iter().map(|mode| mode.as_str()))
}

pub(super) fn nat_behavior() -> Object {
    nullable_names(NatBehavior::ALL.iter().map(|behavior| behavior.as_str()))
}

pub(super) fn dns_cache_mode() -> Object {
    nullable_names(DnsCacheMode::ALL.iter().map(|mode| mode.as_str()))
}

fn nullable_within(range: RangeInclusive<u32>) -> Object {
    let mut object = within(range);
    object.schema_type = SchemaType::from_iter([Type::Integer, Type::Null]);
    object
}

macro_rules! nullable_ranges {
    ($($name:ident: $range:ident,)*) => {
        $(pub(super) fn $name() -> Object {
            nullable_within($range)
        })*
    };
}

nullable_ranges! {
    web_dashboard_update_hours: WEB_DASHBOARD_UPDATE_HOURS,
    mtu: TUN_MTU,
    udp_timeout_seconds: TUN_UDP_TIMEOUT_SECONDS,
    udp_nat_max: TUN_UDP_NAT_MAX,
    dns_cache_capacity: DNS_CACHE_CAPACITY,
    buffer_size_mib: CACHE_FILE_BUFFER_SIZE_MIB,
    cache_file_flush_interval_seconds: CACHE_FILE_FLUSH_SECONDS,
}

pub(super) fn optimistic_timeout_hours() -> Object {
    within(DNS_OPTIMISTIC_TIMEOUT_HOURS)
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
