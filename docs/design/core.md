# 核心页

参考 sing-box for Apple 的 设置 → Core（`CoreView.swift`）。

## 官方的做法

- Version、Data Size（工作目录大小；系统扩展版要 root helper 才读得到，读不到时红字 Unavailable）。
- Beta Settings：Disable Deprecated Warnings。开着时，连接成功后不再弹出"Deprecated Warning"。
- Working Directory：Open（系统扩展版没有，目录在 root 那边）、Destroy（核心运行时先问"停止服务并继续"）。
- 弃用警告：状态变成已连接后调 `GetDeprecatedWarnings`，一条一个弹窗，标题 Deprecated Warning，正文是本地化的 message；有迁移链接时多一个 Documentation 按钮。关掉一个，隔 300ms 弹下一个。

## 这里的取舍

- 版本、数据大小一张卡；警告开关一张卡；工作目录一张卡。版本和 Helper 的"可更新"状态在这里显示，更新动作还在系统页（内核和 Helper 一起装）。
- 工作目录是 `/Library/Application Support/gpui-box/state/core`，只有 root 能进：大小和清空都走 helperd（`GetWorkingDirectory` / `CleanWorkingDirectory`，核心没停时拒绝）。和官方系统扩展版一样，不提供"打开"。
- 弃用警告：每个核心进程（generation）看一次；正文用 `description`、两个版本号自己拼中文，`impending` 时补一句"下个版本就会移除"。
- `sing-box run` 的 `api` 服务不收集弃用信息（注册的是只写 stderr 的 manager），`GetDeprecatedWarnings` 总是空列表；fork 补上之前弹窗不会出现（fork 当前 1.15.0-alpha.8 也还没补）。
- 只用 fork 核心，不做切换。版本卡显示的是 fork 的版本号（如 `1.15.0-alpha.8-6b67ed2f4`）。
- 系统页、关于页不再显示内核版本。
