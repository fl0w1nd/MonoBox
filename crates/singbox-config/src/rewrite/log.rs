//! `log.output` and `log.timestamp` go: the core logs to stderr, which helperd captures, each line
//! with its seconds since the core began, as its API's log lines carry them.

use super::{Context, Report, Rewrite};
use crate::Config;

pub(super) fn apply(config: &mut Config, _: &Context, report: &mut Report) {
    let Some(log) = config.log.as_mut() else { return };
    if log.output.take().is_some() {
        report.rewrites.push(Rewrite::RemovedLogOutput);
    }
    if log.rest.remove("timestamp").is_some() {
        report.rewrites.push(Rewrite::RemovedLogTimestamp);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::rewrite;
    use super::*;

    #[test]
    fn drops_log_output_and_timestamp_and_keeps_the_rest() {
        let (out, rewrites) = rewrite(r#"{"log": {"level": "info", "output": "box.log", "timestamp": true}}"#);
        assert_eq!(out["log"], json!({"level": "info"}));
        assert_eq!(rewrites, [Rewrite::RemovedLogOutput, Rewrite::RemovedLogTimestamp]);
        assert_eq!(rewrites[0].to_string(), "remove /log/output");
        assert_eq!(rewrites[1].to_string(), "remove /log/timestamp");
    }
}
