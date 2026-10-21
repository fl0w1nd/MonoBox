# 核心页

参考 sing-box for Apple 的 设置 → Core（`CoreView.swift`）。

## 官方的做法

- Version、Data Size（工作目录大小；系统扩展版要 root helper 才读得到，读不到时红字 Unavailable）。
- Working Directory：Open（系统扩展版没有，目录在 root 那边）、Destroy（核心运行时先问"停止服务并继续"）。
- Beta Settings：Disable Deprecated Warnings，连接后逐条弹出配置里用到的弃用功能。

## 这里的取舍

- 版本、数据大小一张卡；工作目录一张卡。版本和 Helper 的"可更新"状态在这里显示，更新动作还在系统页（内核和 Helper 一起装）。
- 工作目录是 `/Library/Application Support/gpui-box/state/core`，只有 root 能进：大小和清空都走 helperd（`GetWorkingDirectory` / `CleanWorkingDirectory`，核心没停时拒绝）。和官方系统扩展版一样，不提供"打开"。
- 不做弃用警告：`sing-box run` 的 `api` 服务本来就不收集（`GetDeprecatedWarnings` 恒为空），决定不在 fork 里补。弃用信息只出现在核心日志里；部分临近移除的功能会让 CLI 直接退出（要设对应的 `ENABLE_DEPRECATED_*` 才能继续），表现为启动失败。
- 只用 fork 核心，不做切换。版本卡显示的是 fork 的版本号（如 `1.15.0-alpha.12-extended.1`）。
- 系统页、关于页不再显示内核版本。
