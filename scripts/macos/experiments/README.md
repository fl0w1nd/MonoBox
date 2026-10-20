# macOS 真机实验

对应 `docs/research/macos-lifecycle.md` §8。每步输出一行 JSON（同 `selftest`），结果写到 `target/experiments/<名字>-<时间>/`。

| 脚本 | 实验 | 权限 |
|---|---|---|
| `01-proxy-permission.sh` | §8-1 谁能改系统代理；`--roundtrip` 验证"写 off"能否还原、SCPreferences 能否精确还原（§8-8 的前半） | 普通用户；再 `sudo` 跑一次，`sudo … --roundtrip` |
| `02-launchd-pgroup.sh` | §8-5 supervisor 死掉时 launchd 是否清理子进程 | 普通用户（LaunchAgent）；再 `sudo` 跑一次（LaunchDaemon） |
| `03-daemon-btm.sh` | §8-3 带 quarantine 的 ad-hoc 二进制复制到 /Library 后能否由 launchd 运行；§8-4 后台项目开关对运行中守护进程的影响 | `sudo`，中间要手动在系统设置里拨开关 |

辅助：`lib.sh`（JSON 步骤输出）、`scprefs.swift`（SCPreferences 读写，helperd 写代理的原型）、`heartbeat.c`（假 helperd）、`legacy-status.swift`（`SMAppService.statusForLegacyPlist` 查询）。

§8-2（Safari 下载后首次启动）要真实下载的 app 包，§8-6/7（核心、GUI 被强杀）要等 helperd 写出来，这里没有脚本。
