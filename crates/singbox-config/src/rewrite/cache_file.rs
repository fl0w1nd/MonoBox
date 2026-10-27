//! `experimental.cache_file.path`, when the profile has a cache file, goes into helperd's working
//! directory.

use super::{Context, Report, Rewrite};
use crate::Config;

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let Some(cache_file) = config.experimental.as_mut().and_then(|e| e.cache_file.as_mut()) else { return };
    let pinned = ctx.cache_file.to_string_lossy().into_owned();
    if cache_file.path.as_deref() != Some(pinned.as_str()) {
        report.rewrites.push(Rewrite::MovedCacheFile { from: cache_file.path.take(), to: pinned.clone() });
        cache_file.path = Some(pinned);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{CACHE_FILE, rewrite};
    use super::*;

    #[test]
    fn pins_cache_file_and_keeps_the_rest_of_experimental() {
        let (out, rewrites) = rewrite(
            r#"{"experimental": {"cache_file": {"enabled": true, "path": "~/cache.db"}, "clash_api": {"external_controller": "127.0.0.1:9090"}}}"#,
        );
        assert_eq!(
            out["experimental"],
            json!({"cache_file": {"path": CACHE_FILE, "enabled": true}, "clash_api": {"external_controller": "127.0.0.1:9090"}})
        );
        assert_eq!(rewrites, [Rewrite::MovedCacheFile { from: Some("~/cache.db".into()), to: CACHE_FILE.into() }]);
        assert_eq!(rewrites[0].to_string(), format!("replace /experimental/cache_file/path \"{CACHE_FILE}\""));
    }

    #[test]
    fn cache_file_without_path_is_pinned_too() {
        let (out, rewrites) = rewrite(r#"{"experimental": {"cache_file": {"enabled": true}}}"#);
        assert_eq!(out["experimental"]["cache_file"]["path"], CACHE_FILE);
        assert_eq!(rewrites, [Rewrite::MovedCacheFile { from: None, to: CACHE_FILE.into() }]);
        assert_eq!(rewrites[0].to_string(), format!("add /experimental/cache_file/path \"{CACHE_FILE}\""));
    }

    #[test]
    fn pinned_path_is_not_a_rewrite() {
        let (_, rewrites) = rewrite(&format!(r#"{{"experimental": {{"cache_file": {{"path": "{CACHE_FILE}"}}}}}}"#));
        assert!(rewrites.is_empty());
    }
}
