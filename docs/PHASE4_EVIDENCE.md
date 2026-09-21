# Phase 4 实现与 Gate P4 证据

状态：**Phase 4 实现与 Gate P4 自动化验收已完成；未进入 Phase 5。**

日期：2026-08-25

本文只记录完整业务 UI、host staging、私有控制闭环和 Gate P4 证据。真实 Rodin 网页
端到端、OBJ condition 网页消费、Unicode ZScript 编码和跨版本宿主加载不属于 Gate P4，
仍按 `IMPLEMENTATION_PLAN.md` 的后续 Gate 与延期决策处理。

## 1. 已实现范围

- ZScript 面板提供图片/文本输入、最多 8 图、slot 选择、替换、删除和 sidecar 图片预览。
- 配置覆盖 OneClick/Manual、Gen 1.5/2/2.5、mode/effort、Quad/Raw、面数、PBR/Shaded、
  1K/2K/4K、height/align，以及 image/BBox/voxel/pointCloud condition。
- 非 image condition 先同步导出 current SubTool 到官方 session `host/request/condition.obj`；
  导出文件不存在时在调用 `submit` 前退出。
- `panel.ini`、`prompt.bin`、`images.txt`、`condition.obj` 和 `preview.txt` 只写入官方
  session root。ZScript 不解析 JSON、不处理 Base64、不监听网络，也没有 timer 或后台轮询。
- CLI 在 host request lock 下解析 staging，归一化配置并流式 Base64 编码输入文件；完整
  task 先原子发布到 session staging，再由带 token control API 交给 daemon 持久化。
- 每次面板配置变更只写官方 staging；daemon observer 更新内存配置，重启时也会从有效
  `panel.ini` 恢复。显式 `sync-config` 保留给兼容/诊断调用。host 输入和私有 wire config
  都强制 `model=obj`，不产生 SimReady 字段。
- 文本 staging 不再写尾随 NUL；sidecar 兼容已加载旧脚本的文件末尾 NUL，但拒绝正文嵌入
  NUL。图片预览使用明确的全局选中路径和 daemon 异步缓存，旧标记无效时只允许回退到
  唯一图片。普通配置与预览点击不再启动短生命周期 CLI。
- Cancel/Clear 由 daemon 选择当前可见 task；Clear 不影响网页直送 inbox，且 importing
  task 禁止清理。Status 保留显示最近终结 task，Import 继续使用网页 inbox 优先策略。
- Retry 只读取最近已终结 task 在 SQLite 中的 payload/config/condition，生成新 SID 后
  创建新 task；不会读取可能已被面板部分改写的 `host/request/`。

## 2. Gate P4 逐项证据

| Gate P4 条目 | 状态 | 证据 |
| --- | --- | --- |
| task golden fixture 与 C4D 业务字段一致 | Pass | `protocol-fixtures/v1/cases/task-business-fields.json` 固定 C4D `CollectConfig`/`CollectSubmitInfo` 字段，并保留 ZBrush `model=obj` 差异；fixture validator 与真实 loopback fixture 测试通过。 |
| 文本模式不复用图片；图片模式不接受空图片 | Pass | `host::tests::text_mode_never_reuses_images_and_requires_a_prompt`、`daemon::tests::host_text_task_requires_matching_prompt_fields` 和 `image_task_matches_the_c4d_business_shape_and_limits_images` 覆盖空输入、字段不一致、stale image list 与 8 图上限。 |
| 非 image condition 导出失败时不创建 task | Pass | host 单测拒绝缺失 `condition.obj`；ZScript 静态测试确认 export、失败 guard、`submit` 的严格顺序。 |
| UI 没有后台轮询依赖，任务完成后仍可通过 Status/Import 正确继续 | Pass | ZScript 静态测试禁止 timer，Status 使用持久投影；既有 import control 黑盒覆盖 result ready 后 begin/fail/retry/ACK，状态投影显示最近终结 task。 |
| Retry 使用不可变输入快照，不读取被部分改写的旧任务 | Pass | `phase_four_sync_submit_and_retry_use_the_persisted_snapshot` 在改写 `host/request/images.txt` 后 Retry，真实 loopback fetch 仍逐字段返回原持久 payload，仅 SID 更新。 |

## 3. 验证范围

本阶段适用的自动化包括：

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pwsh -NoProfile -File protocol-fixtures/validate.ps1
git diff --check
```

2026-08-25 本机结果：

- `cargo fmt --check`：Pass。
- `cargo clippy --workspace --all-targets -- -D warnings`：Pass。
- `cargo test --workspace`：Phase 4 及此前已运行的 78 项测试通过；
  `exhausted_production_ports_fail_closed_without_leaking_the_startup_secret` 在测试准备阶段
  无法占用 `127.0.0.1:61863`。该端口由用户运行目录中的既有 `rodin-bridge`（PID 4704）
  监听，未终止用户进程。
- 补充执行跳过上述端口占用单项的 workspace suite：84 项通过，1 项被显式过滤；这只用于
  继续验证被 Cargo 提前中止的套件，不把上述完整命令失败改记为 Pass。
- 本次 ZBrush staging 扩展名与 Windows console 修复后再次执行过滤该端口单项的 workspace
  suite：86 项通过，1 项被显式过滤；新增 PE 检查确认 Windows release/debug 可执行文件使用
  GUI subsystem。
- 本轮 NUL、预览路径和 URL adapter 修复后，完整 workspace 命令仍仅在上述生产端口占用测试
  的准备阶段失败；过滤该单项后 89 项通过，1 项被显式过滤。真实故障 staging 的隔离副本
  成功生成 185713 字节 PNG，并创建带 SID 的 `pending` task，详情为等待 Rodin 网页连接。
- `phase_four_staging_observer_syncs_config_and_preview_without_cli` 通过真实 loopback 验证：只改写
  `panel.ini`/`preview.txt` 即可更新网页配置并生成 PNG，不启动高频 CLI；ZScript 静态测试同时
  确认源码中不再从普通控件调用 `sync-config` 或 `preview` 命令。
- PowerShell 7 执行 `protocol-fixtures/validate.ps1`：11 个 Phase 0-4 fixture 全部通过。
- `git diff --check`：Pass，仅输出工作区既有 Git 行尾转换提示。

ZScript 专项静态测试还检查 ASCII、CRLF、括号/字符串、Routine/UI path、`StrMerge`
上限、2022 命令白名单、官方 staging 路径、8 图限制、condition export guard、Retry 边界、
OBJ ACK guard、文本 staging 不写终止 NUL、清空图片时失效预览，以及禁止 `.cmd`、PowerShell、
Python、timer 和安装目录 runtime 写入。host 单测覆盖旧 ZScript 尾随 NUL 兼容、嵌入 NUL
拒绝和单图预览回退。

## 4. 未执行与后续 Gate

- Windows 11 / ZBrush 2026.2.1 已完成 Phase 4 `RodinBridge.txt` 的编译、`.zsc` 替换和
  面板加载。逐步实测先排除了父目录跳转，随后确认规范化目录中的 `.list` 与 `.path`
  文件仍无法由 `MemSaveToFile` 创建，而 `.ini`、`.bin` 和旧版使用的 `.txt` 可写。本阶段
  已将图片列表和预览请求改为 `images.txt` / `preview.txt`，并将 Windows 可执行文件改为
  GUI subsystem，且对 sidecar 可执行路径独立加引号。Windows 浏览器 adapter 额外通过
  `CREATE_NO_WINDOW` 调用系统 URL handler，覆盖默认浏览器包装器可能产生的控制台闪烁。
  本轮实机故障文件进一步确认 `panel.ini`/`images.txt` 的尾随 NUL 导致提交解析失败，且
  `preview.txt` 被错误写成变量名 `previewInput` 而非图片路径；实现与回归测试已针对根因修复。
  release sidecar 已在保持 ZBrush PID 48480 存活的情况下正常关闭旧 daemon、替换并恢复为
  PID 38828；安装文件与 release SHA-256 一致，当前会话也生成了 185713 字节有效 PNG。
  新 `RodinBridge.txt` 尚需在 ZBrush GUI 中编译/加载为 `.zsc`，控制台闪烁和真实 Generate
  网页唤醒仍需用户复测，因此宿主项当前继续记录为 Retest，不能标记为 Pass。
- 随后的启动实测确认：Windows ZBrush 2026.2.1 会把首字符为双引号的 sidecar 完整命令直接
  判为 unavailable，且不会创建进程或错误投影。Windows 启动分支已恢复此前实机可执行的
  未加首引号形式。此处当时未验证的 macOS 分支，后来已由 M4 / ZBrush 2026.1.2 分层探针
  收敛为 bundle identifier adapter；后续证据见本节末尾及 `docs/PHASE3_EVIDENCE.md`。
- 当前保留的 session `4408` 进一步确认 Generate 未创建 SID 的直接原因：ZScript 面板已有
  一张图片，但 staging 仍为 `text_to=1` 且 prompt 为空。启动时 `RBSetInputMode,1` 的 Routine
  输入在 ZBrush 2026.2.1 中发生了歧义取值；Phase 4 UI setter 已按 Maxon 官方建议显式使用
  `#variable`。同时 daemon 不再在网页连接/心跳刷新时删除 CLI `error.txt`，确保失败原因可由
  Status 读取。成功提交后的现有逻辑仍先 ping 在线网页；无有效连接时才使用系统 URL handler
  打开 Rodin。
- 未执行 Phase 5 的真实 Rodin 网页生成、网页直送、断线重连或多浏览器场景。
- OBJ condition 的真实网页消费仍是已批准延期项；当前只实现并验证“导出失败不提交”和
  OBJ task payload，不能声明网页已接受该 condition。
- `prompt.bin` 已验证 UTF-8、UTF-8 BOM 和 UTF-16 BOM；ZScript 对 Unicode/平台 legacy
  code page 的真实落盘行为仍需按风险清单实机确认，不能由 Rust 单测关闭。
- session `4355` 的多图实测暴露了 ZScript 名称不区分大小写：变量 `rbSelectedImage` 与
  例程 `RBSelectedImage` 冲突，导致添加多图时例程无法解析。例程已改为无冲突名称，静态
  测试现在检查变量/例程的大小写无关交集。同期文本实测未产生新的文本 SID；检查发现空
  prompt staging 被写成单个 NUL，且 sidecar 把公开任务顶层 `prompt` 固定为空。修正版不再
  写 prompt 终止 NUL，并保证顶层 `prompt` 与 `config.text` 一致；fixture、host 单测和真实
  loopback fetch 测试覆盖该链路。新的 `.zsc` 与 sidecar 尚待实机重新部署复测，当前保持 Retest。
- macOS universal2、Developer ID、公证及 ZBrush 2022-2026.x 兼容矩阵未在本阶段关闭。
  后续 M4 / ZBrush 2026.1.2 探针已确认 bundle identifier 启动 adapter，但签名 RC、完整
  ensure/status/shutdown/restart、干净账户及多版本 Launch Services 选择仍待验证，不能据此
  声明 macOS Gate 已通过。

## 5. 变更边界

- 未改变公开 WebSocket 事件、成功响应、SID 路由、ACK、FIFO 或 SimReady 语义。
- 内部 control contract 增加 `sync_config`、`submit_snapshot` 和 `retry_current`，并把
  cancel/clear 固定为当前 task 操作；这些命令仍只存在于带 token 的私有端口。
- 未改变主架构、公开端口、支持矩阵、安装结构或用户数据迁移语义。
- 未新增第三方包；`bridge-service` 直接复用 workspace 已锁定的 `base64`、`md-5` 和
  本地 `bridge-domain`。
- SQLite schema 保持版本 3；task payload 的既有不可变持久化用于 Retry。

## 6. 2026-09-02 面数范围修订

- `Raw` 按三角面处理；面数下限统一为 1000，上限按 Gen 1.5/2/2.5 与 `Raw`/`Quad`
  组合执行协议矩阵。
- ZScript 使用 ZBrush 2022 基线命令 `ISetMin`/`ISetMax` 动态调整同一个面数滑块；切换到
  更小范围时先 clamp 当前值，再更新 host staging。
- `bridge-domain` 对手工改写或旧 staging 独立执行同一范围归一化。公开 task config 不新增
  代际字段；快照复核通过 `mode` 与仅 Gen 2.5 存在的 `brilliant_mode` 恢复代际语义。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和
  `cargo test --workspace` 均通过；workspace 共 107 项测试通过。真实 loopback observer
  确认 Gen 2 Quad 的 1000000 边界未被旧上限截断，且 Gen 2 不输出 `brilliant_mode`。
- `pwsh -NoProfile -File protocol-fixtures/validate.ps1` 通过，11 个 JSON fixture 有效且六种
  面数范围逐项匹配契约。
- 本次未在真实 ZBrush 中编译或加载修改后的 ZScript；六种组合的可视范围、切换夹紧和
  staging 值仍需实机复测，不能由静态测试替代。

## 7. 2026-09-04 Gen 2.5 XHigh 高面数选项

- Gen 2.5 `gen-2.5-extreme-high` 的 `Raw` 三角面数连续可调范围扩展为
  `1000..2000000`。
- ZScript 增加独立的 `10M Triangles` 开关；仅在 OneClick、Gen 2.5、XHigh、Raw
  组合下显示。开启时通过既有 `quality=10000000` 提交固定预设，并禁用连续面数滑块。
- `bridge-domain` 仅接受该组合下精确的 10000000；中间值、超出值和其他组合的
  10000000 按对应连续上限归一化。
- 本次未改变公开字段、任务状态机、安装结构、依赖或用户数据迁移语义；契约新增了
  10M task fixture，并更新了质量范围说明。
- 已通过针对性的 domain、host wire roundtrip 和 ZScript static 测试；真实 ZBrush
  编译/加载及 Rodin 网页端到端生成仍需实机复测，不能由这些测试替代。
- 2026-09-07 实机反馈显示该 switch 可见但处于禁用态。ZScript 刷新流程现已在不适用
  组合中显式禁用并隐藏，在适用组合中先 `IEnable` 再 `IShow`，且初始化末尾显式启用，
  避免 ZPlugin switch 状态被其他插件加载过程保留为禁用。修正后的 `.zsc` 仍待重新编译
  和实机验证。
