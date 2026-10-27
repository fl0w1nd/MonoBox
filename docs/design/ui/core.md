# 核心页

实现：`crates/app/src/view/core.rs`。四张设置卡片（[components.md](components.md)），图标色：sing-box 天蓝、系统代理绿、API 紫、工作目录琥珀。

## sing-box

| 行 | 内容 |
|---|---|
| 版本 | 已连接：`Status.core_version`（核心未运行时为「—」）；未连接：app 包内核心版本 +「（内置）」。已安装的核心与 app 包内不同时，左侧显示「可更新到 <版本>」（版本相同时为「可更新」）。更新操作在系统页 |
| 数据大小 | `GetWorkingDirectory.size`；读取中为「…」；未连接为「Helper 未连接」；错误为红字原文 |

## 系统代理

helperd 注入的 mixed 入站（[../runtime-config.md](../runtime-config.md)）。

| 行 | 控件 |
|---|---|
| 地址 | `127.0.0.1:<端口>`；`proxy_lan` 时另一行本机局域网地址；各带复制 |
| 端口 | 输入框，默认 7890 |
| 允许局域网连接 | 开关 |

## API

`api` 服务的覆写值。

| 行 | 控件 |
|---|---|
| 地址 | `http://127.0.0.1:<端口>`；`api.lan` 时另一行局域网地址；各带复制 |
| 端口 | 输入框，默认 9090 |
| 密钥 | 等宽输入框；显示/隐藏、复制、重新生成；不能为空。首次启动 GUI 时生成（16 字节随机十六进制） |
| 允许局域网连接 | 开关 |
| 允许的来源 | 逗号分隔，对应 `access_control_allow_origin` |
| 允许私有网络访问 | 开关，对应 `access_control_allow_private_network` |

dashboard 不由 GUI 设置；用户在配置的 `api` 服务中写入，helperd 保留。

## 设置的生效

- 两组设置写入 `settings.json` 的 `overrides`，下次 `Start` 生效；运行中修改不重启核心。
- 运行中的实际值（`Status.overrides`）与设置不同时，控件左侧显示「运行中：<值>」；密钥只显示末四位；开关显示「开」/「关」。
- 端口、来源输入框宽 220 px，密钥框宽 280 px，等宽字体。输入时即保存；失焦或回车时非法值还原为已保存的值。

## 工作目录

- 路径：`/Library/Application Support/gpui-box/state/core`（root 0700）。大小和清空经 helperd（`GetWorkingDirectory`、`CleanWorkingDirectory`）。
- 「清空…」（淡红描边，垃圾桶图标）：确认对话框。核心停止时：标题「清空工作目录？」，确定「清空」；核心运行中：标题「核心正在运行」，确定「停止并清空」（先 `Stop` 再清空）。说明「清空节点选择、规则集等缓存，不可撤销」。
