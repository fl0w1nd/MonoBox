# 时序图

开关、hook 与系统设置的时序，macOS。Windows 的差异见 [external-interactions.drawio](external-interactions.drawio)。

## 启动与换配置

```mermaid
sequenceDiagram
  participant G as GUI
  participant S as supervisor
  participant P as 系统代理对账
  participant D as 默认 resolver
  participant C as 核心
  participant X as 系统设置
  Note over G,X: 打开系统代理（Stopped，有会话）
  G->>G: 读取选中配置，写入开关
  G->>S: StartCore(配置，system_proxy 开)
  S-->>G: StartCore 返回
  S->>C: sing-box check（CheckingConfig，记下系统代理请求）
  S->>C: spawn（Starting，invocation_id=g）
  S->>C: GetVersion 轮询
  C-->>S: 版本
  S-->>P: Running(g)
  P->>X: enable：先写 journal，再写代理（settled）
  S-->>D: Running(g)，tun 回答 DNS
  D->>X: 设置默认 resolver
  S-->>G: Status 流
  Note over G,X: 换配置（Running(g)）
  G->>G: 写入选中项，读取选中配置
  G->>S: StartCore(配置)
  S-->>G: StartCore 返回
  S->>C: sing-box check（CheckingConfig，对账不动）
  S->>P: hook Replace(g)：设置保留，g 记为 dead
  S->>D: hook Replace(g)：删除 resolver
  S->>C: 终止旧进程（Replacing），spawn（g+1）
  C-->>S: GetVersion 成功
  S-->>P: Running(g+1)：reconcile 改端口
  S-->>D: Running(g+1)：设置 resolver
```

## 停止

```mermaid
sequenceDiagram
  participant G as GUI
  participant S as supervisor
  participant P as 系统代理对账
  participant D as 默认 resolver
  participant C as 核心
  Note over G,C: 两个开关皆关 · 退出 · 最后一个会话结束
  G->>S: StopCore（或会话结束）
  S->>P: hook Stop(g)：restore
  S->>D: hook Stop(g)：删除 resolver
  S->>C: SIGTERM（Stopping），超时 SIGKILL
  S-->>P: Stopped：journal 存在时 restore
  S-->>G: settle：Stopped；StopCore 此时返回
  Note over G,C: 核心自行退出
  C-->>S: 进程退出
  S->>P: hook Exited(g)：restore
  S->>D: hook Exited(g)：删除 resolver
  S-->>P: Failed：journal 存在时 restore
  S-->>G: Failed，last_error
  G->>G: 两个开关写为关
  Note over G,C: helperd 退出（SIGTERM）
  S->>P: hook Shutdown(g)：restore
  S->>D: hook Shutdown(g)：删除 resolver
  S->>C: SIGTERM
  S->>P: proxy.restore()，删除 socket
```
