//! `log.output` goes: the core logs to stderr, which helperd captures.

use super::{Context, Report, Rewrite};
use crate::Config;

pub(super) fn apply(config: &mut Config, _: &Context, report: &mut Report) {
    if let Some(output) = config.log.as_mut().and_then(|log| log.output.take()) {
        report.rewrites.push(Rewrite::RemovedLogOutput { output });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::rewrite;
    use super::*;

    #[test]
    fn drops_log_output_and_keeps_the_rest() {
        let (out, rewrites) = rewrite(r#"{"log": {"level": "info", "output": "box.log", "timestamp": true}}"#);
        assert_eq!(out["log"], json!({"level": "info", "timestamp": true}));
        assert_eq!(rewrites, [Rewrite::RemovedLogOutput { output: "box.log".into() }]);
        assert_eq!(rewrites[0].to_string(), "remove /log/output");
    }
}
