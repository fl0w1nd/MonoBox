use helper_api::proto::{SystemDnsState, SystemProxyState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    SystemProxyFailed,
    SystemDnsFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Apply,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    pub operation: Operation,
    pub detail: String,
}

impl Problem {
    pub fn title(&self) -> &'static str {
        match (self.kind, self.operation) {
            (ProblemKind::SystemProxyFailed, Operation::Apply) => "系统代理设置失败",
            (ProblemKind::SystemProxyFailed, Operation::Clear) => "系统代理清除失败",
            (ProblemKind::SystemDnsFailed, Operation::Apply) => "系统 DNS 设置失败",
            (ProblemKind::SystemDnsFailed, Operation::Clear) => "系统 DNS 清除失败",
        }
    }

    pub fn note(&self) -> &'static str {
        match (self.kind, self.operation) {
            (ProblemKind::SystemProxyFailed, Operation::Apply) => "设置失败",
            (ProblemKind::SystemProxyFailed, Operation::Clear) => "清除失败",
            (ProblemKind::SystemDnsFailed, Operation::Apply) => "DNS 设置失败",
            (ProblemKind::SystemDnsFailed, Operation::Clear) => "DNS 清除失败",
        }
    }
}

pub fn system_proxy(state: Option<&SystemProxyState>) -> Vec<Problem> {
    state.map_or_else(Vec::new, |state| failures(ProblemKind::SystemProxyFailed, &state.apply_error, &state.clear_error))
}

pub fn system_dns(state: Option<&SystemDnsState>) -> Vec<Problem> {
    state.map_or_else(Vec::new, |state| failures(ProblemKind::SystemDnsFailed, &state.apply_error, &state.clear_error))
}

fn failures(kind: ProblemKind, apply_error: &str, clear_error: &str) -> Vec<Problem> {
    [(Operation::Apply, apply_error), (Operation::Clear, clear_error)]
        .into_iter()
        .filter(|(_, error)| !error.is_empty())
        .map(|(operation, error)| Problem { kind, operation, detail: error.to_owned() })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_names_the_setting_and_the_operation() {
        use Operation::*;
        use ProblemKind::*;
        let texts = |kind, operation| {
            let problem = Problem { kind, operation, detail: String::new() };
            (problem.title(), problem.note())
        };
        assert_eq!(texts(SystemProxyFailed, Apply), ("系统代理设置失败", "设置失败"));
        assert_eq!(texts(SystemProxyFailed, Clear), ("系统代理清除失败", "清除失败"));
        assert_eq!(texts(SystemDnsFailed, Apply), ("系统 DNS 设置失败", "DNS 设置失败"));
        assert_eq!(texts(SystemDnsFailed, Clear), ("系统 DNS 清除失败", "DNS 清除失败"));
    }

    #[test]
    fn only_failed_writes_and_clears_are_problems() {
        let leftover = SystemProxyState { applied: vec!["Wi-Fi".into()], leftover_cleanup_error: "denied".into(), ..Default::default() };
        assert_eq!((system_proxy(None), system_proxy(Some(&leftover)), system_dns(None)), (vec![], vec![], vec![]));
        let problem = |kind, operation, detail: &str| Problem { kind, operation, detail: detail.into() };
        let proxy = SystemProxyState { apply_error: "a".into(), ..leftover };
        assert_eq!(system_proxy(Some(&proxy)), [problem(ProblemKind::SystemProxyFailed, Operation::Apply, "a")]);
        let dns = SystemDnsState { apply_error: "a".into(), clear_error: "c".into() };
        assert_eq!(
            system_dns(Some(&dns)),
            [problem(ProblemKind::SystemDnsFailed, Operation::Apply, "a"), problem(ProblemKind::SystemDnsFailed, Operation::Clear, "c")]
        );
    }
}
