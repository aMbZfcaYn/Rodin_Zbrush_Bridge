# WebSocket Client / DCC Server Communication

> 项目约定：本文是 Rodin 网页当前可见线协议的事实来源；[PROTOCOL.md](PROTOCOL.md)
> 定义 ZBrush 新实现的事务、安全和内部控制语义。本文提到的 `runtime/...` 路径以及
> `query_sid_dead`/`close_server` 来自废弃的 legacy ZBrush 参考实现，不构成新实现的
> 存储路径或公开控制 API 承诺。

Phase 0 于 2026-08-24 复核了当前生产网页的 `asset-manifest.json`、主 bundle
`/static/js/main.58980fa1.js` 和任务 bundle
`/static/js/410.9a878aa8.chunk.js`（Sentry release
`446fa47d0c7e674e115bc8f7b3c2ec96aebc8117`）。主 bundle 确认端口探测、
`fetch_material_config`、`send_model` 及 `length: 0` 文件构造；任务 bundle 确认
`fetch_task`、`ping_client` 和约 100 ms 后再次 `fetch_task` 的时序。可执行 fixtures
位于 `protocol-fixtures/v1/`，证据和未关闭项见 [PHASE0_EVIDENCE.md](PHASE0_EVIDENCE.md)。

本文档梳理 `src/utils/ws.ts` 中 `WebSocketClient` 与本机 DCC 插件 WebSocket
服务端之间的通信操作。服务端行为参考：

- 前端：`src/utils/ws.ts` 及其业务调用点
- Blender 插件：`/Users/chenhaojie/Downloads/a_Rodin 7/src/rodin/watcher/server.py`

本文只描述前端客户端与本机插件服务端之间可见的消息，不展开 Rodin HTTP API、
任务生成、模型打包等业务流程。文中的“客户端”指浏览器前端，“服务端”指运行在
DCC 插件中的本机 WebSocket 服务。

## 1. 通用协议

连接地址：

```text
ws://localhost:{port}
```

Blender 参考服务端默认监听 `127.0.0.1:61863`，旧参考实现曾在 `61863-61873`
范围内寻找可用端口。2026-08-24 的当前网页实际从某产品基准端口尝试到“基准端口
+ 9”，即每个产品最多 10 次；Blender 为 `61863-61872`，而 `61873` 已是 Unity
的基准端口。开发阶段按 2026-08-25 用户决策临时复用 Blender 产品通道，因此
ZBrush Bridge 的开发期基准端口为 `61863`，发现窗口为 `61863-61872`。当前网页
产品表仍没有 ZBrush，此决定不能描述为网页已正式分配 ZBrush 产品标识或端口。
连接仍使用 `ws://localhost:{port}`；Bridge 只绑定 `127.0.0.1`。当前生产网页 Origin
为 `https://hyper3d.ai`，其他开发 Origin 必须显式配置。

所有业务消息均为 JSON 字符串，顶层使用 `type` 区分操作：

```json
{
  "type": "xxx",
  "data": {}
}
```

ZBrush Bridge 对单条 WebSocket 消息默认限制为 256 MiB，可通过本地
`config.json` 的 `max_message_size` 调整。客户端帧必须按 RFC 6455 掩码；服务端支持
分片文本、Ping/Pong 和 Close 控制帧，不接受二进制业务消息。

无法解析的 JSON 返回：

```json
{"type":"error","error":{"code":"invalid_json","message":"Message is not valid JSON"}}
```

业务处理异常使用 `request_failed`；未知的业务 `type` 为兼容 Blender/C4D 返回
`{"type":"default","data":原消息}`。这些错误响应是 ZBrush Bridge 的增强行为，
现有成功响应结构保持不变。

前端接收消息后，以返回消息的 `type` 查找已注册的 handler。当前实现没有统一的
请求 ID，也没有通用的错误结构；请求和响应主要依靠 `xxx` / `xxx_return` 命名配对。

## 2. 通信操作总览

| 方向 | 发送 `type` | 接收 `type` | 用途 |
| --- | --- | --- | --- |
| 客户端 -> 服务端 | `send_model` | `send_model_return` | 连接探测，或将模型文件发送给 DCC |
| 客户端 -> 服务端 | `fetch_task` | `fetch_task_return` | 获取 DCC 提交的待处理任务 |
| 客户端 -> 服务端 | `fetch_material_config` | `fetch_material_config_return` | 获取 DCC 当前导出/材质配置 |
| 客户端 -> 服务端 | `fetch_sim_ready` | `fetch_sim_ready_return` | 同步 SimReady 属性；参考服务端当前未实现 |
| 服务端 -> 客户端 | `ping_client` | `ping_client_return` | 检查浏览器客户端是否在线 |

## 3. `send_model` / `send_model_return`

`send_model` 在当前前端中有两种用途：建立连接时探测端口，以及把生成后的模型发送
给 DCC。服务端通过 `data.files` 是否存在区分这两种情况。

### 3.1 连接探测

WebSocket `open` 后，客户端立即发送：

```json
{
  "type": "send_model",
  "data": {
    "browser": "Chrome"
  }
}
```

参数：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `type` | `string` | 是 | 固定为 `send_model` |
| `data.browser` | `string` | 是 | 浏览器名称：`Edge`、`Opera`、`Chrome`、`Safari`、`Firefox`、`IE` 或 `Unknown` |

因为探测消息没有 `files`，参考服务端会返回：

```json
{
  "type": "send_model_return",
  "sid": null,
  "data": "Fail"
}
```

前端连接逻辑只检查返回 `type` 是否为 `send_model_return`，不会检查 `data`。因此这里的
`Fail` 表示“没有模型文件”，但仍会被前端视为端口探测成功。

参考服务端还会根据 `browser` 更新兼容模式：Firefox/Safari 为兼容模式，其他浏览器
为非兼容模式。

### 3.2 发送模型

客户端完成模型打包后发送：

```json
{
  "type": "send_model",
  "data": {
    "sid": "task-session-id",
    "files": [
      {
        "filename": "model.glb",
        "format": "glb",
        "length": 0,
        "md5": "md5-of-data-url",
        "content": "data:model/glb;base64,..."
      }
    ],
    "location": [0, 0, 0]
  }
}
```

参数：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `type` | `string` | 是 | 固定为 `send_model` |
| `data.sid` | `string` | 条件必填 | DCC 主动提交任务后，客户端回复结果时携带 `fetch_task_return.sid`；直接发布到插件时可以不传 |
| `data.files` | `FilePayload[]` | 是 | 待导入 DCC 的模型及关联资源；前端当前主要发送数组 |
| `data.location` | `[number, number, number]` | 前端固定传 | 模型放置位置；参考服务端不直接读取，由模型加载逻辑消费 |

`FilePayload`：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `filename` | `string` | 文件名，包含扩展名 |
| `format` | `string` | 文件扩展名，如 `glb`、`fbx`、`obj`、`usdz`、`stl`、`png` |
| `length` | `number` | 当前前端固定为 `0` |
| `md5` | `string` | 对完整 Data URL 字符串计算的 MD5 |
| `content` | `string` | Data URL 形式的 Base64 文件内容 |

当 `files` 有效时，服务端先触发 DCC 模型加载，再返回：

```json
{
  "type": "send_model_return",
  "sid": "task-session-id",
  "data": "OK"
}
```

当 `files` 为 `null`、`undefined`、空数组或其他空值时，返回：

```json
{
  "type": "send_model_return",
  "sid": null,
  "data": "Fail"
}
```

返回字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `type` | `string` | 固定为 `send_model_return` |
| `sid` | `string \| null` | 成功时回传任务 SID；失败时为 `null` |
| `data` | `"OK" \| "Fail"` | 服务端是否收到有效的 `files` |

注意：`data: "OK"` 表示服务端已经接收消息并安排模型加载，不代表 DCC 导入过程已经
完全执行成功。

ZBrush Bridge 对无 SID 的有效 `send_model` 使用独立网页资产队列。废弃参考实现把当前
资产写入 `runtime/incoming`、后续资产写入 `runtime/inbox`；新实现使用 ZBrush 官方可写
插件目录和事务存储，不保留这些固定相对路径。返回 `OK` 表示文件已经完成校验并持久化
到队列；用户点击 `Import Result` 后，ZScript 导入 OBJ、FBX 或 STL，并在成功后确认消费。

为兼容网页在生成结果导入后仍携带旧 SID 的情况，若该 SID 已处于 `imported`：与该任务
已保存结果 payload 摘要相同的提交按幂等重试处理；不同 payload 不会修改已完成任务，
而是按无 SID 资产写入网页 inbox，并在同一数据库事务中记录去敏审计事件。未知 SID
以及其他终态 SID 仍返回 `Fail`。
该队列与有 SID 的生成任务结果相互独立，因此两类结果不会互相覆盖。

## 4. `fetch_task` / `fetch_task_return`

客户端在连接成功、收到心跳或完成一次模型发送后轮询待处理任务：

```json
{
  "type": "fetch_task"
}
```

当前服务端不读取任何请求参数。旧测试代码曾在顶层携带 `sid`，但参考服务端已经明确
不再使用请求 SID 获取任务。

有待处理任务时，服务端返回：

```json
{
  "type": "fetch_task_return",
  "sid": "task-session-id",
  "task": {
    "type": "image",
    "id": "task-session-id",
    "prompt": "",
    "config": {
      "type": "OneClick",
      "material": {
        "type": ["Shaded"],
        "resolution": "2K"
      },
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
      "mode": "Fast"
    },
    "image": [
      {
        "format": "png",
        "length": 123,
        "md5": "...",
        "content": "data:image/png;base64,..."
      }
    ],
    "condition": {}
  }
}
```

没有任务时返回：

```json
{
  "type": "fetch_task_return",
  "task": null
}
```

返回字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `type` | `string` | 固定为 `fetch_task_return` |
| `sid` | `string` | 仅存在任务时返回；客户端保存到 `WebSocketClient.sid`，后续 `send_model` 原样带回 |
| `task` | `TaskPayload \| null` | DCC 提交的任务；无任务时为 `null` |

`TaskPayload` 的已确认字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `type` | `"image" \| "bbox" \| "voxel" \| "pointCloud"` | 条件类型 |
| `id` | `string` | DCC 创建的任务 ID，通常与返回的 `sid` 相同 |
| `prompt` | `string` | 提示词 |
| `config` | `TaskConfig` | DCC 面板中的生成配置 |
| `image` | `InputFilePayload[]` | 输入图片；文本生成模式下可能为空数组 |
| `condition` | `InputFilePayload \| {}` | 可选条件模型；无条件时为空对象。网页可接受格式按用户决定延期到完整测试确认 |

`TaskConfig` 的已确认字段：

| 字段 | 类型/示例 | 说明 |
| --- | --- | --- |
| `type` | `"OneClick" \| "Manual"` | 生成方式 |
| `material.type` | `string[]` | `Shaded`、`PBR` 等材质类型 |
| `material.resolution` | `"1K" \| "2K" \| "4K"` | 材质分辨率 |
| `height` | `number` | `condition_type=image` 时使用的模型高度 |
| `align` | `"Bottom" \| "Center"` | `condition_type=image` 时使用的对齐方式 |
| `voxel_condition_cfg` | `"Strict" \| "Rough"` | Voxel 模式配置 |
| `voxel_condition_weight` | `number` | Voxel 权重，范围 `0-1` |
| `pcd_condition_uncertainty` | `number` | Point Cloud 不确定度，范围 `0-0.05` |
| `polygons` | `"Quad" \| "Raw"` | OneClick 输出网格类型 |
| `quality` | `number` | 目标面数 |
| `textTo` | `boolean` | `true` 表示文本输入，`false` 表示图片输入 |
| `bypass` | `boolean` | 文本输入时是否跳过图片确认步骤 |
| `text` | `string` | 文本输入内容 |
| `mode` | `"Fast" \| "Default" \| "Detail" \| "Smooth" \| "Brilliant"` | 生成模式 |
| `brilliant_mode` | `string` | Gen-2.5 的 thinking effort；仅对应版本返回 |

ZBrush Bridge 会把旧版扁平提交字段和新版嵌套 `config` 统一为上述结构。`quality`
表示目标面数，`Raw` 对应三角面，允许范围按模型代际和拓扑确定：

| 模型代际 | `Raw` | `Quad` |
| --- | ---: | ---: |
| Gen 1.5 | 1000-200000 | 1000-100000 |
| Gen 2 | 1000-1000000 | 1000-1000000 |
| Gen 2.5 | 1000-1000000 | 1000-200000 |

Gen 2.5 的 `gen-2.5-extreme-high` effort 是例外：`Raw` 可调范围为
1000-2000000，并额外允许精确的固定预设值 10000000。该预设仍通过既有
`quality` 字段传递，不增加公开字段；2000001-9999999 等中间值不属于有效范围。

其他数值范围为：`voxel_condition_weight` 0-1、`pcd_condition_uncertainty` 0-0.05；
超出范围时取最近边界。支持的 ZBrush 结果模型格式为
`obj`、`fbx`、`stl`。Gen-1.5 Speedy 固定为 1K；Gen-2 不接受 1K；Gen-2.5
固定为 4K，并且只有 Gen-2.5 输出 `brilliant_mode`。

`InputFilePayload` 包含 `format`、`length`、`md5`、`content`。参考 Blender 服务端生成的
输入图片没有 `filename`；前端会使用 `image_{index}.{format}` 作为回退文件名。

当前任务 bundle 会把非空 `condition` 交给网页 3D 控制组件，并等待其 ready 事件，
但静态代码不足以证明 OBJ 被成功解析。C4D 参考实现发送 FBX，旧文档示例描述 GLB；
两者都不能替代 ZBrush OBJ 的真实网页消费测试。在该证据完成前，OBJ 和候选
OBJ -> GLB fixture 均不得标记为网页已接受。按 2026-08-25 用户决定，该验证延期到
完整测试，不阻止当前开发。

服务端取出任务后会把它从待处理状态转为处理中。前端完成任务后以同一 `sid` 发送
`send_model`，服务端据此将任务标记为成功。

## 5. `fetch_material_config` / `fetch_material_config_return`

客户端在将已有 Rodin 模型发布到 DCC 前，先读取 DCC 当前导出配置：

```json
{
  "type": "fetch_material_config",
  "data": {}
}
```

当前服务端不读取请求参数，前端传入空 `data` 只是保持消息结构一致。

服务端返回：

```json
{
  "type": "fetch_material_config_return",
  "config": {
    "type": "OneClick",
    "material": {
      "type": ["Shaded"],
      "resolution": "2K"
    },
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
    "mode": "Fast"
  },
  "condition_type": "image"
}
```

返回字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `type` | `string` | 固定为 `fetch_material_config_return` |
| `config` | `TaskConfig` | DCC 当前面板配置，字段见上一节 |
| `condition_type` | `"image" \| "bbox" \| "voxel" \| "pointCloud"` | DCC 当前条件类型 |

前端主要使用 `config.model`、`config.material`、`config.height`、`config.align` 以及
SimReady 相关字段决定打包参数。需要注意：参考 Blender 服务端的 `dump_config()` 当前
没有输出 `model`、`simReadyOn` 或 `simAttributes`，前端会为 `model` 使用 `usdz` 默认值。

## 6. `fetch_sim_ready` / `fetch_sim_ready_return`

当前前端在启用 SimReady 时会向插件同步属性。代码中存在两种请求结构，但
Omniverse 服务端只读取顶层的 `attributes` 字段。

结构 A：

```json
{
  "type": "fetch_sim_ready",
  "attributes": {}
}
```

结构 B：

```json
{
  "type": "fetch_sim_ready",
  "data": {}
}
```

Omniverse 服务端收到请求后，会先把属性写入 UI，并展开 SimReady 配置区域，等待用户
确认。用户确认后，服务端才发送以下响应；不是收到请求后立即返回。

```json
{
  "type": "fetch_sim_ready_return",
  "attributes": {}
}
```

字段说明：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `attributes` | `object` | `generateSimAttributes()` 返回的 SimReady 属性集合；Omniverse 服务端读取此字段 |
| `data` | `object` | 前端另一处调用使用的字段名；Omniverse 服务端不会读取此字段 |
| 返回 `attributes` | `object` | 用户确认后的 SimReady 属性，随后作为模型打包参数使用 |

Omniverse 服务端当前识别的属性字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `mass` | `number` | 质量 |
| `height` | `number` | 高度 |
| `static_friction` | `number` | 静摩擦系数 |
| `dynamic_friction` | `number` | 动摩擦系数 |
| `restitution` | `number` | 弹性/恢复系数 |
| `semantic_class` | `string` | 语义类别 |
| `semantic_hierarchy` | `string` | 语义层级 |
| `collision_mesh` | `string` | 碰撞网格策略：`none`、`convexDecomposition`、`convexHull`、`boundingSphere`、`boundingCube`、`meshSimplification` |

服务端实现位置：

- Handler 注册：`/Users/chenhaojie/Downloads/omniverse_rodin_bridge_v0.2.0/deemos/rodin/tool/rodin/watcher/server.py` 的 `fetch_sim_ready` 注册项
- 请求处理：同文件 `_fetch_sim_ready()`
- 确认返回：`/Users/chenhaojie/Downloads/omniverse_rodin_bridge_v0.2.0/deemos/rodin/tool/extension.py` 的 `_send_sim_ready_confirm()`

版本差异：提供的 `a_Rodin 7` Blender 服务端没有注册 `fetch_sim_ready` handler，也没有
`fetch_sim_ready_return` 实现。该请求在该服务端中会落入默认 handler，并返回：

```json
{
  "type": "default",
  "data": {
    "type": "fetch_sim_ready",
    "attributes": {}
  }
}
```

因此，`fetch_sim_ready` 已被 Omniverse 服务端实现，但不是 `a_Rodin 7` Blender 服务端
的通用能力。当前前端的两种字段结构也不一致；面向 Omniverse 时必须使用
`attributes`，不能使用 `data`。

## 7. `ping_client` / `ping_client_return`

该操作由服务端主动发起，用于确认浏览器客户端仍在线。

服务端发送：

```json
{
  "type": "ping_client"
}
```

客户端收到后返回：

```json
{
  "type": "ping_client_return",
  "status": "ok"
}
```

参数：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `type` | `string` | 是 | 固定为 `ping_client_return` |
| `status` | `"ok"` | 是 | 服务端只在值严格等于 `ok` 时认为客户端在线 |

前端收到心跳后通常会在约 100 ms 后再次发送 `fetch_task`。因此心跳同时承担了触发任务
轮询的作用。

## 8. 主要交互时序

### 8.1 客户端主动发布模型到 DCC

```text
客户端                         DCC WebSocket 服务端
  |                                     |
  |-- send_model { browser } ---------->|
  |<----- send_model_return { Fail } ---|  端口探测成功
  |                                     |
  |-- fetch_material_config ----------->|
  |<-- fetch_material_config_return ----|
  |                                     |
  |-- send_model { files, location } -->|
  |<----- send_model_return { OK } ------|
```

如果启用了 SimReady，`fetch_material_config_return` 与最终 `send_model` 之间还会插入
`fetch_sim_ready` / `fetch_sim_ready_return`，但提供的参考服务端不支持该步骤。

### 8.2 DCC 主动提交生成任务

```text
客户端                         DCC WebSocket 服务端
  |                                     |
  |-- send_model { browser } ---------->|
  |<----- send_model_return { Fail } ---|  端口探测成功
  |                                     |
  |-- fetch_task ---------------------->|
  |<-- fetch_task_return { sid, task } -|
  |                                     |
  |         客户端执行生成流程           |
  |                                     |
  |-- send_model { sid, files } ------->|
  |<-- send_model_return { sid, OK } ---|
  |                                     |
  |-- fetch_task ---------------------->|
```

### 8.3 服务端存活检查

```text
客户端                         DCC WebSocket 服务端
  |                                     |
  |<------------- ping_client ----------|
  |-- ping_client_return { status: ok } >|
  |-- fetch_task ---------------------->|
```

## 9. 当前实现注意事项

1. 连接探测把 `send_model_return` 的 `Fail` 当作成功握手，仅校验消息类型。
2. `send_model_return.data = OK` 只表示服务端已接收并安排加载，不是最终导入结果。
3. `fetch_task` 没有通用请求 ID；同一客户端一次只能安全地维护一组同类型 handler。
4. `register_handler` 对同一 `type` 只保存一个 handler，后注册会覆盖先注册。
5. `fetch_sim_ready` 的请求字段在前端存在 `attributes` 和 `data` 两种写法。
6. `a_Rodin 7` Blender 服务端不支持 `fetch_sim_ready`；Omniverse 服务端支持，但只读取
   `attributes`，且要等用户在插件 UI 中确认后才发送 `fetch_sim_ready_return`。
7. 服务端配置返回是否包含 `config.simReadyOn`、`config.simAttributes` 取决于具体 DCC
   插件版本，前端不能假设所有插件都提供这些字段。
8. 服务端支持的其他消息（如 `submit_task`、`query_task_status`、`fetch_task_result`）
   用于 DCC 内部客户端与本机服务端通信，不由当前 `WebSocketClient` 直接调用。
9. 废弃 ZBrush 参考实现还公开实现了 `query_sid_dead` 和 `close_server`。新实现可以在
   内部跟踪 `?id=` 会话，但不会把 `close_server` 暴露给网页；停止服务只通过带 token
   的私有 control API 完成。
