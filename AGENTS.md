# Rodin Bridge Repository Instructions

本文件适用于整个仓库。后续子目录中的 `AGENTS.md` 可以增加更具体的规则，但不得静默放宽本文的架构、安全、兼容性或验证要求。

## 1. 工作语言与基本原则

- 默认使用中文与用户沟通；代码标识符、日志字段和代码注释使用简洁的英文。
- 先理解现有设计和改动，再编写代码。不得依赖其他对话的记忆代替仓库内事实。
- 任务应保持边界明确、改动最小且可验证。禁止顺手重构、批量改名或处理无关问题。
- 不得猜测 ZBrush、Rodin 网页协议或平台行为。无法从仓库、官方文档或实机证据确认时，明确标记为未确认。
- 用户已有改动均视为有效工作。不得覆盖、回退、格式化掉或删除不属于当前任务的修改。

## 2. 开始任务前的强制步骤

开始任何实现、修复或重构前，必须：

1. 阅读本文件以及当前目录到仓库根之间适用的全部 `AGENTS.md`。
2. 阅读当前任务直接涉及的规范文档。
3. 检查 `git status` 和相关 diff，识别未提交改动和当前实现状态。
4. 明确本任务的目标、允许范围、验收条件和不在范围内的事项；缺失时先根据用户请求作保守解释并向用户说明。
5. 在首次编辑前向用户说明准备修改的模块、保持的关键约束和计划执行的验证。

如果发现规范之间冲突，不得自行选择更方便的解释。应先指出冲突及其影响；只有在不改变产品、协议或架构决策的情况下才能继续处理其他不受影响部分。

## 3. 规范文档及权威边界

- `docs/websocket-api.md`：Rodin 网页当前可见公开 WebSocket 消息、字段和时序的事实来源。
- `docs/PROTOCOL.md`：ZBrush Bridge 对公开协议的实现约束，以及内部控制协议、状态机、持久化和导入语义。
- `docs/ARCHITECTURE.md`：组件职责、生命周期、安装/运行目录、平台兼容和安全边界。
- `docs/IMPLEMENTATION_PLAN.md`：仓库结构、实施阶段、硬 Gate、测试层级和 Definition of Done。
- `README.md`：项目概览，不得覆盖上述规范。

权威性按主题划分，而不是笼统地以后写的文件覆盖先写的文件。发生以下情况时必须先修改相应规范并记录理由，再修改实现：

- 改变公开 WebSocket 字段、成功响应、事件集合或时序。
- 改变支持的 ZBrush/OS/CPU 范围。
- 改变 ZScript 与 sidecar 的职责边界或内部控制方式。
- 改变任务状态机、SID 所有权、结果覆盖、FIFO、导入 ACK 或恢复语义。
- 改变安装结构、可写目录或用户运行时依赖。
- 新增第二套宿主 UI 或把网络/状态核心移入 ZBrush 进程。

`docs/websocket-api.md` 只能依据实际网页代码、真实联调证据或用户提供的上游协议更新。不得根据参考插件中存在但网页未调用的 handler 扩大公开协议。

## 4. 不可破坏的架构约束

- 主架构固定为跨版本 ZScript 宿主适配器加独立 Rust sidecar。
- ZScript 只负责 ZPlugin UI、宿主导入/导出、简单 staging/status 文件和启动短生命周期 CLI 命令。
- ZScript 禁止监听网络、解析 WebSocket/HTTP/复杂 JSON、处理大块 Base64、维护数据库或执行后台轮询。
- sidecar 负责网络、协议验证、任务/队列状态、SQLite、原子文件操作、恢复、诊断和浏览器唤醒。
- sidecar 禁止调用、注入或模拟 ZBrush API。所有 ZBrush API 调用必须来自用户触发的 ZScript 主线程流程。
- SQLite 是任务和队列的唯一事实来源；daemon 是唯一写者。文本 marker 和状态文件只是投影。
- 安装目录及 `RodinBridgeData/` 必须按只读处理。运行数据只能写入架构文档定义的 ZBrush 官方可写目录。
- 用户不得被要求安装 Python、Node.js、PowerShell 模块、包管理器或其他运行时依赖。
- Windows 发布目标为 x86_64；macOS sidecar 发布目标为签名、公证的 universal2。
- ZScript 必须以 ZBrush 2022 命令集为基线；新版 token 或行为只能出现在明确的运行时版本分支中。
- ZScript 可编辑源码 `plugin/zscript/RodinBridge.txt` 必须保持 ASCII 和 CRLF。非 ASCII UI 文本必须进入外部本地化资源。

目标 Rust workspace 的 crate 边界和依赖方向以 `docs/IMPLEMENTATION_PLAN.md` 为准。尤其是 `bridge-domain` 不得依赖网络、HTTP、WebSocket、SQLite、ZBrush 或平台 API。

## 5. 公开协议硬约束

- 公开 WebSocket 首版只实现网页已确认使用的 `send_model`、`fetch_task`、`fetch_material_config` 和 `ping_client` 流程。
- `fetch_sim_ready` 按规范返回 `default`；不得声明 ZBrush 支持 SimReady。
- `fetch_material_config.config.model` 必须始终显式返回可导入格式，首版基线为 `obj`；不得触发网页的 `usdz` fallback。
- `send_model_return.data = "OK"` 只能在整个资产完成验证并持久化、且重启后可恢复时发送；它不表示 ZBrush 已导入。
- 未知或已终结 SID 必须拒绝，禁止降级为无 SID 网页直送资产。
- 无 SID 资产进入独立 FIFO；不得覆盖 active item 或生成任务结果。
- 浏览器公开端口禁止暴露 `close_server`、clear、cancel、status 或其他宿主控制命令。
- Firefox/Safari 兼容状态、liveness 和 in-flight 状态必须按连接隔离，禁止使用进程级共享布尔值。
- 对外兼容响应必须逐字段匹配 fixture；内部安全增强不得改变网页依赖的成功响应。

任何协议实现必须从 fixture 或契约测试开始，或者在同一改动中补齐相应 fixture/测试。不得只凭参考 C4D/ZBrush 实现推断兼容性。

## 6. 安全与数据完整性

- 公开服务只能绑定 `127.0.0.1`，不得绑定所有网卡。
- WebSocket Upgrade 必须执行 Origin allowlist、协议帧、消息大小和 UTF-8/JSON 校验；配置错误必须 fail closed。
- 使用成熟 WebSocket/HTTP/SQLite 库，不手写正式发布用的 RFC 6455 栈或数据库格式。
- 所有外部文件名、路径、Data URL、MIME、扩展名、文件数、解码后大小和 checksum 都是不可信输入。
- 拒绝路径穿越、绝对路径、路径分隔符、NUL、保留设备名、重复冲突文件名和不支持扩展名。
- 大文件必须流式处理并设置硬上限。不得同时长期保留完整 JSON/Base64、完整 decoded bytes 和额外全量副本。
- 文件发布遵循完整 staging 校验、必要的落盘同步、原子 rename 和数据库事务语义；失败不得破坏上一份有效结果。
- 禁止把 Data URL、session/control token、完整 prompt、用户文件内容或本地绝对路径写入日志和错误响应。
- 不得为了让测试通过而削弱 Origin、大小、路径、checksum、事务或恢复约束。

## 7. 编码与依赖规则

- 遵循仓库现有模块边界和语言惯例，优先使用标准库及已批准依赖。
- 新增或替换生产依赖前，必须说明用途、维护状态、许可证、跨平台影响和替代方案，并获得用户明确批准。
- Rust 默认禁止 `unsafe`。确有必要时必须把范围压到最小，记录安全不变量，并增加针对性测试和架构决策记录。
- 使用结构化 parser/serializer 处理 JSON、INI、URL 和协议数据，不使用脆弱字符串拼接代替已有结构化方案。
- 不得在运行时引入 `.cmd`、PowerShell、shell 或外部 Python 启动链。
- 平台差异必须封装在明确的 adapter 中；domain 和协议语义不得散落条件编译分支。
- 注释只解释非显然的不变量、兼容原因或安全前提，不复述代码。
- 不得手工编辑生成文件、构建产物或依赖锁文件，除非当前任务明确要求；锁文件应由对应工具生成并随依赖变更审查。

参考仓库 `F:/Maxon/c4d_rodin_bridge_v0.2.0` 和 `F:/Maxon/ZbrushPlugins/zb_Rodin` 仅用于读取和比对。不得修改它们，也不得把其宿主架构、平台脚本或未经网页确认的公开 handler 复制进正式实现。

## 8. 测试与证据要求

测试范围必须与风险和改动范围匹配。相关基础设施存在后，Rust 改动至少执行：

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

按改动类型追加以下检查：

- 协议变更：golden fixtures、逐字段契约测试、真实 loopback WebSocket 黑盒测试。
- 存储/状态变更：合法与非法状态转换、fault injection、崩溃恢复和幂等测试。
- 文件处理变更：路径穿越、checksum、Data URL、大小限制、重复文件名和原子发布测试。
- ZScript 变更：ASCII、CRLF、语法/括号、Routine/UI path、禁用运行时链和只读安装目录静态检查。
- 平台/安装变更：Windows 与 macOS 对应构建、签名、架构和安装布局检查。

不得把 mock、源码可编译或静态推断描述成 ZBrush 实机通过。`docs/IMPLEMENTATION_PLAN.md` 列出的兼容风险只能用对应版本、OS 和 CPU 上的可追溯实机记录关闭。

测试失败时优先修复根因。不得删除测试、降低断言、扩大超时、跳过平台或关闭 lint 来制造通过结果，除非用户批准且文档明确记录原因。

若某项检查因当前阶段尚无命令、缺少平台/ZBrush、签名凭据或外部服务而无法运行，必须在交付说明中逐项列出，不能省略或声称通过。

## 9. 文档与决策维护

- 实现行为、公开协议、配置、安装方式或用户流程发生变化时，必须在同一任务中更新对应文档。
- 仅代码内部重构且行为不变时，不制造无意义文档 churn。
- 重大架构变更必须先获得用户批准，并在 `docs/adr/` 添加 ADR，记录背景、决策、替代方案、兼容影响和迁移策略。
- 不得把未验证能力写成“支持”。使用“计划”“实验性”或“未验证”，直到相应 Gate 有证据通过。
- 文档示例、fixture、schema、默认值和实现必须保持一致；发现漂移时应报告并在任务范围内修复事实来源。

## 10. Git、并行对话与变更边界

- 一个对话只负责一个边界明确、可独立验收的任务。
- 并行对话应使用独立 branch/worktree，并避免同时修改同一模块或同一规范文件。
- 开始工作和交付前都要检查工作树；发现新出现的外部改动时，保留并与之协作。
- 禁止执行 destructive reset/checkout、删除用户文件或回退不属于当前任务的改动。
- 未经用户明确要求，不创建 commit、tag、release、PR，不推送远端，也不修改参考仓库。
- 不提交构建缓存、运行数据库、日志、token、用户资产、临时 staging 或本机绝对路径。

## 11. 完成与交付标准

只有在实现、适用测试和必要文档全部完成后，才能称任务完成。最终回复必须简明包含：

- 实际修改的行为和关键文件。
- 执行过的验证命令及结果。
- 未执行的验证及具体原因。
- 尚存风险、未确认假设或后续 Gate。
- 是否涉及协议、架构、兼容矩阵、依赖或用户数据迁移。

不得用“应该可用”“理论上通过”替代验证证据。存在阻断问题时明确说明当前状态，不交付半完成实现为完成品。

## 12. Code Review Rules

审查时优先报告可导致以下后果的问题，并提供精确文件/行号和可复现依据：

1. 资产丢失、覆盖、队列跳项、错误 ACK 或不可恢复状态。
2. 公开端口暴露控制能力、路径穿越、无限资源消耗或敏感信息泄露。
3. WebSocket 兼容破坏、SID 路由错误或成功响应过早。
4. ZBrush 崩溃风险、后台调用宿主 API、安装目录写入或版本不兼容。
5. Windows/macOS 行为分叉、打包/签名缺陷或用户额外运行时依赖。
6. 缺失关键测试、文档与实现漂移，或把未验证能力声明为支持。

纯格式问题交给自动化工具；除非它会造成 ZScript 解析、发布包或跨平台行为错误，否则不应压过正确性发现。
