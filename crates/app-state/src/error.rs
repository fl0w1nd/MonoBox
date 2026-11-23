//! The error of an operation the GUI runs: its kind, which the GUI puts in its own words with
//! [`Error::summary`], and the detail in the words of whatever failed.

use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    /// `None` when the kind says it all.
    detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    HelperNotConnected,
    CoreNotRunning,
    /// The core's service cannot take the call now: starting, stopping, or the connection is
    /// broken.
    CoreUnavailable,
    /// The call's deadline passed.
    Timeout,
    /// The running core does not offer the call.
    Unsupported,
    /// helperd refused because the core runs.
    CoreRunning,
    DiskFull,
    PermissionDenied,
    FileNotFound,
    DownloadTimeout,
    CannotConnect { host: String },
    ServerStatus(u16),
    ProfileNotFound,
    BuiltInProfile,
    EmptyName,
    /// Content over [`helper_api::MAX_CONFIG_BYTES`].
    TooLarge,
    /// Content that does not parse as a sing-box configuration.
    InvalidProfile,
    /// Content that is not a JSON object.
    NotAProfile,
    /// `sing-box check` refused the content.
    CheckFailed,
    InvalidUrl,
    NothingToSend,
    /// A file transfer ended short of its size.
    Incomplete,
    /// The app runs without the helper and core it installs.
    NotShipped,
    /// The request was for a core session that is no longer the connected one; it did not run.
    Superseded,
    /// Restoring the system proxy after the core stopped failed.
    SystemProxyNotRestored,
    /// Removing the system DNS set for the core failed after it stopped.
    SystemDnsNotRestored,
    Other,
}

impl Error {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: Some(detail.into()) }
    }

    pub fn other(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other, detail)
    }

    /// An I/O error on `path`.
    pub fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::new(io_kind(error), format!("{}: {error}", path.display()))
    }

    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    /// What failed, in its own words; `None` when the kind says it all.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// What happened, in the GUI's words; `None` for [`ErrorKind::Other`], whose detail is all
    /// there is.
    pub fn summary(&self) -> Option<String> {
        use ErrorKind as K;
        Some(match &self.kind {
            K::HelperNotConnected => "GPUI-Box Helper 未连接".into(),
            K::CoreNotRunning => "核心未运行".into(),
            K::CoreUnavailable => "核心不可用".into(),
            K::Timeout => "请求超时".into(),
            K::Unsupported => "当前核心不支持此功能".into(),
            K::CoreRunning => "核心仍在运行".into(),
            K::DiskFull => "磁盘已满".into(),
            K::PermissionDenied => "没有权限".into(),
            K::FileNotFound => "文件不存在".into(),
            K::DownloadTimeout => "下载超时".into(),
            K::CannotConnect { host } => format!("无法连接 {host}"),
            K::ServerStatus(code) => format!("服务器返回 {code}"),
            K::ProfileNotFound => "配置不存在".into(),
            K::BuiltInProfile => "内置配置不能修改".into(),
            K::EmptyName => "名称不能为空".into(),
            K::TooLarge => format!("配置超过 {} MiB", helper_api::MAX_CONFIG_BYTES >> 20),
            K::InvalidProfile => "无效的配置".into(),
            K::NotAProfile => "不是 sing-box 配置".into(),
            K::CheckFailed => "配置校验失败".into(),
            K::InvalidUrl => "无效的 URL".into(),
            K::NothingToSend => "没有可发送的文件".into(),
            K::Incomplete => "文件不完整".into(),
            K::NotShipped => crate::installer::NOT_SHIPPED.into(),
            K::Superseded => "核心已更换".into(),
            K::SystemProxyNotRestored => "系统代理未能恢复".into(),
            K::SystemDnsNotRestored => "系统 DNS 未能恢复".into(),
            K::Other => return None,
        })
    }

    /// The summary with the detail after it, `核心不可用：broken pipe`, for a single line; either
    /// alone when the other is missing.
    pub fn text(&self) -> String {
        match (self.summary(), self.detail()) {
            (Some(summary), Some(detail)) => format!("{summary}：{detail}"),
            (Some(summary), None) => summary,
            (None, _) => self.to_string(),
        }
    }

    /// A failed helperd call.
    pub(crate) fn helper(status: tonic::Status) -> Self {
        let kind = match status.code() {
            tonic::Code::FailedPrecondition => ErrorKind::CoreRunning,
            tonic::Code::Unavailable => ErrorKind::HelperNotConnected,
            _ => ErrorKind::Other,
        };
        Self::new(kind, message(&status))
    }

    /// A failed call to the core.
    pub(crate) fn core(status: tonic::Status) -> Self {
        let kind = match status.code() {
            tonic::Code::Unavailable => ErrorKind::CoreUnavailable,
            tonic::Code::DeadlineExceeded => ErrorKind::Timeout,
            tonic::Code::Unimplemented => ErrorKind::Unsupported,
            _ => ErrorKind::Other,
        };
        Self::new(kind, message(&status))
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self { kind, detail: None }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::new(io_kind(&error), error.to_string())
    }
}

impl From<tokio::task::JoinError> for Error {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::other(error.to_string())
    }
}

/// The detail, else the kind in English.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(detail) = &self.detail {
            return f.write_str(detail);
        }
        use ErrorKind as K;
        match &self.kind {
            K::HelperNotConnected => f.write_str("not connected to the helper"),
            K::CoreNotRunning => f.write_str("the core is not running"),
            K::CoreUnavailable => f.write_str("the core is unavailable"),
            K::Timeout => f.write_str("the request timed out"),
            K::Unsupported => f.write_str("unsupported by the core"),
            K::CoreRunning => f.write_str("the core is running"),
            K::DiskFull => f.write_str("no space left on device"),
            K::PermissionDenied => f.write_str("permission denied"),
            K::FileNotFound => f.write_str("file not found"),
            K::DownloadTimeout => f.write_str("download timed out"),
            K::CannotConnect { host } => write!(f, "cannot connect to {host}"),
            K::ServerStatus(code) => write!(f, "server returned {code}"),
            K::ProfileNotFound => f.write_str("profile not found"),
            K::BuiltInProfile => f.write_str("the built-in profile cannot be changed"),
            K::EmptyName => f.write_str("empty name"),
            K::TooLarge => write!(f, "content over {} MiB", helper_api::MAX_CONFIG_BYTES >> 20),
            K::InvalidProfile => f.write_str("invalid configuration"),
            K::NotAProfile => f.write_str("not a sing-box configuration"),
            K::CheckFailed => f.write_str("sing-box check failed"),
            K::InvalidUrl => f.write_str("invalid URL"),
            K::NothingToSend => f.write_str("no regular files to send"),
            K::Incomplete => f.write_str("incomplete file"),
            K::NotShipped => f.write_str("the helper is not shipped with this build"),
            K::Superseded => f.write_str("the core session changed"),
            K::SystemProxyNotRestored => f.write_str("the system proxy was not restored"),
            K::SystemDnsNotRestored => f.write_str("the system DNS was not restored"),
            K::Other => f.write_str("error"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn io_kind(error: &std::io::Error) -> ErrorKind {
    match error.kind() {
        std::io::ErrorKind::NotFound => ErrorKind::FileNotFound,
        std::io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        std::io::ErrorKind::StorageFull => ErrorKind::DiskFull,
        _ => ErrorKind::Other,
    }
}

/// A status's message, else its code's description, then the error that caused it, such as a
/// transport error's socket error. A status made from an error carries it as both; it is told
/// once.
fn message(status: &tonic::Status) -> String {
    let message = if status.message().is_empty() { status.code().description() } else { status.message() };
    match std::error::Error::source(status) {
        Some(source) if source.to_string() == message => lifecycle::error::chain(source),
        Some(source) => format!("{message}: {}", lifecycle::error::chain(source)),
        None => message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_classified_by_code() {
        assert_eq!(Error::core(tonic::Status::unimplemented("")).kind(), &ErrorKind::Unsupported);
        assert_eq!(Error::core(tonic::Status::unavailable("broken pipe")).kind(), &ErrorKind::CoreUnavailable);
        assert_eq!(Error::core(tonic::Status::deadline_exceeded("")).kind(), &ErrorKind::Timeout);
        assert_eq!(Error::helper(tonic::Status::failed_precondition("the core is running")).kind(), &ErrorKind::CoreRunning);
        let other = Error::core(tonic::Status::not_found("outbound not found: a"));
        assert_eq!((other.kind(), other.summary(), other.detail()), (&ErrorKind::Other, None, Some("outbound not found: a")));
    }

    #[test]
    fn a_line_has_the_summary_then_the_detail() {
        assert_eq!(Error::core(tonic::Status::unavailable("broken pipe")).text(), "核心不可用：broken pipe");
        assert_eq!(Error::from(ErrorKind::EmptyName).text(), "名称不能为空");
        assert_eq!(Error::other("boom").text(), "boom");
    }

    #[test]
    fn an_empty_message_reads_as_the_code() {
        assert_eq!(Error::core(tonic::Status::unimplemented("")).detail(), Some("Operation is not implemented or not supported"));
    }

    #[test]
    fn a_status_keeps_its_cause_once() {
        #[derive(Debug, thiserror::Error)]
        #[error("connection failed")]
        struct Connect(#[source] std::io::Error);

        let refused = || std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        let detail = |status| Error::core(status).detail().unwrap().to_owned();
        assert_eq!(detail(tonic::Status::from_error(Box::new(refused()))), "connection refused");
        assert_eq!(detail(tonic::Status::from_error(Box::new(Connect(refused())))), "connection failed: connection refused");
    }

    #[test]
    fn io_errors_keep_their_path() {
        let error = Error::io(Path::new("/a/b.json"), &std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(error.kind(), &ErrorKind::FileNotFound);
        assert!(error.to_string().starts_with("/a/b.json: "));
    }
}
