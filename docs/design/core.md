# 核心页

参考 sing-box for Apple 的 设置 → Core（`CoreView.swift`）。

## 官方的做法

- Version、Data Size（工作目录大小；系统扩展版要 root helper 才读得到，读不到时红字 Unavailable）。
- Working Directory：Open（系统扩展版没有，目录在 root 那边）、Destroy（核心运行时先问"停止服务并继续"）。
- Beta Settings：Disable Deprecated Warnings，连接后逐条弹出配置里用到的弃用功能。

## 这里的取舍

- 版本、数据大小一张卡；系统代理、API 各一张卡（见下）；工作目录一张卡。内核版本和内核的"可更新"状态在这里显示，更新动作还在系统页（内核和 Helper 一起装）。
- 工作目录是 `/Library/Application Support/gpui-box/state/core`，只有 root 能进：大小和清空都走 helperd（`GetWorkingDirectory` / `CleanWorkingDirectory`，核心没停时拒绝）。和官方系统扩展版一样，不提供"打开"。
- 不做弃用警告：`sing-box run` 的 `api` 服务本来就不收集（`GetDeprecatedWarnings` 恒为空），决定不在 fork 里补。弃用信息只出现在核心日志里；部分临近移除的功能会让 CLI 直接退出（要设对应的 `ENABLE_DEPRECATED_*` 才能继续），表现为启动失败。
- 只用 fork 核心，不做切换。版本卡显示的是 fork 的版本号（如 `1.15.0-alpha.12-extended.1`）。
- 系统页、关于页不再显示内核版本。

## 外观

四张卡片使用[共用设置卡片](overview.md#共用控件)：sing-box 天蓝、系统代理绿色、API 紫色、工作目录琥珀色。地址放在带复制按钮的浅色凹槽里；端口和来源输入框宽 220px，密钥框宽 280px，使用等宽文字，右侧是复制和重新生成。清空工作目录使用带垃圾桶图标的淡红描边按钮。

## 系统代理与 API（官方没有）

每次启动时覆写进配置的设置，规则见 `docs/research/macos-lifecycle.md` §3.2。改了下次启动生效，运行中不自动重启；运行中的值和设置不同时，那一行控件左边显示「运行中：<值>」（端口回退时就是实际端口，密钥只显示末四位）。

- **系统代理**：地址（`127.0.0.1:<端口>`，允许局域网时再加一行本机局域网地址，各带复制）、端口（默认 7890）、允许局域网连接。
- **API**：地址（`http://` 开头，同上）、端口（默认 9090）、密钥（首次启动 GUI 时随机生成；可编辑、可显示、复制、重新生成；不能为空）、允许局域网连接、允许的来源（逗号分隔，对应 `access_control_allow_origin`）、允许私有网络访问。dashboard 不在这里，用户在配置里自己写。
- 端口被占用时逐个往上加；文本框边输边存，失焦或回车时非法输入还原成已保存的值。
