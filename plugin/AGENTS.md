# ZBrush Plugin Instructions

本文件适用于 `plugin/` 下的 ZScript 和只读发布资源，并补充仓库根目录规则。

- `zscript/RodinBridge.txt` 必须保持严格 ASCII、CRLF，并仅使用 ZBrush 2022 已存在的命令作为共同基线。
- 所有 ZBrush API 调用必须位于用户触发的 ZScript 主线程流程。
- 禁止在 ZScript 中实现网络、复杂 JSON、Base64、checksum、SQLite、后台线程或持续轮询。
- 禁止调用 `.cmd`、PowerShell、shell 或外部 Python 运行时。
- 插件安装目录和 `RodinBridgeData/` 只包含只读代码与资源，禁止设计任何运行时写入。
- 新版 ZBrush path token 必须位于明确的版本保护分支中；未经实机确认不得声明兼容。
- UI 文字默认保持 ASCII；非 ASCII 文本进入 `resources/localization/`。
- 未在真实 ZBrush 中编译和加载时，只能报告静态检查结果，不得声称 `.zsc` 或宿主流程通过。

