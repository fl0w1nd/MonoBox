# macOS：helperd 安装与 launchd

## 标识

| 项 | 值 |
|---|---|
| 显示名 | GPUI-Box Helper |
| launchd label | `dev.gpuibox.helper`（system 域） |
| plist | `/Library/LaunchDaemons/dev.gpuibox.helper.plist`，root:wheel 0644 |
| 二进制 | `/Library/Application Support/gpui-box/bin/gpui-box-helper`、`…/bin/sing-box`，root:wheel 0755 |
| socket | `/var/run/gpui-box/helper.sock`（目录 0755） |
| 安装脚本 | `scripts/macos/helper.sh`；app 包内为 `Contents/Resources/helper/helper.sh` |

「helperd」只用于 crate 名和文档。GUI 与 helperd 的 bin、state、core、logs 路径共用 `helper_api::macos::Dirs`。

## helperd 参数

```
gpui-box-helper --owner-uid <uid> [--socket <path>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
gpui-box-helper ping [<socket>]
gpui-box-helper restore [<state-dir>]
gpui-box-helper --version
```

- `--version` 只能单独使用。
- `--owner-uid` 必填。socket 0600、属主为 owner；只接受 peer UID 为 owner 或 0 的连接。
- `ping`：对 socket 调 `GetInfo`，每 200 ms 重试，最多 50 次。
- `restore`：按 `state/` 中的 journal 恢复系统代理（[system-proxy.md](system-proxy.md#restore)），供 helperd 停止后的卸载使用；跳过已被覆盖的服务，成功后删除 journal 并以零退出；设置恢复失败时保留 journal，以非零退出。

## plist

| 键 | 值 | 约束 |
|---|---|---|
| `ProgramArguments` | `bin/gpui-box-helper --owner-uid <uid>` | 固定路径 |
| `RunAtLoad`、`KeepAlive` | true | 停止核心通过 RPC，不用 `launchctl stop` |
| `ThrottleInterval` | 5 | |
| `ExitTimeOut` | 25 | 大于核心终止上限（12 s）、系统代理恢复、默认 resolver 删除、[DNS 缓存刷新](system-proxy.md#系统-dns)之和；进行中的配置校验立即结束 |
| `ProcessType` | `Interactive` | |
| `Umask` | 18（022） | |
| `StandardErrorPath` | `/Library/Logs/gpui-box/helper.stderr.log` | |
| `AbandonProcessGroup` | 不设置 | 核心留在 helperd 进程组，helperd 退出时由 launchd 回收；helperd 与核心均不调用 `setsid`/`setpgid` |

## helper.sh

| 子命令 | 步骤 |
|---|---|
| `install <helper> <sing-box> [owner-uid]` | 1. 校验 owner UID（非 0、用户存在，默认 `SUDO_UID`）和 `<sing-box> version`。2. `bootout` 旧任务，等待卸载（≤ 30 s）。3. 建目录：`gpui-box/`、`bin/`、日志目录 0755，`state/` 0700。4. 每个二进制：复制为 `bin/.<name>.new`，root:wheel 0755，删除 `com.apple.quarantine` 并校验已删除，`mv -f` 到目标。5. 写 plist（临时文件 → `plutil -lint` → 改名）。6. `launchctl enable`、`launchctl bootstrap system`。7. `gpui-box-helper ping`。 |
| `uninstall [--purge]` | `bootout` 并等待；`state/` 中仍有 `proxy-journal.json` 时执行 `gpui-box-helper restore`，仍未清除则保留 plist、`bin/` 与 `state/`，以非零退出。之后删除 plist、`bin/`、`/var/run/gpui-box`。`--purge` 另删 `/Library/Application Support/gpui-box` 与 `/Library/Logs/gpui-box`；否则保留 `state/` 与日志。 |
| `restart` | 以 root 执行 `launchctl kickstart -k system/dev.gpuibox.helper`，然后执行已安装的 `gpui-box-helper ping` 等待就绪；服务未加载或就绪失败时以非零退出。 |
| `status` | `launchctl print` 的 state、pid、last exit code、runs；`ping`。 |

- `bootout` 向 helperd 发送 SIGTERM，执行[退出流程](lifecycle.md#helperd-进程)。
- 更新即重新执行 `install`。替换不保留旧二进制，失败不回滚。
- `restart` 不调用 Helper RPC。新进程按[启动流程](lifecycle.md#helperd-进程)运行；核心恢复取决于 [GUI 会话](lifecycle.md#gui-连接app-statesrchelperrs)。

## GUI 侧（`app-state/src/installer/macos.rs`）

- app 包内文件：`Contents/Resources/helper/{gpui-box-helper, sing-box, helper.sh}`；不完整时不提供安装。
- 安装、更新、卸载、重启以 `osascript -e 'do shell script "…" with administrator privileges'` 执行包内 `helper.sh` 对应子命令。
- 可更新判定：`bin/gpui-box-helper`、`bin/sing-box` 与包内文件逐字节比较，缺失视为不同。GUI 不比较 helperd 或核心的版本号。
- GUI 使用包内 sing-box 执行 `sing-box schema`（配置结构解析）和 `sing-box check`（保存配置前校验），见 [configuration.md](configuration.md)。
