# Rodin Bridge for ZBrush

本仓库用于实现 Rodin 网页端与 ZBrush 之间的资产桥接插件。

当前仓库已实现 Phase 2 sidecar、Phase 3 宿主适配器和 Phase 4 完整业务 UI，并完成
Phase 5 跨层自动化验收。真实 Rodin/ZBrush 端到端 Gate P5 和 Phase 3 剩余实机验证尚未
完全满足，因此不能据此声明正式平台支持或通过发布 Gate。Gate P0、Gate P1、Phase 3、
Phase 4 和 Phase 5 当前证据分别记录在
[`PHASE0_EVIDENCE.md`](docs/PHASE0_EVIDENCE.md)、
[`PHASE1_EVIDENCE.md`](docs/PHASE1_EVIDENCE.md)、
[`PHASE3_EVIDENCE.md`](docs/PHASE3_EVIDENCE.md)、
[`PHASE4_EVIDENCE.md`](docs/PHASE4_EVIDENCE.md)、
[`PHASE5_EVIDENCE.md`](docs/PHASE5_EVIDENCE.md)。Phase 6 尚未开始。后续实现必须
遵守根目录 `AGENTS.md` 和以下文档：

- [总体架构](docs/ARCHITECTURE.md)
- [网页 WebSocket 事实协议](docs/websocket-api.md)
- [通信与状态协议](docs/PROTOCOL.md)
- [实施路径与验收标准](docs/IMPLEMENTATION_PLAN.md)

## 已确定的技术路线

- ZBrush 2022 到 2026.x 使用同一套 ZScript 宿主适配层，并发布为标准的 `RodinBridge.zsc + RodinBridgeData/` 插件结构。
- 网络、任务状态、文件校验和收件箱运行在独立的 Rust sidecar 中；用户无需安装 Python、PowerShell 或包管理器。
- Windows 发布 `x86_64` 可执行文件，macOS 发布签名并公证的 `universal2` 可执行文件。
- 插件安装目录只读。所有运行数据写入 ZBrush 官方的插件输出目录。
- 网页协议保持与现有 C4D/Blender 集成兼容，内部增加事务、崩溃恢复、来源校验和导入确认。
- ZBrush 2026 Python SDK 暂不作为主实现，避免维护第二套 UI、宿主生命周期和线程模型。

## 目标支持范围

- ZBrush 2022-2026.x，64 位
- Windows 10/11 x64
- ZBrush 对应版本官方支持的 macOS，Intel 与 Apple Silicon

支持声明以 [实施路径](docs/IMPLEMENTATION_PLAN.md) 中的实机兼容矩阵通过为准，不能仅凭源码兼容推断。
