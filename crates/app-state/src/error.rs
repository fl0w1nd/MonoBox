use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    HelperNotConnected,
    CoreNotRunning,
    CoreRunning,
    CoreUnavailable,
    Timeout,
    Unsupported,
    CoreStatus(tonic::Code),
    DiskFull,
    PermissionDenied,
    FileNotFound,
    DownloadTimeout,
    DownloadFailed,
    CannotConnect { host: String },
    PortInUse(u16),
    ServerStatus(u16),
    ProfileNotFound,
    BuiltInProfile,
    RemoteProfile,
    LocalProfile,
    ProfileInUse,
    ProfileUpdating,
    ProfileChanged,
    EmptyName,
    TooLarge,
    InvalidProfile,
    NotAProfile,
    MalformedSettings,
    InvalidBackup,
    UnsupportedBackup(u64),
    Restoring,
    CheckFailed,
    InvalidUrl,
    InvalidDomain,
    InvalidHost,
    InvalidServer,
    Unresolved,
    NoNetwork,
    NothingToSend,
    Incomplete,
    NotShipped,
    Superseded,
    SystemProxyCleanupFailed,
    SystemDnsCleanupFailed,
    NoTrustedKeys,
    SignatureInvalid,
    ManifestInvalid,
    ChecksumMismatch,
    Other,
}

impl Error {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: Some(detail.into()) }
    }

    pub fn other(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other, detail)
    }

    pub fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::new(io_kind(error), format!("{}: {error}", path.display()))
    }

    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn summary(&self) -> Option<String> {
        use ErrorKind as K;
        Some(match &self.kind {
            K::HelperNotConnected => "MonoBox Helper 未连接".into(),
            K::CoreNotRunning => "核心未运行".into(),
            K::CoreRunning => "核心运行时无法修改".into(),
            K::CoreUnavailable => "核心不可用".into(),
            K::Timeout => "请求超时".into(),
            K::Unsupported => "当前核心不支持此功能".into(),
            K::DiskFull => "磁盘已满".into(),
            K::PermissionDenied => "没有权限".into(),
            K::FileNotFound => "文件不存在".into(),
            K::DownloadTimeout => "下载超时".into(),
            K::CannotConnect { host } => format!("无法连接 {host}"),
            K::PortInUse(port) => format!("端口 {port} 已被占用"),
            K::ServerStatus(code) => format!("服务器返回 {code}"),
            K::ProfileNotFound => "配置不存在".into(),
            K::BuiltInProfile => "内置配置不能修改".into(),
            K::RemoteProfile => "远程配置的内容不能修改".into(),
            K::LocalProfile => "本地配置没有订阅".into(),
            K::ProfileInUse => "配置正在使用".into(),
            K::ProfileUpdating => "配置正在更新".into(),
            K::ProfileChanged => "配置已改变".into(),
            K::EmptyName => "名称不能为空".into(),
            K::TooLarge => format!("配置超过 {} MiB", helper_api::MAX_CONFIG_BYTES >> 20),
            K::InvalidProfile => "无效的配置".into(),
            K::NotAProfile => "不是 sing-box 配置".into(),
            K::MalformedSettings => "设置文件格式错误".into(),
            K::InvalidBackup => "无效的备份文件".into(),
            K::UnsupportedBackup(version) => format!("不支持的备份格式版本 {version}"),
            K::Restoring => "正在恢复备份".into(),
            K::CheckFailed => "配置校验失败".into(),
            K::InvalidUrl => "无效的 URL".into(),
            K::InvalidDomain => "无效的域名".into(),
            K::InvalidHost => "无效的域名或 IP".into(),
            K::InvalidServer => "无效的服务器".into(),
            K::Unresolved => "域名解析失败".into(),
            K::NoNetwork => "无网络".into(),
            K::NothingToSend => "没有可发送的文件".into(),
            K::Incomplete => "文件不完整".into(),
            K::NotShipped => crate::installer::NOT_SHIPPED.into(),
            K::Superseded => "核心已更换".into(),
            K::SystemProxyCleanupFailed => "系统代理清除失败".into(),
            K::SystemDnsCleanupFailed => "系统 DNS 清除失败".into(),
            K::NoTrustedKeys => "未启用更新".into(),
            K::SignatureInvalid => "更新签名无效".into(),
            K::ManifestInvalid => "更新信息无效".into(),
            K::ChecksumMismatch => "安装包校验不符".into(),
            K::DownloadFailed | K::CoreStatus(_) | K::Other => return None,
        })
    }

    pub fn has_clear_cause(&self) -> bool {
        use ErrorKind as K;
        !matches!(
            self.kind,
            K::HelperNotConnected
                | K::CoreNotRunning
                | K::CoreUnavailable
                | K::CoreStatus(_)
                | K::Timeout
                | K::DownloadFailed
                | K::Superseded
                | K::SystemProxyCleanupFailed
                | K::SystemDnsCleanupFailed
                | K::Other
        )
    }

    pub fn text(&self) -> String {
        match (self.summary(), self.detail()) {
            (Some(summary), Some(detail)) => format!("{summary}：{detail}"),
            (Some(summary), None) => summary,
            (None, _) => self.to_string(),
        }
    }

    pub(crate) fn helper(status: tonic::Status) -> Self {
        let kind = match status.code() {
            tonic::Code::Unavailable => ErrorKind::HelperNotConnected,
            _ => ErrorKind::Other,
        };
        Self::new(kind, message(&status))
    }

    pub(crate) fn core(status: tonic::Status) -> Self {
        let kind = match status.code() {
            tonic::Code::Unavailable => ErrorKind::CoreUnavailable,
            tonic::Code::DeadlineExceeded => ErrorKind::Timeout,
            tonic::Code::Unimplemented => ErrorKind::Unsupported,
            code => ErrorKind::CoreStatus(code),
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(detail) = &self.detail {
            return f.write_str(detail);
        }
        use ErrorKind as K;
        match &self.kind {
            K::HelperNotConnected => f.write_str("not connected to the helper"),
            K::CoreNotRunning => f.write_str("the core is not running"),
            K::CoreRunning => f.write_str("this cannot be changed while the core is starting or running"),
            K::CoreUnavailable => f.write_str("the core is unavailable"),
            K::Timeout => f.write_str("the request timed out"),
            K::Unsupported => f.write_str("unsupported by the core"),
            K::CoreStatus(code) => write!(f, "{code}"),
            K::DiskFull => f.write_str("no space left on device"),
            K::PermissionDenied => f.write_str("permission denied"),
            K::FileNotFound => f.write_str("file not found"),
            K::DownloadTimeout => f.write_str("download timed out"),
            K::DownloadFailed => f.write_str("download failed"),
            K::CannotConnect { host } => write!(f, "cannot connect to {host}"),
            K::PortInUse(port) => write!(f, "port {port} is in use"),
            K::ServerStatus(code) => write!(f, "server returned {code}"),
            K::ProfileNotFound => f.write_str("profile not found"),
            K::BuiltInProfile => f.write_str("the built-in profile cannot be changed"),
            K::RemoteProfile => f.write_str("the content of a remote profile cannot be changed"),
            K::LocalProfile => f.write_str("a local profile has no subscription"),
            K::ProfileInUse => f.write_str("the profile is in use"),
            K::ProfileUpdating => f.write_str("the profile is already being updated"),
            K::ProfileChanged => f.write_str("the profile was changed meanwhile"),
            K::EmptyName => f.write_str("empty name"),
            K::TooLarge => write!(f, "content over {} MiB", helper_api::MAX_CONFIG_BYTES >> 20),
            K::InvalidProfile => f.write_str("invalid configuration"),
            K::NotAProfile => f.write_str("not a sing-box configuration"),
            K::MalformedSettings => f.write_str("the settings file is malformed"),
            K::InvalidBackup => f.write_str("invalid backup"),
            K::UnsupportedBackup(version) => write!(f, "unsupported backup format version {version}"),
            K::Restoring => f.write_str("a backup is being restored"),
            K::CheckFailed => f.write_str("sing-box check failed"),
            K::InvalidUrl => f.write_str("invalid URL"),
            K::InvalidDomain => f.write_str("invalid domain"),
            K::InvalidHost => f.write_str("invalid host"),
            K::InvalidServer => f.write_str("invalid DNS server"),
            K::Unresolved => f.write_str("the domain was not resolved"),
            K::NoNetwork => f.write_str("no network"),
            K::NothingToSend => f.write_str("no regular files to send"),
            K::Incomplete => f.write_str("incomplete file"),
            K::NotShipped => f.write_str("the helper is not shipped with this build"),
            K::Superseded => f.write_str("the core session changed"),
            K::SystemProxyCleanupFailed => f.write_str("the system proxy was not cleaned up"),
            K::SystemDnsCleanupFailed => f.write_str("the system DNS was not cleaned up"),
            K::NoTrustedKeys => f.write_str("no update signing key is built in"),
            K::SignatureInvalid => f.write_str("the update manifest signature is invalid"),
            K::ManifestInvalid => f.write_str("the update manifest is invalid"),
            K::ChecksumMismatch => f.write_str("the download does not match its checksum"),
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
        let other = Error::core(tonic::Status::not_found("outbound not found: a"));
        assert_eq!((other.text(), other.to_string()), ("outbound not found: a".into(), "outbound not found: a".into()));
        assert_eq!((other.kind(), other.summary(), other.detail()), (&ErrorKind::CoreStatus(tonic::Code::NotFound), None, Some("outbound not found: a")));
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
