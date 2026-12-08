# macOS：Helper 安装与 launchd

## 标识

| 项 | 值 |
|---|---|
| 显示名 | MonoBox Helper |
| launchd label | `dev.monobox.helper`（system 域） |
| plist | `/Library/LaunchDaemons/dev.monobox.helper.plist` |
| 安装目录 | `/Library/Application Support/monobox/bin/`：`monobox-helper`、`sing-box` |
| 状态目录 | `/Library/Application Support/monobox/state/`（0700），核心工作目录为其中的 `core/` |
| 日志目录 | `/Library/Logs/monobox/` |
| socket | `/var/run/monobox/helper.sock`，0600，属主为 owner |
| 安装脚本 | `scripts/macos/helper.sh`；app 包内为 `Contents/Resources/helper/helper.sh` |

GUI 与 helperd 共用 `helper_api::macos::Dirs` 中的路径。

## helperd

`monobox-helper --uid <uid>` 为服务入口。另有子命令：`ping`（等待 socket 就绪）、`restore-system-proxy`（helperd 停止后按 journal 恢复系统代理，供卸载使用；恢复失败时保留 journal，以非零退出）、`launchd-plist <uid>`（输出 launchd 任务的 plist，供安装使用）。

## launchd 任务

- `RunAtLoad`、`KeepAlive`：helperd 常驻；停止核心通过 RPC，不用 `launchctl stop`。
- 不设置 `AbandonProcessGroup`：核心留在 helperd 的进程组内，helperd 退出时由 launchd 回收；helperd 与核心均不调用 `setsid`/`setpgid`。
- `ExitTimeOut` 大于核心终止上限、系统代理恢复与默认 resolver 删除所需时间之和。

## helper.sh

`install`、`uninstall`、`restart` 需要 root，由 GUI 经管理员密码对话框执行。

| 子命令 | 行为 |
|---|---|
| `install` | 把二进制复制到安装目录中的临时文件并清除 quarantine，以其中的 Helper 生成 plist（`launchd-plist`），以其中的核心执行 `sing-box version`；此前任一步失败时旧任务、旧二进制与旧 plist 不变。随后卸下旧任务，以临时文件替换二进制与 plist，bootstrap，等待就绪。plist 在 Helper 二进制内，改 plist 即改变 Helper 的 SHA-256，GUI 据此要求更新（[lifecycle.md](lifecycle.md#gui-连接)）。更新即重新安装；不保留旧二进制，此后的失败不回滚 |
| `uninstall [--purge]` | 卸下任务；仍有系统代理 journal 时先执行 `restore-system-proxy`，恢复失败则保留安装并以非零退出。默认保留状态与日志，`--purge` 一并删除 |
| `restart` | `launchctl kickstart -k`，等待就绪；会话随旧 helperd 结束，核心不自行恢复（[lifecycle.md](lifecycle.md#开关)） |
| `status` | 打印 launchd 状态并 `ping` |

## GUI 侧（`app-state/src/installer/macos.rs`）

- 安装、更新、卸载、重启以 `osascript … with administrator privileges` 执行 app 包内 `helper.sh` 的对应子命令。包内文件不完整时不提供安装。
- 已安装的 Helper 与核心须与包内的相符，否则 GUI 不打开会话（[lifecycle.md](lifecycle.md#gui-连接)）。
- GUI 用包内 sing-box 执行 `sing-box schema` 与 `sing-box check`（[configuration.md](configuration.md)）。
