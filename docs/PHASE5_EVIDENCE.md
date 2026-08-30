# Phase 5 端到端联调证据

状态：**Phase 5 跨层自动化验收已完成；真实网页与 ZBrush 实机 Gate P5 尚未完全满足。**

日期：2026-08-26

本文记录 Phase 5 的真实 loopback、持久化、恢复和当前网页探测证据。自动化测试覆盖
host staging、私有 control API、公开 WebSocket、SQLite、原子资产发布和导入 ACK，但不把
模拟浏览器标识、存储 fault injection 或源码行为描述成真实 Rodin 生成、真实 ZBrush 导入或
真实 Firefox/Safari 实机结果。本阶段没有进入 Phase 6。

## 1. 新增跨层验收

`bridge-service/tests/black_box.rs` 新增两项 Phase 5 验收，并扩展现有浏览器隔离测试：

- `phase_five_host_input_matrix_roundtrips_without_losing_unicode` 从真实 host staging 创建并
  持久化单图、多图、Unicode 文本、BBox、Voxel 和 Point Cloud 任务，经公开 WebSocket
  租赁并返回 OBJ，最后走 `begin-import` / `ack-import` 完成每个任务。
- `phase_five_pbr_sid_and_direct_fifo_survive_restart_without_overwrite` 同时保留生成任务的
  OBJ、MTL、base color、normal、roughness 和 metallic 文件；验证重启后同 SID 相同结果
  幂等为 `OK`、不同结果和未知 SID 为 `Fail`，并验证三个无 SID 资产严格按 A/B/C FIFO
  导入后才轮到生成结果。
- `origin_is_fail_closed_and_browser_compatibility_is_connection_scoped` 现在同时保持 Firefox、
  Safari 和 Chrome 连接，前两者只修改各自返回副本为 OneClick，Chrome 仍得到持久化的
  Manual 配置。

上述测试不新增生产依赖，不增加公开 handler，也不使用测试专用网络或状态入口。

## 2. Phase 5 场景状态

| # | 场景 | 自动化状态 | 实机状态与证据边界 |
| --- | --- | --- | --- |
| 1 | 单图 OBJ + Shaded | Pass | host -> WebSocket -> OBJ result -> ACK 已通过；真实 Rodin 生成和 ZBrush Shaded 导入未执行。 |
| 2 | 多图生成 | Pass | 两个 Unicode 路径图片逐字段到达网页任务；真实 Rodin 多图生成未执行。 |
| 3 | Unicode prompt/用户路径 | Pass | Rust host staging 对中文、日文、组合拉丁字符逐字往返；ZScript 实机落盘编码仍未确认。 |
| 4 | 文本生成 | Pass | 顶层 `prompt` 与 `config.text` 一致、`image=[]`，完整任务结果和 ACK 通过；真实 Rodin 文本生成未执行。 |
| 5 | BBox/Voxel/Point Cloud | Partial | 三类 task 与 OBJ condition 通过真实 loopback；网页实际解析 OBJ condition 尚无证据。 |
| 6 | PBR 全通道 | Pass | 六个 PBR 文件在持久化、重启和稳定导入目录后全部存在；真实网页 PBR 返回未执行。 |
| 7 | 无 SID 单个/连续资产 | Pass | 三项资产经公开 WebSocket、重启和 ACK 后保持 A/B/C FIFO。 |
| 8 | SID 重发/终态兼容/未知 SID/重连 | Pending | active SID 相同 payload 幂等 `OK`；imported SID 相同 payload 幂等 `OK`、不同 payload 转入 inbox；未知 SID 仍为 `Fail` 且不进入 inbox；daemon 重启和 WebSocket 重连后结果不变。 |
| 9 | ZBrush 各任务阶段退出 | Partial | 既有恢复测试覆盖 pending、processing、result_ready、importing 数据语义；真实 ZBrush 进程在四阶段退出未执行。 |
| 10 | sidecar 各发布阶段被 kill | Partial | decode、file fsync、staging fsync、rename、publish fsync、DB commit 和 commit 后响应前 fault injection 全部覆盖，另有真实 daemon 强杀/重启；尚未在每个精确 failpoint 强杀 OS 进程。 |
| 11 | Firefox/Safari + Chrome | Partial | 三种 browser 分类在三个同时存在的连接上通过；真实 Firefox/Safari/Chrome 进程并发未执行。 |
| 12 | 网页直送请求 OBJ | Partial | `fetch_material_config.config.model=obj` 且无 `usdz` 的真实 loopback 响应通过；当前无头网页受浏览器 Local Network Access 拦截，未获得前端实际请求证据。 |

## 3. Gate P5 自动化证据

| Gate P5 条目 | 自动化状态 | 证据 |
| --- | --- | --- |
| 网页成功和 Bridge 持久状态一致 | Pass | `send_model_return: OK` 后停止并重启 daemon，相同生成结果仍幂等，三个 inbox item 仍按 FIFO 可导入。 |
| 崩溃后无覆盖、半文件或跳项 | Pass | 存储 fault tests 验证所有发布故障点；进程测试验证 daemon 强杀/重启后 task result 与 inbox sequence 保留。 |
| `OK` 只在完整持久化后发送 | Pass | 重启后的 DB、文件和幂等重发共同证明响应前已提交；`AfterDatabaseCommit` 测试覆盖提交后响应前崩溃。 |
| 生成结果和网页直送不互相覆盖 | Pass | 三个 inbox item 先按 A/B/C 导入，随后生成 PBR 的六个文件仍完整可导入。 |

以上是 Gate 条目的自动化证据，不等于真实网页与宿主场景全部 Pass。按照仓库规则，Gate P5
只有在第 2 节所有 Partial 项取得相应实机证据后才能标记完全满足。

## 4. 当前真实网页探测

2026-08-26 在 Windows 无头 Microsoft Edge 151 的隔离 profile 中加载当前
`https://hyper3d.ai/workspace/rodin`：

- 页面可以加载；Add On 菜单列出 Blender、Unreal、Unity 和 Maya，没有 ZBrush 产品项。
- 点击 Blender 入口后，匿名隔离会话没有保持到 `61863` 的 WebSocket 连接。
- 从该真实页面 origin 显式探测 `ws://localhost:61863` 和 `ws://127.0.0.1:61863` 时，Edge
  在请求到达 Bridge 前以 `net::ERR_BLOCKED_BY_LOCAL_NETWORK_ACCESS_CHECKS` 拒绝。
- 该结果不能证明正常交互式浏览器在用户授予 Local Network Access 后仍失败，也不能用于
  放宽 Origin、loopback 或其他安全边界。真实联调需要可授予该权限的交互式浏览器和已登录
  Rodin 测试账户。

未触发生成、扣费、登录、上传或用户账户修改；隔离 profile 和临时 daemon 数据已清理。

## 5. 验证结果

2026-08-26 本机执行：

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
pwsh -NoProfile -File protocol-fixtures/validate.ps1
git diff --check
```

- `cargo fmt --check`：Pass。
- `cargo clippy --workspace --all-targets -- -D warnings`：Pass。
- `cargo test --workspace --no-fail-fast`：98 项通过，0 failed，0 ignored，0 filtered out。
- fixture validator：既有 11 个 Phase 0-4 JSON fixture 全部通过；本阶段未修改公开协议或
  fixture，因此没有制造 Phase 5 专用协议 fixture。
- `git diff --check`：Pass。
- 新增 Rust 黑盒源码 ASCII 静态检查：Pass；ZScript 源和 `.zsc` 本阶段均未修改。

## 6. 未执行与剩余 Gate

- 未执行真实 Rodin 单图、多图、文本、condition 和 PBR 生成；当前没有已登录测试账户，也
  没有授权自动化消耗 credits。
- 未执行真实网页已有资产直送；匿名工作区没有可发布测试资产。
- 未执行 ZBrush 四阶段退出和真实 OBJ/贴图导入；本轮环境没有运行中的 ZBrush 实例。
- 未执行真实 Firefox/Safari/Chrome 并发；Windows 环境没有 Safari，且当前未发现 Firefox。
- 未按每个存储 failpoint 强杀生产进程；现有确定性 fault injection 与任意时点进程强杀均
  通过，但二者不能合并描述成精确时点 OS kill。
- OBJ condition 的网页真实消费、ZScript Unicode 编码和当前网页 Local Network Access
  授权后的连接行为仍是 Gate P5 阻断项。

## 7. 变更边界

- 未改变公开 WebSocket 消息、响应字段、SID 路由、ACK、FIFO 或 SimReady 语义。
- 未改变 ZScript/sidecar 职责、安装路径、支持矩阵、依赖或 SQLite schema。
- 未新增生产或测试依赖，未修改参考仓库，未创建提交。
- 未进入 Phase 6，未声明任何新增 ZBrush、OS、CPU 或浏览器正式支持。
