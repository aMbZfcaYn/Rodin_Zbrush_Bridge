# Phase 1 验收证据

日期：2026-08-25

范围：`docs/IMPLEMENTATION_PLAN.md` 的 Phase 1 纯 domain/storage 核心和 Gate P1。
本文不声明 Phase 2 sidecar 服务、公开 WebSocket、control API 或 ZBrush 实机能力已完成。

## 1. 实现范围

- Rust workspace 固定 `domain <- protocol`、`domain <- storage`、
  `protocol + storage <- service <- executable` 的依赖方向。workspace lint 禁止 unsafe，
  并拒绝未使用的 `Result` 和 Rust 2018 idiom 问题。
- `bridge-domain` 提供 task/inbox 状态机、legacy 状态映射、租约恢复、导入来源优先级和
  task config normalization，不执行 IO，也没有网络、SQLite 或平台依赖。
- `bridge-storage` 提供 SQLite schema v2、事务化 migration、唯一 active generation、
  session-lifetime task SID tombstone、独立 inbox FIFO、租约/导入恢复、幂等 task result 和
  retention。首次接受 SID 时在创建 task 的同一事务写入 tombstone；clear、task retention 和
  audit retention 均不删除 tombstone。
- asset 文件以 64 KiB 缓冲流式 Base64 解码，校验完整 Data URL 的兼容 MD5，并记录解码后
  SHA-256 和实际大小。文件名、扩展名、MIME、重复名、文件数、单文件和总大小均在发布前校验。
- 发布顺序为完整 staging、file/directory sync、同文件系统原子 rename、父目录 sync、
  SQLite immediate transaction。提交前失败由 RAII 删除 staging/renamed 目录；提交后响应前失败
  保留已登记目录，并允许相同 payload 幂等重试。

## 2. Gate P1 对照

### 2.1 所有合法和非法转换

- `TaskState` 的 8 x 8 转换矩阵逐对断言，terminal state 全部不可再转换。
- `InboxState` 的 4 x 4 转换矩阵逐对断言。
- storage API 另行断言 pending、active、consumed 和 terminal 状态下的非法任务 publish/import/ACK；
  `imported` SID 的网页兼容提交另行验证为幂等确认或 inbox 路由。
- config 测试覆盖默认值、全部文档 enum、bool 字符串、数值上下界、NaN/Infinity 和
  Gen 1.5/2/2.5 的 mode/resolution/effort 规则。

### 2.2 故障注入

确定性注入覆盖：

1. Base64 decode。
2. 单文件 sync。
3. staging 目录 sync。
4. 原子 rename。
5. rename 后 assets 父目录 sync。
6. SQLite commit 前。
7. SQLite commit 后、调用方收到成功前。

task result 和 inbox 的前六个故障点均断言失败 asset 未登记、未留下发布目录，上一份已发布
结果或既有 active/FIFO 的字节与状态不变。commit 后故障另行断言 task 重启可恢复
`result_ready` 且相同 payload 重发幂等，inbox 重启可恢复已提交的 active item。

### 2.3 恢复、FIFO 和 retention

- 重启清理未完成 staging 和 rename 后、DB commit 前留下的 orphan，不删除 DB 引用资产。
- 过期 processing lease 在总期限前回到 pending，到 2000 秒总期限后进入 expired。
- task/inbox 的 importing 在重启后分别回到 result_ready/active，不 ACK、不跳项。
- 无 SID asset 的 active + queued 顺序只由 SQLite sequence 决定；失败导入重试同一 active，
  校验失败的新 asset 不改变 active 或后续 sequence。
- retention 只删除已消费 inbox 和 terminal task；带结果的 imported/failed/skipped task 会同时
  删除数据库记录和对应资产目录，active/result_ready/importing 不在清理条件中。audit log
  依据独立配置期限清理，并保留期限内记录。SID tombstone 独立于上述 retention。
- schema v1 -> v2 migration 会从现存 task 和仍保留的 `task_cleared` audit 记录回填 tombstone。
  已被旧版 retention 同时删除 task/audit 的 SID 没有可恢复事实来源，无法在 migration 中重建；
  Phase 1 尚未发布该 schema，因此该限制不涉及已发布用户数据。
- 启动会校验每个登记文件的实际大小和 SHA-256；目录缺失或内容损坏时 fail closed。
- SQLite 中的资产相对目录和文件名在读取、校验或删除前重新验证；损坏值不能越出会话根目录，
  retention 在修改数据库前 fail closed。

## 3. 依赖与策略

生产依赖均使用精确版本并记录在 `Cargo.lock`：

| 依赖 | 用途 | 许可证 | 跨平台与替代方案 |
| --- | --- | --- | --- |
| `base64 0.23.1` | 流式 Data URL Base64 解码 | MIT/Apache-2.0 | 纯 Rust；不手写正式 Base64 decoder |
| `md-5 0.11.0` | 兼容网页完整 Data URL MD5 | MIT/Apache-2.0 | 纯 Rust；仅作协议兼容，不作安全摘要 |
| `sha2 0.11.0` | 文件和 payload SHA-256 | MIT/Apache-2.0 | 纯 Rust；不手写摘要实现 |
| `rusqlite 0.40.2` | 事务、migration 和恢复 | MIT | 启用 bundled SQLite，构建时编译 SQLite，用户无运行时依赖；异步 SQL 框架会扩大当前阶段范围 |

`deny.toml` 拒绝通配版本、多版本、未知 registry/git、yanked 和未允许许可证，并覆盖
Windows GNU/MSVC 与 macOS x86_64/arm64 target graph。`cargo-deny 0.20.2` 对当前锁文件报告
advisories、bans、licenses、sources 全部通过；`cargo tree --duplicates` 无重复版本。

## 4. 验证记录

环境：Windows 11 x64，`x86_64-pc-windows-gnu`，Rust/Cargo 1.98.0。

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过，0 warning |
| `cargo test --workspace` | 通过，43 个单元测试、0 失败；全部 doc-test 通过 |
| `target/tools/bin/cargo-deny.exe check` | 通过，advisories/bans/licenses/sources 全部通过 |
| `cargo tree --duplicates` | 通过，无重复依赖版本 |
| `git diff --check` | 通过 |

## 5. 未执行验证和后续 Gate

- 未执行真实 loopback WebSocket、Origin、公开/私有端口和 daemon kill/restart 黑盒测试：这些需要
  Phase 2 服务实现，属于 Gate P2/P5，不是 Gate P1 的组成部分。
- 未执行 ZBrush 实机、macOS universal2、签名、公证和安装布局验证：本阶段未修改 ZScript 或
  packaging，相关证据属于 Gate P3/P6/P7。
- Phase 0 延期的网页 OBJ condition 消费和稳定 ZBrush 产品标识仍保持未验证；本阶段没有修改或
  宣称关闭这两项。
- Windows 当前通过同步 sentinel 文件模拟父目录 sync；该行为没有受支持的 durable rename 保证。
  按用户决定，本阶段不新增 Windows API 依赖或 `unsafe` adapter，修复延期到后续存储扩展。

Gate P1 仍受 Windows durable rename 阻塞，不能描述为已完全满足。后续 Gate 的未验证事项也
不能据此描述为已支持。
