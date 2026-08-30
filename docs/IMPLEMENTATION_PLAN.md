# Rodin Bridge 实施路径与验收标准

状态：Approved plan

目标：在不扩大宿主崩溃半径的前提下，交付 ZBrush 2022-2026.x、Windows/macOS 的即插即用 Rodin Bridge。

## 1. 目标仓库结构

实现阶段按以下边界组织：

```text
RodinBridge_Dev/
  Cargo.toml
  crates/
    bridge-domain/          # 配置、任务/队列状态机，不含 IO/网络
    bridge-protocol/        # legacy WebSocket schema 和验证
    bridge-storage/         # SQLite、原子文件、恢复和保留
    bridge-service/         # WebSocket、control API、daemon 生命周期
    rodin-bridge/           # CLI/daemon 可执行入口
  plugin/
    zscript/
      RodinBridge.txt       # ASCII + CRLF，可编辑源码
    resources/
      localization/
      icons/
  protocol-fixtures/
  tests/
    integration/
    crash-recovery/
  packaging/
    windows/
    macos/
  docs/
```

依赖方向必须是：

```text
domain <- protocol
domain <- storage
protocol + storage <- service <- executable
ZScript ----private contract----> executable
```

`bridge-domain` 禁止依赖 ZBrush、HTTP、WebSocket、SQLite 和平台 API，以便完整单元测试状态机。

## 2. 阶段与硬门槛

### Phase 0：冻结兼容协议

当前状态：**Gate P0 已满足开发准入，含两项用户批准的延期验证**。仓库内 fixtures、
契约校验和开发期端口决策已完成；condition 真实消费延期到完整测试，稳定 ZBrush
产品标识延期到当前开发完成后的官方测试。两项延期不阻止后续开发，但在取得证据前
不得声明正式支持或满足发布 Gate。逐项证据见 [PHASE0_EVIDENCE.md](PHASE0_EVIDENCE.md)。

工作：

- 以 [websocket-api.md](websocket-api.md) 为公开线协议事实来源，从其四个时序生成 golden fixtures。
- 用 C4D 实现和旧 ZBrush 测试补充服务端状态语义，不引入网页未调用的公开 handler。
- 固化 `send_model`、`fetch_task`、`fetch_material_config`、`ping_client` 和 task config；`fetch_sim_ready` 明确返回 `default`。
- 固化端口范围、Origin、每连接 Firefox/Safari 兼容分支、`length=0` incoming 行为和 nested file shape。
- 用实际网页确认 ZBrush OBJ condition 可被消费；若只接受文档确认的 GLB，则冻结
  OBJ -> GLB 转换输出 fixture。按 2026-08-25 用户决定，验证延期到完整测试；取得
  证据前保持未验证，但不阻止后续开发。
- 开发阶段按 2026-08-25 用户决策复用 Blender 产品通道：基准端口为 `61863`，按
  当前网页行为扫描 `61863-61872`。稳定 ZBrush 产品标识延期到当前开发完成后的
  官方测试；Blender 通道复用不能描述为正式 ZBrush 端口分配。

Gate P0（开发准入）：

- fixtures 可以独立描述所有首版网页消息，不依赖 C4D Python class。
- `fetch_material_config` fixture 必须包含 `config.model = obj`，并且不包含 SimReady 开关。
- 空 `send_model` 探测、无任务响应、失败响应和 `default` 必须逐字段匹配新增文档。
- condition 的网页可接受格式最终必须有真实网页证据，不能只通过旧插件单元测试
  声明支持。该验证和稳定 ZBrush 产品标识已由用户批准延期，不阻止开发准入，但在
  完整/官方测试前保持未验证。
- 未确认字段明确标记为 optional，不能靠猜测加入 required schema。

### Phase 1：纯 domain/storage 核心

当前状态：**Gate P1 尚未完全满足**。纯 domain/storage 核心、SID ownership tombstone、
确定性故障注入、恢复与 retention 测试、锁定依赖和依赖审计已完成；Windows durable
rename 仍是已知阻塞项，按用户决定延期到后续存储扩展处理。逐项证据见
[PHASE1_EVIDENCE.md](PHASE1_EVIDENCE.md)。本阶段没有实现或验证 Phase 2 的网络服务。

工作：

- Rust workspace、lint、format、deny policy 和锁定依赖。
- task/inbox 状态机和 config normalization。
- SQLite schema、migration、单写者事务。
- Data URL 流式解码、MD5 兼容校验、SHA-256、文件名净化。
- 原子 result publish、FIFO inbox、crash recovery、retention。

Gate P1：

- 单元测试覆盖所有合法转换和非法转换。
- fault injection 覆盖 decode、fsync、rename、DB commit 各阶段。
- 任意失败点都不能破坏上一份已发布结果。
- `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check` 全通过。

### Phase 2：Sidecar 服务

工作：

- 使用成熟 Rust WebSocket 库实现公开服务。
- 实现 Origin、消息/文件/总大小限制和 loopback-only bind。
- 按 connection 保存 browser compatibility 和 liveness，禁止进程级共享浏览器模式。
- 实现 `ping_client` 唤醒；网页负责随后调用 `fetch_task`。
- 实现私有 control API 和 token。
- 实现 CLI ensure/reuse/replace、build ID、health、宿主进程监视。
- 使用系统默认 handler 打开 Rodin。
- 内置跨平台图片预览生成。

Gate P2：

- 浏览器协议黑盒测试全部通过。
- 公开端口无法调用 control API。
- 公开端口没有 `close_server`、clear、cancel 或其他宿主控制 handler。
- 非 allowlist Origin、未知 SID 和路径穿越稳定拒绝。
- daemon kill/restart 后 task、result 和 inbox 顺序保持。
- idle sidecar 不持续占用显著 CPU；日志和 DB 不无限增长。

### Phase 3：最小 ZScript 适配器

当前状态：**Phase 3 代码与自动化验证已完成；已获 Phase 4 开发准入，Gate P3 尚未完全满足。** 最小面板、
官方输出路径分支、sidecar 恢复、稳定导入目录、OBJ/颜色贴图宿主流程及失败不消费语义
已实现并有自动化证据。Windows ZBrush 2026.2.1.1 已确认面板加载、Open Rodin、网页连接、
Status `ready` 及 sidecar 退出/重启生命周期；其余 Windows 故障注入、安装零写入、真实 OBJ
和 macOS/签名实机验证按 2026-08-25 用户决定延期到开发结束并交由其他测试人员执行，
并明确批准这些延期项不阻塞 Phase 4 开发。Gate P3 仍保持未完全满足；取得对应实机证据前，
不得声明相关能力或平台已正式支持，也不得据此关闭发布 Gate。逐项证据见
[PHASE3_EVIDENCE.md](PHASE3_EVIDENCE.md)。本任务未实现 Phase 4。

工作：

- 建立 `RodinBridge.txt`，固定 ASCII、CRLF 和 ZBrush 2022 命令集合。
- 版本/OS/session 检测和官方输出路径分支。
- sidecar ensure、状态读取、错误显示。
- 最小面板：Open Rodin、Status、Import Result、Diagnostics。
- 实现同步 OBJ 导入和颜色贴图应用。

Gate P3：

- 安装目录保持零写入。
- sidecar 不存在、被杀、签名失败、端口占满时 ZBrush 仍稳定并给出可操作错误。
- 实机确认 Windows/macOS 下可执行文件启动、退出和重启。
- OBJ 导入失败不会 ACK 或消费资产。

开发准入决策（2026-08-25）：

- Windows 故障注入、安装目录零写入、真实 OBJ 导入以及 macOS universal2/签名实机验证
  延期到当前开发结束，并交由其他测试人员执行。
- 上述延期项记为 Deferred，不记为 Pass；Gate P3 保持未完全满足，但不阻塞 Phase 4
  的实现工作。
- Phase 4 中依赖真实 OBJ 宿主行为的能力只能标记为实验性或未验证；在补齐 Gate P3
  证据前，不得用 Phase 4 自动化测试替代实机证据，也不得关闭相关发布 Gate。

### Phase 4：完整业务 UI

当前状态：**Phase 4 实现与 Gate P4 自动化验收已完成。** 图片/文本输入、完整业务配置、
current SubTool OBJ condition、控制动作、即时配置同步和不可变 Retry 已实现；逐项证据见
[PHASE4_EVIDENCE.md](PHASE4_EVIDENCE.md)。本阶段没有进入 Phase 5，真实 Rodin 网页端到端、
OBJ condition 网页消费和 Unicode ZScript 实机编码仍按既有 Gate 留待后续验证。

工作：

- 图片/文本输入、最多 8 图、替换/删除/预览。
- OneClick/Manual、代际、mode/effort、拓扑、面数、材质、分辨率。
- image/BBox/voxel/pointCloud 和 current SubTool OBJ export。
- Generate、Retry、Cancel、Clear、Status；Generate 在用户确认后可原子替换
  `pending`/`processing`，但不得替换 `result_ready`/`importing`。
- 面板配置通过 daemon staging observer 即时同步；显式 `sync-config` 仅保留兼容/诊断用途，
  保证网页直送配置正确且普通控件点击不启动高频 CLI。
- 任意面板状态下 `fetch_material_config.config.model` 都显式为 ZBrush 可导入格式，首版固定 `obj`。
- 不声明 SimReady；`fetch_sim_ready` 始终返回 `default`。
- 采用紧凑分组/Note，避免旧版超长同级控件面板。

Gate P4：

- task golden fixture 与 C4D 业务字段一致。
- 文本模式不复用图片；图片模式不接受空图片。
- 非 image condition 导出失败时不创建 task。
- UI 没有后台轮询依赖，任务完成后仍可通过 Status/Import 正确继续。
- Retry 使用不可变输入快照，不读取被部分改写的旧任务。

### Phase 5：端到端网页联调

当前状态：**Phase 5 跨层自动化验收已完成；真实网页与 ZBrush 实机 Gate P5 尚未完全满足。**
host staging、公开 WebSocket、持久化、PBR、SID 幂等/拒绝、网页直送 FIFO、重启恢复和
三类浏览器连接隔离已有自动化证据；真实 Rodin 生成/直送、OBJ condition 消费、ZBrush
阶段退出、精确时点进程 kill 和真实多浏览器并发仍待外部环境验证。逐项证据见
[PHASE5_EVIDENCE.md](PHASE5_EVIDENCE.md)。本阶段没有进入 Phase 6。

场景：

1. 单图生成 OBJ + Shaded。
2. 多图生成。
3. 中文/日文/拉丁扩展字符 prompt 和用户路径。
4. 文本生成。
5. BBox、Voxel、Point Cloud 条件。
6. PBR 文件返回并保留所有通道。
7. 网页无 SID 直接发送一个和连续多个资产。
8. 同一 SID 重发、未知 SID、网页断线重连。
9. ZBrush 在 pending、processing、result_ready、importing 各阶段退出。
10. sidecar 在下载、发布和 DB commit 各阶段被 kill。
11. Firefox/Safari 与 Chrome 同时连接，OneClick fallback 互不串扰。
12. 网页直接发布时确认请求模型为 OBJ，不产生 `usdz` 结果。

Gate P5：

- 网页显示的成功和 Bridge 持久状态一致。
- 任一崩溃点后没有资产覆盖、半文件导入或 inbox 跳项。
- `send_model_return: OK` 只在完整持久化后发送。
- 生成结果和网页直送资产互不覆盖。

### Phase 6：兼容矩阵

最低代表矩阵：

| OS/CPU | ZBrush | 必测 |
| --- | --- | --- |
| Windows 10/11 x64 | 2022 最新补丁 | 安装、启动、OBJ、图片/文本、condition |
| Windows 10/11 x64 | 2023 | smoke + import/export |
| Windows 10/11 x64 | 2024 | smoke + import/export |
| Windows 10/11 x64 | 2025 | smoke + import/export |
| Windows 10/11 x64 | 2026.0.x | legacy path + smoke |
| Windows 10/11 x64 | 2026.1.x | user Asset Directory + read-only install |
| macOS Intel/Rosetta | 最老可运行目标版 | 安装、启动、OBJ、图片/文本 |
| macOS Apple Silicon | 中间代表版 | smoke + import/export |
| macOS Apple Silicon | 2026.1.x | user Asset Directory、签名、公证、完整流程 |

每个 major 的支持声明必须来自实机结果。无法获得某版本测试环境时，发布说明只能写“未验证”，不能写“支持”。

Gate P6：

- 单个 `.zsc` 在矩阵内前向兼容，或已经按证据拆成明确版本包。
- macOS universal2 的两个 architecture 均通过 `lipo`/签名验证和启动测试。
- 插件与 sidecar 都能处理含空格、中文和长用户名的标准安装路径。

### Phase 7：签名、安装与发布

Windows：

- Authenticode 签名 `rodin-bridge.exe` 和安装器。
- 安装器枚举目标 ZBrush，2026.1+ 默认用户目录，旧版在写 Program Files 时明确请求提升。
- 安装/升级前检查 ZBrush 进程，保留用户 config 和未消费结果。

macOS：

- 构建 x86_64 + arm64，合成 universal2。
- 对 sidecar 使用 Developer ID Application + hardened runtime 签名。
- 对 `.pkg` 使用 Developer ID Installer 签名，完成 notarize 和 staple。
- 安装后验证 execute bit、签名链、Gatekeeper 和实际 ZBrush 启动。

通用：

- 发布 SBOM、第三方许可证、SHA-256 checksums。
- 发布包禁止包含源码 runtime、测试缓存、用户路径、token 或历史结果。
- 升级不得删除 active/result_ready/importing 或 inbox 资产。

Gate P7：

- 在干净机器上不安装 Python/PowerShell 依赖即可完成端到端流程。
- 普通用户安装、升级、卸载可重复执行。
- 卸载只删除程序文件；用户数据单独提示并默认保留。

## 3. 测试层级

### 3.1 单元测试

- config normalization 全组合和边界值。
- `config.model` 必填和 SimReady 字段缺失策略。
- 状态机合法/非法转换。
- 文件名、MIME、扩展名、Data URL 和 checksum。
- 模型/纹理选择优先级。
- 路径 token 和版本分支的纯函数。

### 3.2 属性与模糊测试

- WebSocket event JSON parser。
- Data URL header/base64 decoder。
- 文件名净化。
- INI staging parser。
- 状态机命令序列不得违反 terminal/ownership invariant。

### 3.3 集成测试

- 真实 loopback WebSocket handshake。
- CLI -> control API -> DB -> status projection。
- 多连接 fetch 竞争只能租出一次。
- 多浏览器连接的 compatibility/liveness 隔离。
- 并发 send_model 不覆盖。
- 端口冲突扫描和固定端口失败。

### 3.4 Crash tests

测试进程在以下点强制退出并重启：

- Base64 临时文件写一半。
- 全文件校验后、rename 前。
- rename 后、DB commit 前。
- DB commit 后、响应前。
- begin-import 后、ACK 前。

每次恢复都验证 DB、文件目录、task status 和 inbox sequence。

### 3.5 ZScript 静态测试

- 文件严格 ASCII、CRLF。
- 括号和字符串平衡。
- 所有 `RoutineCall` 有定义。
- 所有 UI path 有声明。
- `StrMerge` 参数数和 255 字符限制。
- 没有 `RodinBridgeData/runtime` 写入。
- 没有 `.cmd`、PowerShell、外部 Python 调用。
- 新版 path token 只在版本保护的 routine 中求值。

## 4. 性能与资源验收

- idle sidecar 目标 CPU 接近 0%，禁止 busy polling。
- 大文件解码必须流式落盘，禁止同时保留 JSON content、完整 decoded bytes 和第二份拷贝。
- 单条消息 256 MiB 是兼容上限，不是内存预算；超过平台安全预算必须明确拒绝。
- 预览图有最大像素和内存限制，损坏图片不能导致 daemon 退出。
- 日志默认单文件有限大小并轮转；DB 和已消费资产有 retention policy。
- ZBrush 主线程只执行必要的 UI、export/import，不做网络和 checksum。

## 5. 可观测性

诊断必须提供：

- plugin/sidecar version、build ID、schema version。
- ZBrush version、OS/architecture、session ID 的哈希或非敏感表示。
- public WebSocket 端口、连接数、当前 task 状态、inbox 数量。
- 最近错误 code，不包含 Data URL、token、完整 prompt 或绝对用户文件路径。
- 安装目录可读性、输出目录可写性、sidecar 签名/架构检查结果。

用户可通过 Diagnostics 生成单个去敏文本包；默认不自动上传。

## 6. 首版 Definition of Done

只有同时满足以下条件，才能标记首版完成：

- Phase P0-P7 全部通过并有结果记录。
- Windows 与 macOS 至少各一个旧版和一个最新版 ZBrush 完整端到端通过。
- 支持矩阵中声明“支持”的每个 major 至少通过 smoke；代表版本通过完整流程。
- 安装目录零运行时写入。
- 不依赖用户 Python、PowerShell 脚本或浏览器固定安装路径。
- 未知 SID、重复结果、异常退出和连续网页直送不会覆盖资产。
- sidecar 崩溃不导致 ZBrush 崩溃。
- 所有 ZBrush API 调用均可追溯到 ZScript 主线程用户动作。
- 发布二进制完成签名、公证/校验、SBOM 和许可证审计。
- README、协议、安装、故障排查和升级/卸载文档与最终行为一致。

## 7. 开发中必须实机确认的风险

以下问题不能仅凭文档或 mock 关闭：

1. 同一份 ZBrush 2022 编译 `.zsc` 在 2026.1+ 的加载兼容性。
2. `ShellExecute` 在 macOS 对签名 universal2 可执行文件、空格路径和参数的实际行为。
3. `ZPLUGINDATA_RodinBridge/`、`ZPUBLIC_` 与 sidecar 推导路径逐字一致。
4. ZScript 对 Unicode prompt/path 的实际落盘编码。
5. OBJ、FBX、STL 在各版本 `Tool:Import` 的能力和导入后可验证信号。
6. 当前 SubTool OBJ export 是否出现版本相关选项弹窗，以及如何保存/恢复用户导出设置。
7. Note 图片预览在不同 UI scale 和平台下的显示限制。
8. ZBrush 多实例/多版本同时运行时网页端如何选择目标 Bridge。
9. 网页对 OBJ condition 的真实接受能力；若不接受，OBJ -> GLB 转换的坐标、单位、UV 和 mesh 完整性。

风险未通过实机证据关闭前，相关能力只能处于实验性或隐藏状态。
