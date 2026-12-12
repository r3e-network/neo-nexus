# 在工作台管理 NeoFS 服务

NeoFS Storage 和 Inner Ring（IR）使用各自的原生程序、配置和钱包。仅需查看外部服务时，直接在助手登记本机 Prometheus 端口。工作台不会根据端口查找并终止进程。

## 登记监控

在原生配置里启用本机 Prometheus，例如以下存储节点片段。

```yaml
prometheus:
  enabled: true
  address: 127.0.0.1:9191
```

发送 `添加 NeoFS 监控 storage-a storage 9191`，核对并确认。IR 可使用 `添加 NeoFS 监控 ir-a ir 9090`。工作区最多登记 16 个服务。发送 `NeoFS 状态` 查看实时样本。后台采样和异常事件跟随工作区 RPC 监控开关。健康值 ready 只说明本机服务报告就绪。请另行核实网络成员资格、对象副本和放置状态。

## 准备本机托管目录

主机管理员在工作区数据目录下准备 `neofs/storage-a/`。目录名须与登记名称完全一致。为每个服务使用独立的数据目录、端口和钱包。工作台使用这里作为进程的工作目录，所有相对路径都要以此为基准。

- `service.toml` 只写服务类型、原生程序绝对路径、可信 SHA-256 摘要和自动恢复设置。使用经过核实的安装来源。只允许主机管理员修改程序和托管目录。
- `config.yaml` 是完整的原生配置。参照上游 [Storage 示例](https://github.com/nspcc-dev/neofs-node/blob/v0.59.0/config/example/node.yaml) 或 [IR 示例](https://github.com/nspcc-dev/neofs-node/blob/v0.59.0/config/example/ir.yaml) 按实际网络配置链端点、存储、公告地址和授权。示例不能原样部署。
- 加密 NEP-6 钱包由原生客户端读取。Storage 使用 `node.wallet.path`，IR 使用 `wallet.path`。请保护配置、钱包、日志及备份的文件访问权限。不要在聊天中粘贴密码、密钥、配置文件或完整日志。子进程会移除继承的 `NEOFS_*` 和 `NEONEXUS_*` 环境变量，以免主机环境覆盖已核对的配置。

```toml
service = "storage"
binary = 'D:\NeoFS\neofs-node.exe'
sha256 = "替换为来自可信渠道的完整 64 位十六进制摘要"
auto_restart = false
```

IR 使用 `service = "ir"` 和 `neofs-ir`。Linux 可使用 `binary = "/opt/neofs/neofs-node"`。程序不能直接使用脚本、符号链接或额外的命令行参数。管理器只传入固定的版本、检查或启动参数。

连接外部 FS chain 的 IR 需要设置 `fschain.endpoints` 和 `fschain.validators`。本地共识模式要省略端点列表，核对 `fschain.consensus` 下的网络编号、委员会、数据库，以及钱包中标签为 `consensus` 的加密账户。确认页面会提示是否明确关闭了合约自动部署。部署前请对照所用版本的 [IR 初始化流程](https://github.com/nspcc-dev/neofs-node/blob/v0.59.0/pkg/innerring/innerring.go) 核实其余条件。

### 指标尚未出现时

Storage v0.59.0 在[初始化客户端](https://github.com/nspcc-dev/neofs-node/blob/v0.59.0/cmd/neofs-node/config.go)时需要先连接 FS chain。若「诊断 NeoFS」同时报告指标不可读和链 RPC 连接失败，请先核对 FS chain 的 WebSocket 地址和服务状态。IR 可以在链尚未连接时就报告 epoch 0 和 unknown。此时即使 HTTP 请求成功，仍需等待初始化，检查链连接和成员资格。

## 通过聊天操作

| 指令 | 核对事项 |
|---|---|
| `检查 NeoFS storage-a` | 确认后执行版本检查。存储节点额外执行 `--check --config config.yaml`。IR 只核对清单、钱包结构、指标端点和程序角色，仍需启动验证 |
| `启动 NeoFS storage-a` | 核对程序及配置摘要。启动后查询「NeoFS 状态」，区分进程仍在运行和服务已就绪 |
| `诊断 NeoFS storage-a` | 结合实时指标和最近一次托管日志，定位端口、磁盘、权限、依赖连接和钱包解锁问题。诊断只给出线索，不自动重启 |
| `NeoFS 日志 storage-a 30 error` | 在最近 64 KiB 托管日志内筛选，默认显示 40 行，最多 200 行。敏感信息过滤不保证覆盖第三方输出的所有格式 |
| `重启 NeoFS storage-a` | 先检查新配置。确认后停止旧进程，再启动新配置。新进程仍可能因运行环境问题失败 |
| `停止 NeoFS storage-a` | 停止当前工作台持有的进程或取消待执行的恢复。即使配置损坏也可操作 |
| `移除 NeoFS 监控 storage-a` | 需先停止托管服务。移除登记会保留主机上的钱包、配置、数据和日志 |

## 后台研判和告警

按[运维助手说明](assistant.zh-CN.md#配置本机推理)启用后台研判后，首次发现异常或异常状态变化时会将服务类型、健康状态、当前和历史最高 epoch、是否回退、一致性和对象放置标记交给本机模型。指标读取失败时当前 epoch 为空。研判请求不包含服务名称、端口、钱包、配置或日志。模型只可从固定检查项中选择一至两项。

在工作区「事件记录」查看原始告警和引用其编号的 `agent-assessment`。研判可能滞后，请发送 `诊断 NeoFS storage-a` 核对现状。若停止时出现 `forced` 或非零退出码，工作台会记录警告。重启前请检查日志、存储和其他成员状态。

## 自动恢复边界

只有在清单中显式开启 `auto_restart = true` 且工作区自动恢复策略已启用时，工作台才会为托管进程的异常退出安排重试。延迟和次数取自工作区策略。初次启动就失败时请先检查配置。监控超时、复制异常和正常退出都不会触发盲目重启。恢复前重新核对登记、客户端、配置及钱包，发生变化时终止恢复并记录事件。

托管关系只在当前工作台进程内有效。重开工作台会保留监控登记，需要重新核实服务状态并确认启动。对于 IR，先确认原实例已经退出、同一身份没有在其他主机运行、其余成员能维持网络管理职责。工作台不能代替网络注册、链上授权或完整的跨主机签名租约。

## 本机验证

使用 `cargo test --locked --test web assistant::neofs` 验证确认、启停、诊断、重复账户、策略上限和自动恢复。真实客户端测试还需要将 `NEONEXUS_TEST_NEOFS` 指向存有受信任的 `neofs-node`、`neofs-ir` 和上游示例 `node.yaml` 的目录，Windows 上程序名带 `.exe`。运行 `cargo test --locked --test web assistant::neofs -- --ignored --nocapture`。这些用例使用独立工作区、测试钱包及仅监听回环地址的链端点，检查断链表现。不要提供生产钱包或生产配置。
