# Rust Workspace Instructions

本文件适用于 `crates/` 下的全部 Rust 代码，并补充仓库根目录规则。

## Crate boundaries

- `bridge-domain` 只包含配置、任务/队列状态机和纯业务规则，不得执行 IO，也不得依赖网络、HTTP、WebSocket、SQLite、ZBrush 或平台 API。
- `bridge-protocol` 负责公开 WebSocket schema、归一化和验证，只能依赖 `bridge-domain`。
- `bridge-storage` 负责 SQLite、文件事务、恢复和保留，只能依赖 `bridge-domain`。
- `bridge-service` 负责 WebSocket、私有 control API 和 daemon 生命周期，依赖 `bridge-protocol` 与 `bridge-storage`。
- `rodin-bridge` 只负责 CLI/daemon 组合、参数入口和进程生命周期，不承载可下沉到其他 crate 的业务规则。
- 禁止通过循环依赖、复制类型或跨 crate 私有路径绕过以上边界。

## Implementation rules

- 所有 crate 保持 `#![forbid(unsafe_code)]`；放宽前必须遵守根规则中的审批、ADR 和测试要求。
- 新协议或状态行为先写测试/fixture，再实现最小代码使其通过。
- 错误必须保留可分类的内部原因，但对外响应和日志必须去敏。
- 平台代码放在明确 adapter 中，并为平台无关决策提供纯函数测试。
- 新增依赖遵守根规则中的事前说明和批准要求。

## Required checks

Rust 改动至少运行：

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

