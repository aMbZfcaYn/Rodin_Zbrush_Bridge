# Rodin Bridge 通信与状态协议

状态：Draft for implementation

公开线协议基线：[websocket-api.md](websocket-api.md)

内部 schema：`rodin.zbrush.bridge/v1`

`websocket-api.md` 是当前网页实际行为的事实来源，本文定义它在 ZBrush 中的实现约束，以及 ZScript 与 sidecar 的内部边界、状态机和文件发布语义。若两份文档在公开消息字段或时序上冲突，必须先按 `websocket-api.md` 修正本文，禁止由实现自行选择。内部安全和事务增强不能改变网页已依赖的响应结构。

## 1. 规范用语

- MUST/必须：兼容性或正确性要求。
- MUST NOT/禁止：实现不得出现。
- SHOULD/应当：除非有记录充分的例外，否则必须执行。
- MAY/可以：兼容扩展。

## 2. 公开 WebSocket 边界

### 2.1 连接

- 服务只监听 `127.0.0.1`。
- 开发阶段按 2026-08-25 用户决策临时复用 Blender 产品通道，默认基准端口为
  `61863`，发现窗口按当前网页行为固定为 `61863-61872`。`61873` 是当前 Unity
  基准端口，不属于该窗口。固定端口可由用户配置，但要被当前 Blender 通道自动发现，
  必须位于上述窗口内。稳定 ZBrush 产品标识按用户决定延期到当前开发完成后的官方
  测试；此临时决策不构成正式 ZBrush 产品标识或端口分配。
- 路径可以是 `/` 或 `/ws?id=<browser-session-id>`。
- 客户端业务消息必须是 UTF-8 JSON object 文本帧。
- 支持标准 fragment、Ping/Pong 和 Close；拒绝二进制业务消息。
- 默认消息上限为 256 MiB，配置只能在编译期硬上限范围内调整。
- HTTP Upgrade 必须校验 `Origin`。生产 allowlist 首版只包含
  `https://hyper3d.ai`；其他 Origin 和无 Origin 只允许由明确的本地开发配置开启。

### 2.2 兼容响应原则

现有网页依赖 `request_type` / `request_type_return` 配对，没有统一 request ID。实现必须：

- 保持现有成功响应的 `type` 和关键字段。
- v1 不得要求、生成或依赖通用 `request_id`。
- 对单连接同一种请求最多保留一个 in-flight handler；服务端按接收顺序处理，避免同类型响应错配。
- 未知类型返回 `{"type":"default","data":<original>}`。
- 非法 JSON 返回 `invalid_json`；已识别请求的业务处理异常返回 `request_failed`。两者不得改变既有成功响应。

错误结构：

```json
{
  "type": "error",
  "error": {
    "code": "invalid_json | request_failed",
    "message": "Human-readable summary",
    "request_type": "optional-original-type"
  },
  "sid": "optional-task-sid"
}
```

错误详情禁止包含本地绝对路径、token 或堆栈。

## 3. 公开事件

### 3.1 事件总表

| 方向 | 请求 type | 响应 type | v1 结论 |
| --- | --- | --- | --- |
| 网页 -> Bridge | `send_model` | `send_model_return` | 必须实现 |
| 网页 -> Bridge | `fetch_task` | `fetch_task_return` | 必须实现 |
| 网页 -> Bridge | `fetch_material_config` | `fetch_material_config_return` | 必须实现 |
| 网页 -> Bridge | `fetch_sim_ready` | `default` | 明确不支持 |
| Bridge -> 网页 | `ping_client` | `ping_client_return` | 必须实现 |

`hello_client`、`rodin_auth`、`web_connect`、`fail_task`、`query_task_status`、`fetch_task_result`、`skip_task`、`clear_task` 和 `any_client_connected` 是部分参考服务端或其宿主内客户端的能力，不属于新增文档确认的当前网页契约。v1 不得因为参考代码中存在 handler 就把它们加入公开兼容面。

### 3.2 `send_model` 端口探测

旧网页在 WebSocket open 后发送不带 `files` 的 `send_model`：

```json
{
  "type": "send_model",
  "data": {"browser": "Chrome"}
}
```

为保持兼容，Bridge 必须返回：

```json
{"type":"send_model_return","sid":null,"data":"Fail"}
```

这里的 `Fail` 只表示没有资产文件，连接本身已经探测成功。不能把此消息写入失败任务或错误日志。

该探测同时完成连接登记和浏览器分类。`Firefox`/`Safari` 的兼容状态必须保存在当前 WebSocket connection 上，禁止使用会被另一个浏览器连接覆盖的进程级全局 bool。

### 3.3 `send_model` 提交资产

请求：

```json
{
  "type": "send_model",
  "data": {
    "sid": "optional-task-sid",
    "files": [
      {
        "filename": "RodinResult.obj",
        "format": "obj",
        "length": 0,
        "md5": "md5-of-complete-data-url",
        "content": "data:model/obj;base64,..."
      }
    ],
    "location": [0, 0, 0]
  }
}
```

SID 兼容读取顺序：`data.sid`，其次顶层 `sid`。

`data.location` 必须接受并随资产记录，但 ZBrush v1 不应用位移。字段缺失时按 `[0, 0, 0]` 处理。

路由规则必须严格如下：

| SID | 行为 |
| --- | --- |
| 存在且匹配 active task | 原子发布为该任务结果 |
| 缺失或空 | 放入独立的网页直送 FIFO |
| 存在但未知/已终结 | 拒绝；禁止降级成网页直送资产 |

成功响应：

```json
{"type":"send_model_return","sid":"optional-task-sid","data":"OK"}
```

`OK` 的精确定义是：所有文件已通过校验并持久化，任务结果或 inbox item 已可以在 Bridge 重启后恢复。它不表示 ZBrush 已导入。

`files` 缺失、为 null 或为空时必须逐字段返回探测兼容结构，不在 v1 的 `send_model_return` 中增加自定义 `error` object：

```json
{
  "type": "send_model_return",
  "sid": null,
  "data": "Fail"
}
```

非空 asset 在内容校验中失败时仍返回 `send_model_return` + `data: "Fail"`；`sid` 回显请求中的 SID，无 SID 时为 null。详细失败原因写入任务状态和去敏日志。若请求携带的是一个仍 active 的 SID，任务可以转为 failed；未知 SID 只能拒绝，不能创建记录。为兼容网页在生成完成后继续复用旧 SID 的行为，`imported` SID 另有受限处理：与已保存生成结果相同的 payload 按幂等重试返回 `OK`，不同 payload 作为无 SID 网页资产原子写入 inbox，并在同一事务中记录去敏审计事件；其他终态仍拒绝。

### 3.4 `fetch_task`

请求：

```json
{"type":"fetch_task"}
```

无任务：

```json
{"type":"fetch_task_return","task":null}
```

有任务：

```json
{
  "type": "fetch_task_return",
  "sid": "task-sid",
  "task": {
    "type": "image",
    "id": "task-sid",
    "prompt": "",
    "config": {},
    "image": [],
    "condition": {}
  }
}
```

语义：

- 请求中的 SID 不参与选取任务。
- 返回最早一个 `pending` 任务，并在同一事务中转为 `processing`/leased。
- 同一任务不得同时租给两个网页连接。
- 无任务时必须只返回 `{"type":"fetch_task_return","task":null}`，不附加 `sid: null`。
- 连接断开不立即失败任务。`processing` 租约到期且任务总期限尚未到达时回到
  `pending`，允许其他连接重新租赁；任务从创建起达到默认 2000 秒总期限后进入
  `expired`。租约恢复和总期限判断必须在同一写事务中完成。
- 对通过当前连接探测为 Firefox/Safari 的客户端，必须在返回副本中把 `task.config.type` 设为 `OneClick`；禁止修改持久任务，也禁止影响其他连接。

### 3.5 `fetch_material_config`

响应：

```json
{
  "type": "fetch_material_config_return",
  "config": {
    "type": "OneClick",
    "material": {"type": ["Shaded"], "resolution": "2K"},
    "height": 100,
    "align": "Bottom",
    "voxel_condition_cfg": "Strict",
    "voxel_condition_weight": 1,
    "pcd_condition_uncertainty": 0,
    "polygons": "Raw",
    "quality": 18000,
    "textTo": false,
    "bypass": true,
    "text": "",
    "mode": "Brilliant",
    "model": "obj"
  },
  "condition_type": "image"
}
```

该接口必须返回面板最新配置，即使用户尚未 Generate。sidecar 启动后、首次面板同步前也必须有完整默认值。

`config.model` 必须显式返回 `obj`（或经过实机能力 Gate 的 `fbx`/`stl`）。网页在字段缺失时会回退到 `usdz`，ZBrush v1 无法导入，因此缺失 `model` 是阻断性协议错误。v1 不返回 `simReadyOn` 或 `simAttributes`，避免网页进入 ZBrush 不支持的 SimReady 交互。

### 3.6 `fetch_sim_ready`

```json
{
  "type": "fetch_sim_ready",
  "attributes": {}
}
```

SimReady 是 Omniverse 专属扩展，不是 Blender/C4D/ZBrush 通用契约，而且网页存在 `attributes` 与 `data` 两种不一致请求结构。ZBrush v1 不声明 `simReadyOn`，收到任一种 `fetch_sim_ready` 时按未知事件返回，`data` 必须是原始请求 object：

```json
{
  "type": "default",
  "data": {
    "type": "fetch_sim_ready",
    "attributes": {}
  }
}
```

不得伪造 `fetch_sim_ready_return`，否则网页会误认为 ZBrush 已确认 SimReady 参数。

### 3.7 `ping_client`

端口探测把连接登记为 candidate。提交任务时，Bridge 对最近活动的 candidate 发送：

```json
{"type":"ping_client"}
```

只有收到以下严格响应，连接才保持 live：

```json
{"type":"ping_client_return","status":"ok"}
```

只有在可配置的短超时内（默认 500 ms）收到严格 `status: "ok"`，该连接才转为 live，并允许本次提交跳过“打开 Rodin 网页”。发送失败或超时必须移除该连接并使用系统默认 URL handler 打开 Rodin。网页通常会在约 100 ms 后自行发送 `fetch_task`；Bridge 不得把 100 ms 当作协议 SLA，也不得在 `ping_client_return` handler 中代替网页调用 `fetch_task`。

### 3.8 非网页公开能力

- `close_server` 禁止出现在公开 WebSocket handler 中，只能由带 token 的私有 control API 执行。
- `query_sid_dead` 只在确认网页代码实际调用后才允许加入；sidecar 内部可以跟踪断开 session，但这不是 v1 公开承诺。
- CLI 的 cancel/clear/status/result 等命令全部走私有 control API，不复用公开 WebSocket 事件。

## 4. Task payload

### 4.1 顶层

```json
{
  "type": "image | bbox | voxel | pointCloud",
  "id": "same-as-sid",
  "prompt": "string",
  "config": {},
  "image": [],
  "condition": {}
}
```

规则：

- 图片模式要求 1-8 张现有图片。
- 文本模式要求非空 prompt，`image` 必须为空；顶层 `prompt` 和 `config.text` 必须携带
  同一份 trim 后文本，不得把其中任一字段固定为空字符串。
- 非 image condition 要求当前 SubTool 成功导出。ZBrush host adapter 的源格式是 OBJ；
  当前网页任务代码确认会把非空 `condition` 交给 3D 控制组件，但尚无 OBJ 成功解析的
  可追溯证据。按 2026-08-25 用户决定，该验证延期到完整测试；开发期间 OBJ 只能作为
  未验证候选格式，不得声明网页已接受。完整测试必须先验证 OBJ；若网页只接受 GLB，
  sidecar 必须在正式支持该流程前完成确定性 OBJ -> GLB 转换并冻结转换 fixture。
- `id` 必须和外层 `sid` 一致。

### 4.2 Config 归一化

| 字段 | 允许值/范围 | 默认 |
| --- | --- | --- |
| `type` | `OneClick`, `Manual` | `OneClick` |
| `material.type` | 单项 `PBR` 或 `Shaded` | `Shaded` |
| `material.resolution` | `1K`, `2K`, `4K` | `2K` |
| `height` | `0..1000000` | `100` |
| `align` | `Bottom`, `Center` | `Bottom` |
| `voxel_condition_cfg` | `Strict`, `Rough` | `Strict` |
| `voxel_condition_weight` | `0..1` | `1` |
| `pcd_condition_uncertainty` | `0..0.05` | `0` |
| `polygons` | `Quad`, `Raw` | `Raw` |
| `quality` | 按模型代际和拓扑，见下表 | `18000` |
| `textTo` | boolean | `false` |
| `bypass` | boolean | `true` |
| `text` | string | empty |
| `mode` | `Fast`, `Default`, `Detail`, `Smooth`, `Brilliant` | version-dependent |
| `brilliant_mode` | Gen 2.5 effort enum | `gen-2.5-medium` |
| `model` | baseline `obj`; capability-gated `fbx`, `stl` | `obj` |

版本约束：

- `Raw` 对应三角面；`quality` 范围如下，数值超界时 clamp 到对应最近边界：

  | 模型代际 | `Raw` | `Quad` |
  | --- | ---: | ---: |
  | Gen 1.5 | `1000..200000` | `1000..100000` |
  | Gen 2 | `1000..1000000` | `1000..1000000` |
  | Gen 2.5 | `1000..1000000` | `1000..200000` |

  Gen 2.5 `gen-2.5-extreme-high` + `Raw` 覆盖上述基线：连续可调范围为
  `1000..2000000`，并允许固定预设 `10000000`。固定预设继续使用既有 `quality`
  字段，不新增 wire 字段。只有精确的 `10000000` 保留；`2000001..9999999`、大于
  `10000000` 的值以及其他 generation/effort/topology 中的 `10000000` 均按各自连续
  上限 clamp。

- Gen 1.5 Fast 强制 1K；其他 Gen 1.5 mode 不允许 1K 时按既定规则提升。
- Gen 2 使用 Brilliant，1K 提升到 2K。
- Gen 2.5 强制 Brilliant、4K，并输出 `brilliant_mode`。
- `model` 必须始终存在；不能依赖网页的 `usdz` fallback。
- 字符串 `"false"` 必须解析为 false，不能使用语言默认 truthiness。
- 未知 enum 使用稳定默认值；数值超界 clamp；NaN/Infinity 拒绝或回退默认。

### 4.3 File payload

兼容结构：

```json
{
  "filename": "optional.ext",
  "format": "ext",
  "length": 123,
  "md5": "hex",
  "content": "data:<mime>;base64,..."
}
```

验证顺序：

1. 检查文件数、JSON 字符串长度和 Data URL 头。
2. 规范化 `format` 为小写无点扩展名。
3. 净化 `filename`，只保留 basename；检测到路径语义时直接拒绝。
4. 以流式方式解码到 staging 文件，同时统计解码后大小和 SHA-256。
5. 若 `md5` 存在，校验完整 Data URL 的 MD5 兼容值。
6. 不信任 incoming `length`；当前网页发送结果时可能固定为 `0`，以实际解码长度为准。Bridge 发给网页的 input image/condition payload 则应填写完整 Data URL 的实际字符长度，以保持 C4D 参考行为。
7. 至少存在一个 ZBrush 可导入模型后，才允许发布整个 asset。

一个文件失败必须拒绝整个 asset，不能发布部分结果。

## 5. 内部 host/sidecar 协议

### 5.1 设计原则

- ZScript 不解析 JSON。
- 安装目录只读。
- 一次只允许一个 active generation task，但网页直送队列可以积压。用户确认的新提交
  可以在同一数据库事务中把现有 `pending`/`processing` task 转为 `skipped` 并创建新的
  `pending` task；`result_ready`/`importing` 不可被替换。
- staging 文件由 ZScript 完整写入后，才调用 sidecar CLI 快照。
- daemon 是状态唯一写者；CLI 不直接更改数据库。

### 5.2 CLI 命令

命令行形式：

```text
2026.1+:
rodin-bridge --host-version <version> --session <ZBrushInfo-7> <command>

2026.0.1 and earlier:
rodin-bridge --root <absolute-session-root> --host-version <version> <command>
```

2026.1+ 的 sidecar 必须根据 host version 选择此分支。Windows 可执行文件必须位于标准
`<Asset Directory>/ZStartup/ZPlugs64/RodinBridgeData/bin/`；macOS 可执行文件必须位于该
`bin/` 下的 `RodinBridgeSidecar.app/Contents/MacOS/`。sidecar 校验对应平台的完整固定父级
布局后，再以 Asset Directory 和经过单路径组件校验的 `ZBrushInfo-7` 推导
`<Asset Directory>/PluginData/RodinBridge/sessions/<session>/`。该物理路径必须与
`ZPLUGINDATA_RodinBridge/sessions/<session>/` 逐字对应。这样可以避免 ZScript
`StrMerge` 的 255 字符上限截断包含两条绝对路径的命令。

macOS ZScript 通过经 M4 / ZBrush 2026.1.2 实机验证的 Launch Services adapter
`open -n -b com.rodin.zbrush.bridge.sidecar --args` 传递上述 CLI 参数。bundle identifier
只负责定位已登记的只读安装副本，不改变 session、root 或控制协议语义。安装流程必须确保
Launch Services 解析到当前安装的 bundle；不得在运行时回退到不受信任路径或扫描任意 app。

ZScript 应优先对包含文件名的完整 `ZPLUGINDATA_RodinBridge/...` 路径执行
`FileNameResolvePath`。若当前 2026.1+ 宿主仍无法以该路径看到 sidecar 已发布的
`bridge.txt`，允许从已验证的标准只读安装位置
`<Asset Directory>/ZStartup/ZPlugs64/RodinBridgeData/` 剥离固定安装后缀，再拼出同一
`<Asset Directory>/PluginData/RodinBridge/` 的规范化绝对路径。2026.2.1 实机表明，
`FileNameResolvePath` 可能保留输入中的父目录跳转；即使后续实测把 staging 写入失败定位
为扩展名兼容问题，写入目标仍必须保持规范化，禁止保留 `..` 路径组件。该分支只能在
sidecar 已通过标准安装布局校验并发布 `bridge.txt` 后用于官方可写目录；不得回退到安装
目录写入，也不得接受非标准安装布局。

旧版的 `--root` 必须是由版本保护分支解析出的官方可写目录下的本次 session 根目录，
不得指向插件安装目录或 `RodinBridgeData/`。CLI 可以从该 root 的最后一个路径组件取得
只用于去敏诊断的 session 标识。

首版命令集合：

| command | 作用 |
| --- | --- |
| `ensure` | 启动或复用本会话 daemon |
| `open` | 唤醒已连接网页，未连接时使用系统默认 URL handler 打开 Rodin |
| `status` | 刷新只读状态投影，不直接更改任务或队列状态 |
| `sync-config` | 显式快照面板配置，供兼容/诊断调用；正常 ZScript 点击由 daemon staging observer 更新 `fetch_material_config` |
| `preview` | 显式生成固定 `preview.png`，供兼容/诊断调用；正常 ZScript 点击由 daemon staging observer 异步生成 |
| `submit` | 快照输入并创建任务，必要时打开/唤醒网页 |
| `submit-replace` | 用户确认后快照输入，原子替换现有 `pending`/`processing` task；无 active task 时等同 `submit` |
| `retry` | 从最近一个已终结 task 的持久化 payload 派生新 SID 和新 task |
| `cancel` | 跳过当前 active task |
| `clear` | 清理当前 task/result，不清理网页直送 inbox |
| `begin-import` | 锁定当前可导入资产并发布稳定文件 |
| `ack-import` | 导入探测成功，消费/完成锁定资产 |
| `fail-import` | 导入失败，解除锁但保留资产重试 |
| `diagnose` | 生成去敏诊断摘要 |

CLI 必须在有限超时内退出。CLI 无法连接 daemon 时，除 `ensure` 外的命令先自动执行 ensure 并重试一次。
`ensure` 在当前 session 启动或复用前，会检查同一 `sessions/` 目录下的其他 RodinBridge
session；只有在其健康、任务投影明确为 `idle` 且能通过私有 control token 完成关闭时才回收，
保留有活动任务的 session 及其数据。这样网页按公开端口探测时不会优先连接已无任务的旧 daemon。
Windows 发布二进制必须使用 GUI subsystem，避免 ZScript 每次 `ShellExecute` 短命令时创建
可见控制台窗口；用户可见错误继续通过去敏状态投影和 ZPlugin Note 呈现。

### 5.3 Host request staging

建议稳定文件：

```text
host/request/
  panel.ini
  prompt.bin
  images.txt
  condition.obj
  preview.txt
```

`panel.ini` 使用 UTF-8、ASCII key、每行 `key=value`。ZScript 写出的 bool 只能是 `0` 或 `1`。未知 key 忽略并记录一次 debug 日志。文本 staging 不写 C 字符串终止 NUL；为兼容已加载的旧 ZScript，sidecar 可以移除文件末尾连续 NUL，但必须拒绝正文中嵌入的 NUL。ZScript 更新已有 `panel.ini` 时必须先删除旧文件并验证删除成功，写入后至少读回确认本次 `text_to` 值；失败必须停止本次提交，禁止继续使用旧配置。

`images.txt` 每行一个绝对路径，最多 8 行。`preview.txt` 保存当前预览图片的绝对路径。
ZScript 在图片槽位改变时删除旧 `preview.png` 并写入 `preview.txt`；预览按钮只显示已经完成的
缓存，缓存尚未完成时提示用户稍后重试，不得把异步请求已写入误报为生成成功。daemon 必须以
有界频率观察本 session 的 `panel.ini` 与 `preview.txt`：有效 panel 更新内存配置，有效 preview
请求生成固定缓存。只有连续两次采样均未变化的文件版本才可应用；读取到部分写入或非法 staging
时忽略本次观察并等待下一次稳定内容；同一版本不得重复解析或生成。observer 不得
修改任务、SID、SQLite 或公开协议状态。该 observer 属于 sidecar，不得在 ZScript 中实现轮询。
Windows 11 / ZBrush 2026.2.1 实机表明，ZScript `MemSaveToFile` 无法创建 `.list` 和 `.path`
自定义四字符扩展名 staging 文件，而同目录下 `.ini`、`.bin`、`.txt` 可正常写入；host
request 文件因此只使用该宿主已验证的扩展名。`prompt.bin` 由 sidecar 按 UTF-8 BOM、
UTF-16 BOM、UTF-8 和平台 legacy code page 的顺序解码。解码失败必须向用户返回错误，
不能静默替换成乱码后提交。

`submit` 和 `submit-replace` 命令必须在持有 staging lock 时读取一致快照，并在 daemon
已启动后把完整 task 发布为 session `staging/` 下的原子 JSON 快照。control API 只传递
经过单路径组件校验的快照名，daemon 读取后删除该临时文件，并把 payload 持久化到
SQLite。`submit-replace` 只能在 ZScript 读取状态投影并由用户确认后调用；状态投影可以
滞后，daemon 必须在写事务内重新检查真实状态。原始
`host/request/` 文件可以继续被面板改写；`retry` 只能读取最近已终结 task 的 SQLite
payload 和 config、替换为新 SID 后创建新 task，禁止重新读取 `host/request/`。
Generate 在文本模式下必须先发布非空 `prompt.bin`，在图片模式下只需清理陈旧
`prompt.bin`；随后发布 `images.txt`，最后发布并验证 `panel.ini`，再启动 `submit` 或
`submit-replace`。`panel.ini` 是本轮宿主输入完成的提交标记。sidecar 必须按 `text_to`
严格校验输入，禁止根据 prompt 或图片是否为空自行猜测输入模式。

替换事务必须满足：新 SID、payload 和 config 在事务前已完成验证；现有 task 只有在
`pending` 或 `processing` 时才能转为 `skipped`；旧 task 转换、新 SID ownership tombstone
和新 `pending` task 必须一次提交。任一步失败必须整体回滚。若旧结果先进入
`result_ready`，替换必须拒绝并保留资产；若替换先提交，旧 SID 的迟到结果必须拒绝，
不得降级为网页直送资产。

采用该语义的理由是当前公开网页契约没有失败任务通知；用户确认的新 Generate 是宿主侧
唯一可靠的替换意图。它只终结尚无持久结果的 task，不能用来清除或覆盖已完成资产。

daemon 启动时可以从完整有效的 `panel.ini` 恢复最近面板配置；文件缺失或损坏时使用完整
默认配置。无论恢复或同步结果如何，`model` 都固定归一化为 `obj`，且不产生 SimReady 字段。

### 5.4 ZScript 状态投影

```text
host/status/
  bridge.txt
  task.txt
  current_sid.txt
  import.txt
  error.txt
  preview.txt
```

所有文件使用 UTF-8，另可生成最长 255 字节的 ASCII fallback 供旧 ZScript Note 显示。

`task.txt` 至少包含：

```text
status=pending
sid=<sid>
detail=Waiting for Rodin webpage
revision=<monotonic integer>
```

marker 或文本投影必须通过临时文件加 rename 更新。ZScript 读到缺失/损坏投影时显示 unknown，并调用 `ensure`；禁止自行猜测 idle。
`error.txt` 由短生命周期 CLI 命令拥有：失败命令原子写入，下一次成功的宿主操作命令清除。
成功的 `status`、`health` 和 `diagnose` 只读取或刷新状态，不得清除上一条操作错误。
daemon 的连接、心跳或普通状态刷新不得清除该文件，否则在线网页会掩盖宿主提交失败的原因。

sidecar 尚未创建 session 目录时，ZScript 必须仍能提供当前会话内的去敏启动诊断投影。
该投影只包含启动阶段、平台 adapter、bundle metadata/二进制可见性、命令长度、是否进入并
返回 `ShellExecute` 以及 ready marker 可见性；禁止包含安装绝对路径、session 标识、控制
token 或完整命令。它是宿主 UI 的临时诊断状态，不得作为 daemon、SQLite 或任务状态的
事实来源，也不得为此写入只读安装目录。

### 5.5 稳定导入目录

`begin-import` 成功后发布：

```text
assets/import-current/
  RodinResult.obj | RodinResult.fbx | RodinResult.stl
  RodinResult.mtl
  texture.txt
  RodinTexture-<asset_id>.png | .jpg | .tif
  ...other maps
  manifest.ini
```

- 目录在 `ack-import` 前不可被下一项覆盖。
- `fail-import` 保留同一 asset，并允许再次 `begin-import`。
- 生成任务结果和网页直送资产具有独立所有权，但 Import Result 的优先级必须固定并写入 UI 文案。首版优先网页直送 active asset，其次当前生成结果。
- `clear` 禁止删除网页直送 inbox。
- OBJ 宿主导入必须在当前存在有效 PolyMesh3D 且处于 Edit 模式时保留当前 Tool：先记录当前
  Tool/SubTool，临时选择内置 `PolyMesh3D` 取得其 Tool index 和名称。若当前 Tool 已经是该
  内置 `PolyMesh3D`，则直接 Duplicate 当前 SubTool；否则恢复原 Tool 后追加一个空
  `PolyMesh3D` SubTool。两种分支都必须在目标 SubTool 上执行 `Tool:Import`，并在动态
  `PopUp:<tool name>` 不存在时取消导入，禁止调用不存在的接口项。如果当前没有有效且正在
  编辑的 PolyMesh3D，不得执行依赖当前 Mesh3D 的前置探测，应创建/选择新的 `PolyMesh3D`
  Tool 后直接导入。`Mesh3DGet` 只能在导入完成且已经确认当前为有效 Mesh3D 后执行，点数
  必须通过输出变量读取。只有导入后点数大于零，且追加分支中仍在原 Tool、SubTool 已切换
  到追加项，才允许应用颜色贴图。
  导入验证成功后，`Bottom` 必须将边界盒最低 Y 对齐到 0，`Center` 必须将边界盒中心对齐到
  原点；位置修正失败不得 ACK。
- `texture.txt` 只包含 `none` 或 sidecar 生成的唯一颜色贴图文件名。文件名由固定前缀、
  数据库 asset ID 和受支持扩展名组成；ZScript 必须拒绝路径分隔符、父目录、异常长度、
  非固定前缀或不存在的文件。marker 缺失必须视为 sidecar/host adapter 版本不匹配并
  `fail-import`，禁止回退到跨资产复用的固定 `RodinTexture.<ext>`。不同资产不得复用同一
  Texture palette 名称。
- 有颜色贴图时，ZScript 必须根据 `texture.txt` 中包含 asset ID 的唯一名称，先复用当前
  ZBrush 会话中已存在的同资产 Texture palette 项；不存在时才导入，并且只对新导入项执行
  一次 `Flp V`。新导入项的实际标题必须匹配该唯一名称，再通过已验证存在的
  `PopUp:<title>` 项把贴图绑定到当前 SubTool。绑定后必须通过
  `Tool:Texture Map:TextureMap` 的实际贴图标题和 `Texture On` 开关验证结果；禁止用 palette
  最大索引必须增长作为成功前提。模型或颜色贴图任一验证失败都必须发送
  `fail-import` 并保留资产，只有全部适用验证通过后才允许发送 `ack-import`。

## 6. 状态机

### 6.1 生成任务

```text
pending -> processing -> result_ready -> importing -> imported
   |           |              |             |
   +-----------+--------------+-------------+-> failed
   +-----------+--------------+--------------> skipped
   +-----------+-----------------------------> expired
```

约束：

- terminal state 不可再次转换。
- `send_model` 只允许 active SID 进入 `result_ready`；`imported` SID 不得修改生成任务，只能按 3.3 的兼容规则幂等确认或写入 inbox。
- 导入失败从 `importing` 回到 `result_ready`，并记录尝试次数。
- `fetch_task` 只租赁 pending。
- 用户确认的新提交可以把 `pending`/`processing` 原子转为 `skipped` 并创建新 task；
  `result_ready`/`importing` 禁止被替换。
- clear 是删除用户可见记录，不是另一个状态；必须写 audit log。

Legacy 查询映射：

| 内部状态 | legacy status |
| --- | --- |
| `pending` | `pending` |
| `processing` | `processing` |
| `result_ready`, `importing`, `imported` | `succeeded` |
| `failed`, `expired` | `failed` |
| `skipped` | `skipped` |
| 不存在 | `not_found` |

### 6.2 网页直送 inbox

```text
queued -> active -> importing -> consumed
                    |
                    +-> active (import failed)
```

- active 未消费时，新资产只能进入 queued。
- active 目录缺失但数据库存在时，恢复流程必须重新发布同一项，不能跳到下一项。
- 新资产验证失败不能影响 active 或 queued 项。
- FIFO 顺序由数据库 sequence 决定，不依赖文件系统枚举顺序。

## 7. 幂等、恢复与保留

- 相同 SID 的第二个任务提交必须拒绝。daemon 首次接受 SID 时必须在同一事务中写入
  session-lifetime ownership tombstone；`clear`、task retention 和 audit retention 均不得
  删除该 tombstone，避免迟到结果在 SID 被复用后归属到新任务。
- 被新提交替换的旧 SID 保持 tombstone 和 `skipped` 终态；迟到结果必须拒绝。`imported` 终态的网页兼容提交不属于生成结果重试，必须经过 payload 摘要比较并转入独立 inbox。
- 同一 active SID 的相同结果重发可以按 payload SHA-256 幂等返回 OK。
- 同一 SID 的不同结果重发必须拒绝，除非显式进入允许 replacement 的协议版本。
- daemon 启动时必须检查 DB schema、未完成 staging、import lock、租约和资产目录。
- DB migration 必须向前、可备份；无法识别的新 schema 必须拒绝降级启动。
- 默认任务超时 2000 秒只适用于 active generation，不适用于等待用户导入的完整资产。
- 已消费资产和日志按配置保留，清理不得触及 active、result_ready 或 importing 项。

## 8. 协议测试要求

协议实现必须包含以下 fixtures 和黑盒测试：

- C4D 参考 TaskPayload 的逐字段 golden fixture。
- `websocket-api.md` 四个主要时序的逐消息 golden fixture。
- 无文件 `send_model` 探测返回兼容 Fail。
- active SID、imported SID（相同/不同 payload）、无 SID、未知 SID 四种路由。
- `fetch_material_config.config.model` 始终为 ZBrush 可导入格式且缺失时测试失败。
- Firefox/Safari OneClick fallback 按 connection 隔离，Chrome 连接不受影响。
- `fetch_sim_ready` 原样包入 `default`；公开 socket 拒绝 `close_server`。
- `ping_client_return.status` 只有严格等于 `ok` 才保持 live，失联连接不能抑制打开网页。
- fragmented text + interleaved ping。
- 未掩码客户端帧、binary frame、超限消息、非法 UTF-8。
- Origin allowlist 接受与拒绝。
- checksum mismatch、路径穿越、重复文件名、无可导入模型。
- nested `pbr`/`shaded` 文件结构和普通数组结构。
- 结果原子替换失败时旧结果保持完整。
- inbox 重启恢复、ACK 提升、import fail 重试。
- daemon 被 kill 后 CLI 自动恢复，任务 journal 不丢失。
