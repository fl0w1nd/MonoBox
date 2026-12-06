# Windows：Helper 安装与 SCM 服务

## 标识

| 项 | 值 |
|---|---|
| 显示名 | MonoBox Helper |
| 服务名 | `dev.monobox.helper`，独立进程，LocalSystem |
| 安装目录 | `%ProgramFiles%\monobox\bin\`：`monobox-helper.exe`、`sing-box.exe`，以及随核心提供时的 `libcronet.dll` |
| 状态目录 | `%ProgramData%\monobox\state\`，核心工作目录为其中的 `core\` |
| 日志目录 | `%ProgramData%\monobox\logs\`，含 `install.log`（最近一次安装、升级、卸载或重启的结果） |
| 管道 | `\\.\pipe\monobox-helper` |

`%ProgramFiles%`、`%ProgramData%` 取自 Known Folder API，不读环境变量：提权进程继承用户的环境变量。

## helperd

| 子命令 | 用途 |
|---|---|
| `service --user-sid <sid>` | 由 SCM 启动 |
| `run --user-sid <sid> …` | 前台运行，供测试 |
| `install`、`upgrade`、`uninstall`、`restart` | 安装与服务管理，需要管理员权限 |
| `ctrl-break <pid>` | 向核心发送停止事件（见[核心进程](#核心进程)） |
| `ping` | 等待管道就绪 |

## 服务

- 自动启动；进程崩溃或服务以错误停止（退出码非 0，例如管道无法创建新实例）后重启（3 次，计数 24 h 重置），正常停止不重启。
- 接受 Stop、Shutdown 与 SessionChange（[属主在场](lifecycle.md#属主在场)）。
- 启动：创建状态目录 → 打开[事件记录](lifecycle.md#事件记录) → 启动 supervisor（`Stopped`，开关取自 `helper-settings.json`）→ 读取属主在场 → 创建管道 → 事件记录进入服务中并报告运行。核心在 GUI 连接后发来配置时启动。
- 退出：打断进行中的启动，停止核心，开关不变，关闭事件记录。
- helperd 不写系统代理和系统 DNS；`WatchSystemProxy` 返回 `UNIMPLEMENTED`，系统代理由 GUI 负责（[system-proxy.md](system-proxy.md#windows)）。

## 管道

- DACL 只允许 owner SID、SYSTEM 与 Administrators；拒绝远程客户端。
- 以「第一个实例」创建：同名管道已存在时 helperd 启动失败，防止其他进程抢先占用。
- GUI 连接后校验管道属主为 SYSTEM、Administrators 或当前用户，否则断开。

## 核心进程

- 核心以新进程组启动，并放入一个 `KILL_ON_JOB_CLOSE` 的 Job Object；放入失败即启动失败。helperd 退出（含被强制结束）时系统结束核心。
- 服务位于 session 0，核心的控制台不显示在用户桌面。核心保留控制台，以接收停止事件。
- 停止：helperd 启动 `ctrl-break <pid>` 子进程，由它附着到核心的控制台并发送 `CTRL_BREAK_EVENT`；控制台归属只在子进程中改变。超时后强制结束（[终止进程](lifecycle.md#终止进程)）。

虚拟网卡的驱动、DNS 与进程结束时的资源撤销见 [runtime-config.md](runtime-config.md#windows)。

## 安装

`install --client-pid <pid>`：以 `<pid>` 进程的用户为 owner（提权账户可能是另一个管理员）；暂存二进制，创建数据目录并设置受保护的 DACL（SYSTEM、Administrators 完全控制；`Logs\` 另允许 Users 读取）；停止并删除旧服务（核心随之停止），替换二进制，创建并启动服务，等待管道就绪。更新即重新安装。

`upgrade [--client-pid <pid>]`：服务未安装时，有 PID 则按 `install` 安装，省略则成功退出。已安装时从服务命令行读取 owner，忽略 PID；暂存二进制，按 `install` 设置数据目录；停止服务（核心随之停止），替换二进制，按 `install` 设置服务配置与恢复动作，启动服务并等待管道就绪。

暂存与替换（`install`、`upgrade`）：`monobox-helper.exe`、`sing-box.exe` 取自执行命令的 `monobox-helper.exe` 所在目录，`libcronet.dll` 在该目录中时一并取用；先复制为安装目录中的 `.new` 文件，停止服务后以重命名替换，源目录中没有的 `libcronet.dll` 此时从安装目录删除。停止服务前的失败不影响已安装的 Helper；之后的失败不回滚，不保留旧二进制。

防火墙：`install`、`upgrade` 为安装目录中的 `sing-box.exe` 添加入站放行规则 `MonoBox Core`，限专用与域网络。核心在服务下运行，不在交互会话中，Windows 防火墙不会为它的监听弹出询问，没有规则时局域网连接被丢弃。规则按名称与程序路径匹配，已有时原地更新。规则添加失败只写入结果，不使安装失败。

`uninstall [--purge]`：停止并删除服务，删除防火墙规则与安装目录；规则删除失败不使卸载失败。默认保留状态与日志，`--purge` 一并删除。

`restart`：经 SCM 停止并启动服务，等待管道就绪；不替换二进制，不改配置。核心是否恢复取决于 GUI 会话。

## GUI 侧（`app-state/src/installer/windows.rs`）

- 安装版通常由[安装程序](distribution.md#windows-安装程序)装好 Helper。GUI 在 Helper 未安装且包内文件完整时提供安装，包括 ZIP 版和安装程序未取得桌面用户的情况。
- 安装、更新、卸载、重启以 UAC 提权（`runas`）执行 `monobox.exe` 所在目录 `helper\` 中的 `monobox-helper.exe`，参数 `install --client-pid <GUI pid>` 等。用户取消 UAC 视为取消；失败时报告 `install.log` 的内容。卸载前先恢复 GUI 写入的系统代理（[system-proxy.md](system-proxy.md#windows)）。
- 已安装的 Helper 与核心须与包内的相符，否则 GUI 不打开会话（[lifecycle.md](lifecycle.md#gui-连接)）。
