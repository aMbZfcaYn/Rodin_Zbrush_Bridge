# Phase 0 协议冻结证据

状态：**Gate P0 已满足开发准入，含延期验证**

记录日期：2026-08-25（Asia/Shanghai）

本文只记录 `IMPLEMENTATION_PLAN.md` Phase 0 / Gate P0。未开始 Phase 1，也没有把
未验证行为写成支持能力。

## 1. 输入证据

- 公开协议事实来源：`docs/websocket-api.md`。
- ZBrush 实现约束：`docs/PROTOCOL.md`。
- 当前网页资源：`https://hyper3d.ai/asset-manifest.json`、
  `/static/js/main.58980fa1.js`、`/static/js/410.9a878aa8.chunk.js`。
- 当前网页 release：`446fa47d0c7e674e115bc8f7b3c2ec96aebc8117`。
- 2026-08-25 用户决策：开发阶段暂时使用 Blender 插件端口。
- 2026-08-25 用户决策：condition 真实消费验证后置到完整测试；稳定 ZBrush 产品
  标识后置到当前开发完成后的官方测试。两项在当前开发中可暂时忽略，但延期不表示
  验证通过或正式支持。
- 当前 Add On 面板实际列出 Blender、Unreal、Unity、Godot、C4D、Maya、OV/Isaac、
  3dMax 和 Rhino；没有 ZBrush。
- 服务端语义参考：只读 C4D `libs/server.py`、`RodinBridge.pyp`，以及只读 legacy
  ZBrush 测试/实现；它们没有被当作网页字段事实来源。

当前主 bundle 直接确认：

- WebSocket 使用 `ws://localhost:{port}`。
- open 后发送 `send_model {data.browser}`，只检查 `send_model_return.type` 完成探测。
- 产品基准端口最多尝试 10 个端口，即基准到基准 `+9`。
- 输出文件固定包含 `filename`、`format`、`length: 0`、完整 Data URL 的 `md5` 和
  `content`。
- `fetch_material_config` 缺失 `config.model` 时网页回退 `usdz`。

当前任务 bundle 直接确认：

- 连接后发送 `fetch_task`，处理 `fetch_task_return`。
- 收到 `ping_client` 后严格回 `{"type":"ping_client_return","status":"ok"}`，并约
  100 ms 后再次发送 `fetch_task`。
- 输入图片 `filename` 缺失时使用 `image_{index}.{format}`。
- 非空 condition 被交给网页 3D 控制组件，并等待 ready 事件。

## 2. Gate P0 矩阵

| Gate 条件 | 状态 | 证据 |
| --- | --- | --- |
| fixtures 独立描述首版网页消息 | Pass | `protocol-fixtures/v1/` 共 9 个 JSON；不导入参考 Python class |
| material config 固定 `model=obj` 且无 SimReady | Pass | `flows/01-connection-and-direct-publish.json`；校验脚本硬断言 |
| 空探测、无任务、失败、default 逐字段匹配 | Pass | `flows/01-*`、`flows/02-*`、`flows/04-*`、`cases/send-model-failures.json` |
| 未确认字段标记 optional | Pass | `contract.json` 分离 optional、Bridge normalized required 和 material response required |
| condition 格式有真实网页消费证据 | **Deferred / Non-blocking for development** | 后置到完整测试；静态 bundle 不能证明 OBJ 解析成功 |
| 开发期端口和发现窗口已冻结 | Pass | 用户决定复用 Blender 通道；当前网页证据固定为基准 `61863`、窗口 `61863-61872` |
| 稳定 ZBrush 产品标识已确认 | **Deferred / Non-blocking for development** | 后置到开发完成后的官方测试；当前网页插件表仍没有 ZBrush |

依据 2026-08-25 用户对验证顺序的明确决定，Gate P0 已满足开发准入。两项 Deferred
没有被记为 Pass；它们仍阻止正式兼容声明和发布 Gate。本任务没有进入 Phase 1。

## 3. 已冻结兼容面

- 公开事件仅为 `send_model`、`fetch_task`、`fetch_material_config`、
  `fetch_sim_ready -> default`、`ping_client`/`ping_client_return`。
- `fetch_material_config.config.model` 固定为 `obj`，不包含 `simReadyOn` 或
  `simAttributes`。
- 空/缺失 files 的 `send_model` 精确返回
  `{"type":"send_model_return","sid":null,"data":"Fail"}`。
- 无任务精确返回 `{"type":"fetch_task_return","task":null}`，不添加 `sid:null`。
- 有效 incoming 文件兼容 `length=0`，真实大小必须从解码数据计算。
- 普通 files 数组和 legacy `pbr`/`shaded` nested shape 均有 fixture。
- Firefox/Safari OneClick fallback 只作用于连接的返回副本；Chrome 和持久任务不变。
- 生产 Origin 首版只允许 `https://hyper3d.ai`；开发 Origin 需显式配置。

## 4. 延期验证与关闭证据

### P0-D1：condition 格式

处理决定：验证后置到完整测试，当前开发可暂时忽略。取得以下证据前，该项保持
Deferred，不得据此声明 condition 已受支持或通过发布 Gate。

完整测试必须：

1. 记录网页 release、浏览器及版本、OS、测试时间和实际连接端口。
2. 通过真实 loopback WebSocket 返回包含最小有效 OBJ condition 的
   `fetch_task_return`；记录去除用户内容后的 payload 结构、文件大小和 checksum。
3. 证明网页 3D 控制组件进入 ready，且任务可以进入下一步；仅建立 WebSocket 或收到
   `fetch_task_return` 不算通过。
4. 若 OBJ 失败，保存可复现错误并用等价 GLB 重试；只有 GLB 成功时才能选择
   OBJ -> GLB 路径，并冻结转换器坐标、单位、UV 和 mesh topology fixture。
5. 保留测试结果、必要截图或浏览器日志以及失败重试记录；不得记录模型内容、Data URL、
   token 或完整 prompt。

必须由以下任一证据关闭：

1. 当前生产网页通过真实 loopback WebSocket 接收含最小有效 OBJ condition 的
   `fetch_task_return`，3D 控制组件成功 ready，且任务能够进入下一步；保存网页 release、
   请求 payload、浏览器/时间和结果记录。
2. 网页团队书面确认当前 release 只接受 GLB，并提供可复现 payload；随后把
   `cases/condition-glb-candidate.json` 升级为 accepted fixture，并冻结转换器坐标、单位、
   UV 和 mesh 完整性结果。

本次已尝试使用当前生产网页和无头 Chrome 做 loopback 验证。公开 Add On 面板能加载，
但没有 ZBrush 项；直接 DCC route 不可用，且未建立到拦截 loopback 的 WebSocket，故
没有把静态推断记为通过。

### P0-D2：稳定 ZBrush 产品标识

开发期端口部分已由 2026-08-25 用户决策关闭：临时复用 Blender 产品通道，基准端口
为 `61863`，当前网页发现窗口为 `61863-61872`。`61873` 属于当前 Unity 基准端口，
不再纳入开发期范围。该决定只适用于开发阶段，不声称网页已正式支持 ZBrush。

当前开发完成后的官方测试必须由网页团队确认：

- ZBrush 的稳定产品 key 和显示名称。
- `?show=plugin` 或 DCC bridge route 如何选择 ZBrush，或者明确开发期应继续选择
  Blender 项。

该验证在当前开发中为 Deferred、非阻塞。确认前不得把 Blender 通道复用描述为正式
ZBrush 产品发现能力，也不得据此通过发布 Gate。

## 5. 验证命令

已执行并通过：

```text
pwsh -NoProfile -File protocol-fixtures/validate.ps1
```

结果：9 个 JSON fixture 全部可解析，精确字段、task/config、Origin、端口记录、
SimReady 缺失、strict ping、MD5 和浏览器隔离断言通过。

未执行：

- Rust `cargo fmt --check`、`cargo clippy`、`cargo test`：本阶段未改 Rust，当前环境的
  `cargo`/`rustc` 也不在 PATH；不能记为通过。
- ZBrush 实机：Phase 0 不涉及 ZScript 或宿主导入，且没有可用于关闭上述网页问题的
  ZBrush 实机证据。
