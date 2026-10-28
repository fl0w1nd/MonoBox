//! Network service settings (`Proxies`, `DNS`) through SCPreferences
//! (`/Library/Preferences/SystemConfiguration`).
//!
//! Reading works for any user; writing needs root (SCPreferencesLock fails with 1003 otherwise).
//! Unlike `networksetup`, writing a whole entity dictionary gives back exactly what was there,
//! including keys networksetup leaves behind. After a `DNS` write the resolver caches are flushed.
//!
//! Every call opens a fresh session: SCPreferences caches the plist, and a stale session cannot
//! be locked.

use std::ffi::{CStr, c_char, c_int};
use std::time::{Duration, Instant};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_foundation_sys::base::{Boolean, CFAllocatorRef, CFTypeRef, kCFAllocatorDefault};
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::number::CFNumberIsFloatType;
use core_foundation_sys::string::CFStringRef;
use lifecycle::service_settings::{Dict, NetworkService, SettingsStore, StoreError};
use serde_json::{Map, Number, Value};

#[allow(non_camel_case_types)]
type SCPreferencesRef = CFTypeRef;

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCPreferencesCreate(allocator: CFAllocatorRef, name: CFStringRef, prefs_id: CFStringRef) -> SCPreferencesRef;
    fn SCPreferencesLock(prefs: SCPreferencesRef, wait: Boolean) -> Boolean;
    fn SCPreferencesUnlock(prefs: SCPreferencesRef) -> Boolean;
    fn SCPreferencesCommitChanges(prefs: SCPreferencesRef) -> Boolean;
    fn SCPreferencesApplyChanges(prefs: SCPreferencesRef) -> Boolean;
    fn SCPreferencesGetValue(prefs: SCPreferencesRef, key: CFStringRef) -> CFTypeRef;
    fn SCPreferencesPathGetValue(prefs: SCPreferencesRef, path: CFStringRef) -> CFDictionaryRef;
    fn SCPreferencesPathSetValue(prefs: SCPreferencesRef, path: CFStringRef, value: CFDictionaryRef) -> Boolean;
    fn SCPreferencesPathRemoveValue(prefs: SCPreferencesRef, path: CFStringRef) -> Boolean;
    fn SCNetworkServiceCopy(prefs: SCPreferencesRef, service_id: CFStringRef) -> CFTypeRef;
    fn SCNetworkServiceGetName(service: CFTypeRef) -> CFStringRef;
    fn SCError() -> c_int;
    fn SCErrorString(status: c_int) -> *const c_char;
}

/// The last SystemConfiguration error, as "`what`: message (code)".
fn sc_error(what: &str) -> StoreError {
    // SAFETY: SCErrorString returns a static C string for any status.
    let (code, message) = unsafe {
        let code = SCError();
        (code, CStr::from_ptr(SCErrorString(code)).to_string_lossy().into_owned())
    };
    format!("{what} 失败：{message}（{code}）").into()
}

fn sc_ok(ok: Boolean, what: &str) -> Result<(), StoreError> {
    if ok != 0 { Ok(()) } else { Err(sc_error(what)) }
}

struct Session(CFType);

impl Session {
    fn open() -> Result<Self, StoreError> {
        let name = CFString::from_static_string("gpui-box-helperd");
        // SAFETY: Create returns a +1 reference (or NULL), owned by the CFType from here on.
        let prefs = unsafe { SCPreferencesCreate(kCFAllocatorDefault, name.as_concrete_TypeRef(), std::ptr::null()) };
        if prefs.is_null() {
            return Err(sc_error("SCPreferencesCreate"));
        }
        Ok(Self(unsafe { CFType::wrap_under_create_rule(prefs) }))
    }

    fn raw(&self) -> SCPreferencesRef {
        self.0.as_CFTypeRef()
    }

    fn value(&self, key: &str) -> Option<CFType> {
        let key = CFString::new(key);
        // SAFETY: get rule; the CFType retains it.
        let value = unsafe { SCPreferencesGetValue(self.raw(), key.as_concrete_TypeRef()) };
        (!value.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(value) })
    }

    fn path(&self, path: &str) -> Option<CFDictionary> {
        let path = CFString::new(path);
        // SAFETY: get rule; the CFDictionary retains it.
        let value = unsafe { SCPreferencesPathGetValue(self.raw(), path.as_concrete_TypeRef()) };
        (!value.is_null()).then(|| unsafe { CFDictionary::wrap_under_get_rule(value) })
    }

    /// The name System Settings and networksetup show, which for unrenamed services is derived
    /// from the interface (the plist says "iPhone", the UI "iPhone USB").
    fn service_name(&self, id: &str) -> Option<String> {
        let id = CFString::new(id);
        // SAFETY: Copy returns +1 (or NULL), owned by the CFType; the name is borrowed from it.
        unsafe {
            let service = SCNetworkServiceCopy(self.raw(), id.as_concrete_TypeRef());
            if service.is_null() {
                return None;
            }
            let service = CFType::wrap_under_create_rule(service);
            let name = SCNetworkServiceGetName(service.as_CFTypeRef());
            (!name.is_null()).then(|| CFString::wrap_under_get_rule(name).to_string())
        }
    }

    fn path_json(&self, path: &str) -> Result<Option<Map<String, Value>>, StoreError> {
        self.path(path).map(|dict| dict_to_json(&dict)).transpose()
    }
}

/// Settings of the network services of the current location.
pub struct ScPreferencesStore;

impl SettingsStore for ScPreferencesStore {
    /// Enabled, visible, Ethernet-type services (Wi-Fi, Ethernet, bridges, iPhone USB) of the
    /// current set, in service order. VPN-type services are left alone.
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        let prefs = Session::open()?;
        let set = prefs
            .value("CurrentSet")
            .and_then(|v| v.downcast::<CFString>())
            .ok_or("系统网络配置缺少 CurrentSet")?
            .to_string();
        let Some(members) = prefs.path_json(&format!("{set}/Network/Service"))? else {
            return Ok(Vec::new());
        };
        let order = prefs
            .path_json(&format!("{set}/Network/Global/IPv4"))?
            .and_then(|ipv4| ipv4.get("ServiceOrder").cloned())
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default();

        let mut services = Vec::new();
        for id in members.keys() {
            // Service dictionaries also hold CFData, so only the needed fields are converted.
            let Some(service) = prefs.path(&format!("/NetworkServices/{id}")) else { continue };
            let inactive = field(&service, "__INACTIVE__")?.is_some_and(|v| v != 0 && v != false);
            let Some(interface) = prefs.path(&format!("/NetworkServices/{id}/Interface")) else { continue };
            let ethernet = field(&interface, "Type")?.as_ref().and_then(Value::as_str) == Some("Ethernet");
            // Built-in adapters (en4–en6 on Apple silicon) that the UI and networksetup hide.
            let hidden = field(&interface, "HiddenConfiguration")?.is_some_and(|v| v == Value::Bool(true));
            if inactive || !ethernet || hidden {
                continue;
            }
            let name = prefs.service_name(id).unwrap_or_else(|| id.clone());
            services.push(NetworkService { id: id.clone(), name });
        }
        services.sort_by_key(|s| order.iter().position(|id| id == &s.id).unwrap_or(usize::MAX));
        Ok(services)
    }

    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError> {
        let prefs = Session::open()?;
        if prefs.path(&format!("/NetworkServices/{id}")).is_none() {
            return Ok(None);
        }
        Ok(Some(prefs.path_json(&format!("/NetworkServices/{id}/{entity}"))?.unwrap_or_default()))
    }

    /// Writes all changes in one locked commit, then applies them. Services that disappeared
    /// are skipped rather than recreated. An empty dictionary removes the entity's key.
    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
        let prefs = Session::open()?;
        // SAFETY: valid session; waits for other writers.
        sc_ok(unsafe { SCPreferencesLock(prefs.raw(), 1) }, "SCPreferencesLock")?;
        let result = (|| {
            for (id, dict) in changes {
                if prefs.path(&format!("/NetworkServices/{id}")).is_none() {
                    tracing::warn!(service = id, entity, "network service is gone, not writing it");
                    continue;
                }
                let path = CFString::new(&format!("/NetworkServices/{id}/{entity}"));
                if dict.is_empty() {
                    if prefs.path(&path.to_string()).is_some() {
                        let ok = unsafe { SCPreferencesPathRemoveValue(prefs.raw(), path.as_concrete_TypeRef()) };
                        sc_ok(ok, "SCPreferencesPathRemoveValue")?;
                    }
                    continue;
                }
                let value = json_to_dict(dict)?;
                let ok = unsafe { SCPreferencesPathSetValue(prefs.raw(), path.as_concrete_TypeRef(), value.as_concrete_TypeRef()) };
                sc_ok(ok, "SCPreferencesPathSetValue")?;
            }
            sc_ok(unsafe { SCPreferencesCommitChanges(prefs.raw()) }, "SCPreferencesCommitChanges")?;
            sc_ok(unsafe { SCPreferencesApplyChanges(prefs.raw()) }, "SCPreferencesApplyChanges")
        })();
        unsafe { SCPreferencesUnlock(prefs.raw()) };
        if entity == "DNS" && result.is_ok() && !changes.is_empty() {
            flush_dns_caches();
        }
        result
    }
}

/// Each cache flush gets this long, then is killed.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Resolvers keep answers from the servers they had; failures are logged, the settings are in.
fn flush_dns_caches() {
    for (program, args) in [("/usr/bin/dscacheutil", &["-flushcache"][..]), ("/usr/bin/killall", &["-HUP", "mDNSResponder"][..])] {
        match run_for(program, args, FLUSH_TIMEOUT) {
            Ok(Some(status)) if status.success() => {}
            Ok(Some(status)) => tracing::warn!(program, %status, "flushing DNS caches failed"),
            Ok(None) => tracing::warn!(program, timeout = ?FLUSH_TIMEOUT, "flushing DNS caches timed out, killed"),
            Err(error) => tracing::warn!(program, %error, "flushing DNS caches failed"),
        }
    }
}

/// Runs `program` and waits up to `timeout`; `None` when it did not exit in time and was killed.
fn run_for(program: &str, args: &[&str], timeout: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
    let mut child = std::process::Command::new(program).args(args).spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn field(dict: &CFDictionary, key: &str) -> Result<Option<Value>, StoreError> {
    let key = CFString::new(key);
    // SAFETY: borrowed from the live dictionary; wrapping retains it.
    dict.find(key.as_CFTypeRef()).map(|v| to_json(&unsafe { CFType::wrap_under_get_rule(*v) })).transpose()
}

fn dict_to_json(dict: &CFDictionary) -> Result<Map<String, Value>, StoreError> {
    let (keys, values) = dict.get_keys_and_values();
    let mut map = Map::new();
    for (key, value) in keys.into_iter().zip(values) {
        // SAFETY: borrowed from the live dictionary; wrapping retains them.
        let (key, value) = unsafe { (CFType::wrap_under_get_rule(key), CFType::wrap_under_get_rule(value)) };
        let key = key.downcast::<CFString>().ok_or("系统代理配置包含非字符串键")?.to_string();
        map.insert(key, to_json(&value)?);
    }
    Ok(map)
}

/// Property list → JSON. Integers and floats stay distinct so values compare exactly after a
/// round trip through the journal.
fn to_json(value: &CFType) -> Result<Value, StoreError> {
    if let Some(s) = value.downcast::<CFString>() {
        return Ok(Value::String(s.to_string()));
    }
    if let Some(b) = value.downcast::<CFBoolean>() {
        return Ok(Value::Bool(b.into()));
    }
    if let Some(n) = value.downcast::<CFNumber>() {
        let float = unsafe { CFNumberIsFloatType(n.as_concrete_TypeRef()) } != 0;
        let number = if float { n.to_f64().and_then(Number::from_f64) } else { n.to_i64().map(Number::from) };
        return number.map(Value::Number).ok_or_else(|| "系统代理配置包含无效数值".into());
    }
    if let Some(array) = value.downcast::<CFArray>() {
        return array
            .iter()
            .map(|item| to_json(&unsafe { CFType::wrap_under_get_rule(*item) }))
            .collect::<Result<_, _>>()
            .map(Value::Array);
    }
    if let Some(dict) = value.downcast::<CFDictionary>() {
        return dict_to_json(&dict).map(Value::Object);
    }
    Err(format!("不支持的系统代理配置类型：{}", value.type_of()).into())
}

fn json_to_dict(map: &Map<String, Value>) -> Result<CFDictionary<CFString, CFType>, StoreError> {
    let pairs = map
        .iter()
        .map(|(k, v)| Ok((CFString::new(k), to_cf(v)?)))
        .collect::<Result<Vec<_>, StoreError>>()?;
    Ok(CFDictionary::from_CFType_pairs(&pairs))
}

fn to_cf(value: &Value) -> Result<CFType, StoreError> {
    Ok(match value {
        Value::String(s) => CFString::new(s).into_CFType(),
        Value::Bool(b) => CFBoolean::from(*b).into_CFType(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => CFNumber::from(i).into_CFType(),
            None => CFNumber::from(n.as_f64().ok_or("系统代理配置数值超出范围")?).into_CFType(),
        },
        Value::Array(items) => {
            let items = items.iter().map(to_cf).collect::<Result<Vec<_>, _>>()?;
            CFArray::from_CFTypes(&items).into_CFType()
        }
        Value::Object(map) => json_to_dict(map)?.into_CFType(),
        Value::Null => return Err("系统代理配置包含不支持的空值".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_round_trip_through_property_lists() {
        let original = json!({
            "HTTPEnable": 1,
            "HTTPProxy": "127.0.0.1",
            "Ratio": 0.5,
            "__INACTIVE__": true,
            "ExceptionsList": ["*.local", "169.254/16"],
            "Nested": {"Empty": [], "Inner": {"N": -3}}
        });
        let cf = json_to_dict(original.as_object().unwrap()).unwrap();
        assert_eq!(Value::Object(dict_to_json(&cf.to_untyped()).unwrap()), original);
    }

    #[test]
    fn null_is_rejected() {
        assert!(json_to_dict(json!({"A": null}).as_object().unwrap()).is_err());
    }
}
