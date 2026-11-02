# Windows：helperd 安装与 SCM 服务

## 标识

| 项 | 值 |
|---|---|
| 显示名 | GPUI-Box Helper |
| 服务名 | `dev.gpuibox.helper`，`SERVICE_WIN32_OWN_PROCESS`，LocalSystem |
| 二进制 | `%ProgramFiles%\gpui-box\bin\gpui-box-helper.exe`、`…\bin\sing-box.exe` |
| 状态 | `%ProgramData%\gpui-box\state\`（`intent.json`），`state\core\` 为核心工作目录 |
| 日志 | `%ProgramData%\gpui-box\Logs\`：`helper.*.log`（[日志写入](architecture.md#日志)）、`install.log` |
| 管道 | `\\.\pipe\gpui-box-helper` |

`%ProgramFiles%`、`%ProgramData%` 取自 `SHGetKnownFolderPath`，不读环境变量：提权进程继承用户的环境变量。

## helperd 参数

```
gpui-box-helper service --owner-sid <sid>
gpui-box-helper run --owner-sid <sid> [--pipe <name>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
gpui-box-helper install --owner-pid <pid>
gpui-box-helper uninstall [--purge]
gpui-box-helper restart
gpui-box-helper ctrl-break <pid>
gpui-box-helper ping [<pipe>]
gpui-box-helper --version
```

- `service`：由 SCM 启动。只接受 `--owner-sid`，其余取固定路径。
- `run`：前台运行，Ctrl-C 退出；供测试使用。
- `ctrl-break`：向指定核心进程组发送停止事件，见[核心进程](#核心进程)。
- `ping`：对管道调 `GetInfo`，每 200 ms 重试，最多 50 次。
- `install`、`uninstall`、`restart`：需要管理员权限，见[安装](#安装)与[重启](#重启)。

## 服务

| 项 | 值 |
|---|---|
| 映像路径 | `bin\gpui-box-helper.exe service --owner-sid <sid>` |
| 启动类型 | 自动 |
| 恢复 | 失败后 5 s 重启，3 次；计数 24 h 重置。正常停止不重启 |
| 接受的控制 | Stop、Shutdown、SessionChange（[属主在场](lifecycle.md#属主在场)） |
| 状态 | `StartPending`（等待提示 10 s）→ 管道开始监听后 `Running` → 收到 Stop 或 Shutdown 后 `StopPending`（等待提示 20 s）→ `Stopped`；出错时退出码 1 |

启动顺序：

1. 创建 `state\`、`state\core\`。
2. 启动 supervisor，状态为 `Stopped`，`Status.switches` 为意图中的值。核心在第一个会话开始时启动（[会话](lifecycle.md#会话)）。
3. 读取属主在场。
4. 创建管道，报告 `Running`；通过 SessionChange 通道再读取一次属主在场，此后每个 SessionChange 控制重新读取。

退出：打断进行中的启动，停止核心（`core_going_down(Shutdown)`），意图不变。

helperd 在 Windows 上不写系统代理和系统 DNS：钩子为空，`WatchSystemProxy` 返回 `UNIMPLEMENTED`。GUI 不订阅此 RPC：系统代理由 [GUI 的 WinINet 对账](system-proxy.md#windows)提供状态。

## 管道

- DACL `D:P(A;;GA;;;<owner>)(A;;GA;;;SY)(A;;GA;;;BA)`：owner 为安装时登记的用户 SID，另允许 SYSTEM 与 Administrators。
- 以 `FILE_FLAG_FIRST_PIPE_INSTANCE` 创建第一个实例：同名管道已存在时 helperd 启动失败。拒绝远程客户端。
- GUI 连接后校验管道的属主 ∈ {SYSTEM、Administrators、当前用户}，否则断开。

## 核心进程

- `sing-box run` 以 `CREATE_NEW_PROCESS_GROUP` 启动，核心 PID 即进程组 ID；随后放入 helperd 创建的 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），每个核心进程一个。放入失败时结束该进程，启动失败。`sing-box check` 仍以 `CREATE_NO_WINDOW` 启动。
- SCM 服务没有控制台，核心获得的新控制台位于 session 0，不显示在用户桌面；前台 `run` 模式下核心共享 helperd 的控制台。核心不设置 `CREATE_NO_WINDOW`，保留控制台事件接收能力。
- helperd 退出（含被强制结束）时 job 句柄关闭，系统结束核心。
- 停止核心时，helperd 以 `CREATE_NO_WINDOW` 执行 `current_exe()` 的 `ctrl-break <pid>` 子命令；服务中为安装的 `bin\gpui-box-helper.exe`。子进程依次调用 `FreeConsole`、`AttachConsole(pid)`、`SetConsoleCtrlHandler(NULL, TRUE)`、`GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid)`，任一步失败即以非零退出码退出。控制台归属只在子进程中改变。
- helperd 异步等待信号子进程，最多 2 s；超时结束子进程，失败只记日志。supervisor 等待核心退出，超时用 `TerminateProcess`，等待时限与回收规则见[终止进程](lifecycle.md#终止进程)。`ExitInfo.code` 记录核心退出码，`ExitInfo.signal` 为空。

虚拟网卡的驱动来源、DNS、严格路由与进程结束时的网络资源撤销见 [runtime-config.md](runtime-config.md#windows-虚拟网卡)。

## 安装

`install --owner-pid <pid>` 从自身所在目录取 `gpui-box-helper.exe` 与 `sing-box.exe`：

1. 读取 `<pid>` 进程的用户 SID 作为 owner（提权账户可能是另一个管理员）。
2. 校验所在目录中有 `sing-box.exe`。
3. 服务已存在时停止（核心随之停止）并删除，等待 SCM 释放（≤ 30 s）。
4. 每个二进制：复制为 `bin\<name>.exe.new`，改名为目标。源与目标为同一文件时跳过。
5. 创建 `%ProgramData%\gpui-box` 与 `Logs\`，设置受保护的 DACL（不继承父目录）：

| 目录 | DACL |
|---|---|
| `%ProgramData%\gpui-box`（`state\` 继承） | SYSTEM、Administrators 完全控制 |
| `Logs\` | 同上，另 Users 读取 |

6. 创建服务，设置恢复动作，启动。
7. 等待服务进入 `Running`、管道存在（各 ≤ 30 s）。

`uninstall [--purge]`：停止并删除服务，删除 `bin\`，`%ProgramFiles%\gpui-box` 为空时删除。`--purge` 另删 `%ProgramData%\gpui-box`；否则保留状态和日志。

`install`、`uninstall`、`restart` 把结果（成功信息或错误）写入 `Logs\install.log`，覆盖上一次；创建日志目录后尝试设置上述日志目录 DACL；`--purge` 成功后不写。

更新即重新执行 `install`。替换不保留旧二进制，失败不回滚。

## 重启

`restart` 直接访问 SCM，不调用 Helper RPC：打开已安装的服务，停止并等待 `Stopped`，启动并等待 `Running`、管道存在；各等待阶段上限为 30 s。服务不存在或任一步失败时以非零退出。不替换二进制、不改服务配置、不改目录 DACL。

新进程按[服务启动流程](#服务)运行；核心恢复取决于 [GUI 会话](lifecycle.md#gui-连接app-statesrchelperrs)。

## GUI 侧（`app-state/src/installer/windows.rs`）

- 包内文件：`gpui-box.exe` 所在目录的 `helper\{gpui-box-helper.exe, sing-box.exe}`；不完整时不提供安装。
- 安装、更新、卸载、重启以 `ShellExecuteExW`（动词 `runas`，隐藏窗口）执行包内 `gpui-box-helper.exe` 的对应子命令，等待退出。安装参数为 `install --owner-pid <GUI pid>`。用户在 UAC 对话框中取消（`ERROR_CANCELLED`）视为取消；退出码非 0 时以 `install.log` 的内容报告失败。
- 可更新判定与 macOS 相同：`bin\` 中的两个二进制与包内文件逐字节比较。
