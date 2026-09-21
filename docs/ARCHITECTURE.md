# Rodin Bridge for ZBrush 总体架构

状态：Accepted

日期：2026-08-24

适用范围：Rodin Bridge for ZBrush 0.x 及后续兼容实现

本文是后续开发的架构基线。文中的“必须”“禁止”“应当”是规范要求，不是建议。

## 1. 目标与边界

### 1.1 产品目标

插件必须做到：

1. 在 ZBrush 内配置图片/文本生成任务，并把任务交给 Rodin 网页端。
2. 接收任务结果和网页端直接发送的资产。
3. 在用户操作下把 OBJ、FBX 或 STL 导入 ZBrush，并应用可识别的颜色贴图。
4. 同一架构覆盖 ZBrush 2022-2026.x、Windows 和 macOS。
5. 安装后不要求用户另外安装 Python、Node.js、PowerShell 模块或包管理器。
6. 网络中断、网页重复发送、ZBrush 或 Bridge 异常退出时，不覆盖已完成但尚未导入的资产。

### 1.2 非目标

- 首版不在 ZBrush 内构建完整 PBR 材质系统。附加 PBR 通道必须保留为文件，颜色贴图可以自动应用。
- 首版不修改 Rodin 云端生成 API，只兼容现有网页和 DCC 本地 WebSocket 协议。
- 首版不依赖 GoZ 作为网页传输协议。GoZ 面向 ZBrush 与另一个桌面应用的文件交换，不适合作为浏览器本地服务端。
- 首版不实现 Omniverse SimReady。ZBrush 不返回 `simReadyOn`/`simAttributes`，收到 `fetch_sim_ready` 时保持参考 Blender 服务端的 `default` 行为。
- 首版不提供自动更新。更新由签名安装包完成。

## 2. 调研结论

### 2.1 成熟 C4D 实现中应保留的部分

参考：`F:/Maxon/c4d_rodin_bridge_v0.2.0`。

网页线协议的直接事实来源是 [websocket-api.md](websocket-api.md)。C4D/Blender 代码只用于解释服务端语义，不能把其中未被网页调用的 handler 自动视为公开契约。

可作为兼容基线的业务事实：

- 插件在 loopback 上提供 WebSocket 服务，网页通过 `fetch_task` 拉取任务，通过 `send_model` 回传文件。
- 任务载荷由 `type`、`id`、`prompt`、`config`、`image` 和 `condition` 组成。
- 图片和条件模型使用 Data URL，兼容字段为 `format`、`length`、`md5`、`content`。
- `fetch_material_config` 用于网页直接发送资产前读取 DCC 当前模型、材质、尺寸和对齐配置。
- `fetch_material_config.config.model` 必须显式返回 `obj`；缺失时网页会回退到 ZBrush 不支持的 `usdz`。
- `ping_client`/`ping_client_return` 用于唤醒已经连接的网页，网页随后自行拉取 `fetch_task`。
- 图片、文本、BBox、Voxel、Point Cloud，以及 Gen 1.5/2/2.5 的归一化规则属于共享业务协议，不属于 C4D UI。

不能照搬的实现方式：

- C4D 服务状态只保存在内存中，宿主退出后不能恢复。
- `send_model_return: OK` 只表示消息被处理，不表示宿主导入成功。
- 网络线程与宿主模型导入耦合，不能直接套用到 ZBrush。
- 参考服务端缺少完整的 Origin、路径穿越、总载荷和原子发布约束。

### 2.2 废弃 ZBrush 实现中应保留的部分

参考：`F:/Maxon/ZbrushPlugins/zb_Rodin`。

应复用其业务设计和测试语义：

- 任务配置归一化和边界限制。
- `pending -> processing -> succeeded/failed/skipped` 状态语义。
- 有 SID 的任务结果与无 SID 的网页直送资产使用独立存储。
- 直送资产采用 active + FIFO inbox，只有当前资产确认导入后才提升下一项。
- Data URL 校验、MD5 兼容校验、文件名净化、路径穿越拒绝。
- 新结果先完整落盘再替换旧结果，失败时保留旧结果。
- 任务 journal、超时、崩溃恢复和可重复查询。
- ZScript 只读取简单状态投影，不在 ZScript 中解析复杂 JSON。

禁止继承的实现：

- `bridge_launcher.cmd -> python_runner.ps1 -> 外部 Python 3.10+` 的启动链。
- 仅 Windows 可用的 `.cmd`、PowerShell 预览和 Win32 timer heartbeat。
- 把 `runtime/` 写入 `RodinBridgeData` 安装目录。
- 在 ZBrush 2026 的共享 Python VM 中长期运行网络线程并依赖非官方 GIL 调度技巧。
- 手写 WebSocket 协议栈作为正式发布实现。
- 把未知 SID 的任务结果当作无 SID 网页资产接收。

### 2.3 官方约束

官方资料：

- [ZPlugin interface](https://help.maxon.net/zbr/en-us/Content/html/user-guide/customizing-zbrush/zscripting/interfaces/zplugin-interface/zplugin-interface.html)
- [第三方插件安装](https://support.maxon.net/hc/en-us/articles/7945763344412-Plugin-Installation)
- [2026.1 用户目录变化](https://help.maxon.net/zbr/en-us/Content/html/user-guide/customizing-zbrush/user-content/user-content.html)
- [ZScript 命令参考](https://help.maxon.net/zbr/en-us/Content/html/user-guide/customizing-zbrush/zscripting/command-reference/command-reference.html)
- [ZBrush 2026 Python 环境](https://developers.maxon.net/docs/zbrush/py/2026_1_0/manuals/python_environment.html)
- [Python 第三方库规则](https://developers.maxon.net/docs/zbrush/py/2026_1_0/manuals/importing_libraries.html)
- [GoZ SDK](https://developers.maxon.net/docs/zbrush/goz_sdk.pdf)

由官方文档确认的架构约束：

1. 标准传统插件是直接放在 `ZPlugs64` 下的 `.zsc` 和同级 Data 目录，不能再嵌套一层发布文件夹。
2. ZScript 仍是跨版本最稳定的插件 UI/自动化入口；Python SDK 从 ZBrush 2026.0 才出现。
3. ZBrush 2026.1 起安装目录只读。随插件发布的 Data 目录也是只读资源目录。
4. 2026.1+ 的持久输出必须使用 `ZPLUGINDATA_RodinBridge/`；临时数据可以使用 `ZTEMP_/PluginData/RodinBridge/`。
5. 2026.0.1 及更早版本使用 `ZPUBLIC_/ZPluginData/RodinBridge/`，避免安装目录权限问题。
6. ZScript 源文件必须保持 ASCII；本地化文本不得直接硬编码进 ZScript 源码。
7. `ZBrushInfo,0`、`ZBrushInfo,6` 和 `ZBrushInfo,7` 分别提供版本、操作系统和会话标识，可用于运行时分支。
8. ZBrush Python 是宿主内共享、持久 VM，第三方库不在官方支持范围内；修改共享模块状态会影响其他插件。

## 3. 架构决策

### 3.1 选定方案

正式主架构为：

```text
Rodin web page
       |
       | legacy-compatible WebSocket JSON
       v
+--------------------------+
| rodin-bridge sidecar      |
|                          |
| protocol + validation    |
| task state + inbox       |
| atomic files + SQLite    |
| browser + diagnostics    |
+-------------+------------+
              |
              | private loopback control API
              | + host staging/status files
              v
+--------------------------+
| RodinBridge.zsc          |
|                          |
| ZPlugin UI               |
| current SubTool export   |
| model/texture import     |
| user-visible messages    |
+-------------+------------+
              |
              v
           ZBrush
```

### 3.2 为什么是独立 sidecar

sidecar 必须是独立、签名、无运行时依赖的 Rust 可执行文件：

- ZScript 不适合实现 WebSocket、JSON、大文件 Base64、并发和持久事务。
- ZBrush 2022-2025 没有内置 Python SDK；外部 Python 不满足即插即用。
- ZBrush 2026 Python VM 是共享宿主状态，网络服务故障不应影响 ZBrush 稳定性。
- 独立进程可以在不调用任何 ZBrush API 的情况下安全处理网络和磁盘。
- 同一核心可以在 Windows 与 macOS 上运行，并可脱离 ZBrush 执行协议测试。

### 3.3 为什么首版不使用 2026 Python UI

Python SDK 可以作为未来增强适配器，但首版禁止同时维护 ZScript UI 和 Python UI。两套 UI 会造成：

- 版本分支、安装路径和自动发现方式不一致。
- 同一配置与状态出现双向同步问题。
- 宿主生命周期和后台线程行为增加一套测试矩阵。
- 2026.0/2026.1 的 Python SDK 和用户目录本身存在版本断层。

只有当 ZScript 已无法满足明确的产品需求，并且 Python 适配器继续复用同一 sidecar 控制协议时，才允许新增 Python UI。

### 3.4 不采用的方案

| 方案 | 结论 | 原因 |
| --- | --- | --- |
| 纯 ZScript | 拒绝 | 无法可靠实现网络、JSON、大文件和后台状态机 |
| ZScript + 用户 Python | 拒绝 | 非即插即用，解释器发现和依赖版本不可控 |
| 仅 ZBrush 2026 Python | 拒绝 | 无法覆盖 2022-2025 |
| 宿主内 Python + WebSocket 线程 | 拒绝 | 共享 VM、线程调度和退出生命周期风险 |
| 自定义 `FileExecute` 动态库承担全部逻辑 | 拒绝 | ABI、平台二进制和宿主崩溃半径更大 |
| GoZ 作为网页协议 | 拒绝 | 面向桌面应用互操作，不是浏览器服务协议 |

## 4. 组件职责

### 4.1 ZScript 宿主适配器

ZScript 只能负责以下行为：

- 创建 `ZPlugin:Rodin Bridge` 界面。
- 收集图片路径、提示词和生成参数。
- 使用 `Tool:Export` 导出当前 SubTool 条件模型。
- 把简单的 host staging 文件写到官方可写目录。
- 启动 sidecar CLI 命令。
- 读取 sidecar 生成的短文本状态和稳定导入路径。
- 在用户点击时，若当前存在有效 PolyMesh3D 则保留当前 Tool 并追加独立的 `PolyMesh3D`
  SubTool；否则创建/选择新的 PolyMesh3D Tool，再同步执行 `Tool:Import`、`Texture:Import`、
  `Texture:Flp V` 和贴图启用。导入失败时不得覆盖原 SubTool。
- 在导入探测通过后向 sidecar 发出 ACK；探测不确定时不得自动消费队列。

ZScript 禁止：

- 监听端口、解析 WebSocket/HTTP 或复杂 JSON。
- 把 Base64 模型保存在 ZScript 内存中。
- 写入 `RodinBridgeData/`。
- 使用持续轮询阻塞 ZBrush UI。
- 从后台线程或定时回调调用 ZBrush UI/Tool 命令。

### 4.2 Sidecar CLI/daemon

一个二进制提供两种角色：

- CLI：由 ZScript 短暂启动，确保 daemon 存活，快照 staging，并向私有控制端提交命令。
- daemon：长期监听 WebSocket，持有 SQLite 单写者，管理任务、队列、文件和诊断。

sidecar 必须负责：

- loopback WebSocket 服务和协议兼容。
- 以有界频率观察官方 session staging，更新面板配置并异步生成图片预览缓存。
- 只实现网页确认使用的 `send_model`、`fetch_task`、`fetch_material_config`、`ping_client` 公开事件；其他宿主控制走私有 API。
- Origin、帧、消息大小、文件数量、格式、校验和路径安全验证。
- 任务状态机、超时、租约、直送资产 FIFO、幂等和崩溃恢复。
- Data URL 解码与结果目录原子发布。
- 生成 ZScript 可读的状态投影和稳定文件名。
- 使用系统默认 URL handler 打开 Rodin；禁止硬编码 Chrome、Safari 或 Edge 路径。
- 日志轮转、build ID、health 和诊断快照。

sidecar 禁止调用或注入 ZBrush API。Windows sidecar/CLI 使用 GUI subsystem。ZBrush 2026.2.1
实机确认 `ShellExecute` 会把首字符为双引号的完整命令判为 unavailable，因此 Windows 分支使用
宿主已验证的未加首引号形式；macOS 路径引用保留在独立分支，不能用该 Windows 行为推断。
Windows 宿主命令不得弹出控制台窗口，错误通过状态投影返回 ZPlugin UI。Windows URL adapter 使用系统
`url.dll,FileProtocolHandler` 并设置 `CREATE_NO_WINDOW`，避免默认 handler 包装器创建控制台。
这些 PE/进程标志只在 Windows target 启用；macOS 继续使用 universal2 原生 sidecar 和
`webbrowser` 的原生系统 URL handler。macOS ZBrush 2026.1.2 实机先后确认，以带引号的
sidecar 绝对路径作为 `ShellExecute` 首词，以及改由 `/usr/bin/env` 间接启动，均不会创建
sidecar 进程；同一已安装二进制在 Terminal 手动运行正常。因此 macOS 包必须把 sidecar
放入后台 `.app` bundle。M4 / ZBrush 2026.1.2 的分层探针进一步确认，宿主能够执行绝对
`touch` 和简单 `open <target>`，但凡命令通过文件系统路径引用位于含空格目录中的 sidecar
bundle 或内部二进制均不会到达 sidecar；改用 bundle identifier 后，显式 root 和正式
`--host-version --session` 两种形式都能真实写出 sidecar marker。macOS adapter 因此固定为
`open -n -b com.rodin.zbrush.bridge.sidecar --args ...`，禁止回退到未经该宿主验证的 app
绝对路径、`/usr/bin/open`、`/usr/bin/env` 或直接二进制形式。

bundle identifier 启动依赖 Launch Services 已登记正确的安装副本。开发 ZIP 必须在安装说明
中提供登记和验证步骤；正式安装器必须在安装阶段登记并验证解析结果，且要处理多个 ZBrush
安装包含同 bundle identifier 副本时的选择语义。在全新 macOS 用户账户和多版本并存测试
通过前，公证 ZIP 只能称为 release candidate，不能据此关闭安装 Gate。该适配不引入脚本或
用户运行时依赖，也不改变 Windows 启动语义。开发包可以使用 ad-hoc 签名；候选发布包必须
对完整 bundle 使用 Developer ID Application、hardened runtime、安全时间戳、公证和 staple。

### 4.3 私有控制通道

- daemon 在随机 loopback 端口提供私有 HTTP 控制 API。
- 每个 ZBrush 会话使用独立的 128-bit 随机 token。
- `bridge.json` 保存 PID、build ID、WebSocket 端口、控制端口、token 和启动时间。
- CLI 从会话目录读取 `bridge.json` 后携带 token 调用控制 API。
- 浏览器协议端口不能接受控制命令。
- 控制 API 不作为公开兼容接口；其 schema 按 sidecar build ID 同步升级。

### 4.4 持久状态

- SQLite 是任务和队列的唯一事实来源。
- ZScript 可读 marker/文本只是投影，不能反向推导数据库状态。
- daemon 是数据库唯一写者。CLI 和 ZScript 禁止直接修改 SQLite。
- 大文件保存在文件系统中，SQLite 只保存元数据、状态和相对路径。
- 每次发布结果必须采用“临时目录完整校验 -> fsync -> 原子 rename -> 数据库事务”的顺序。
- 启动恢复必须清理或接续 `.staging-*`、未完成导入和过期租约。

## 5. 安装与运行目录

### 5.1 发布结构

每个平台的 ZIP/安装包根内容必须直接对应 `ZPlugs64`：

```text
RodinBridge.zsc
RodinBridgeData/
  bin/
    rodin-bridge.exe        # Windows 包
    RodinBridgeSidecar.app/ # macOS 包，后台 app bundle
      Contents/
        Info.plist
        MacOS/
          rodin-bridge      # universal2
  config/
    defaults.json
  resources/
    icons/
    localization/
  licenses/
    THIRD_PARTY_NOTICES.txt
```

同一个平台包中不得携带另一个平台的可执行文件。Data 目录中的内容必须按只读处理。

### 5.2 安装位置

| ZBrush | Windows | macOS |
| --- | --- | --- |
| 2022-2026.0.1 | 安装目录 `ZStartup/ZPlugs64` | 应用目录 `ZStartup/ZPlugs64` |
| 2026.1+ | 用户 Asset Directory 的 `ZStartup/ZPlugs64` | 用户 Asset Directory 的 `ZStartup/ZPlugs64` |

安装器必须发现每个 ZBrush 安装并让用户明确选择目标版本。禁止把整个发布外层目录复制进 `ZPlugs64`。

### 5.3 可写目录

| ZBrush | 持久根目录 |
| --- | --- |
| 2022-2026.0.1 | `ZPUBLIC_/ZPluginData/RodinBridge/` |
| 2026.1+ | `ZPLUGINDATA_RodinBridge/` |

建议布局：

```text
RodinBridge/
  config.json
  logs/
  sessions/
    <ZBrushInfo-7>/
      bridge.json
      bridge.sqlite3
      host/
        request/
        status/
      assets/
      staging/
```

`ZBrushInfo,7` 用于隔离同时运行的 ZBrush 会话。下次启动可以清理宿主进程已不存在且超过保留期的会话。

## 6. 生命周期和线程规则

1. `.zsc` 加载后异步启动 sidecar `ensure` 命令，不阻塞 ZBrush。
2. sidecar CLI 根据自身安装位置、ZBrush 版本和会话 ID 确定官方输出目录。
3. 已存在且 build ID 一致的 daemon 被复用；不一致的旧 daemon 必须优雅退出后再启动。
4. daemon 只在工作线程中执行网络、Base64、校验和磁盘操作。
5. 所有 ZBrush API 命令只允许在用户触发的 ZScript 回调中同步执行。
6. sidecar 必须监视启动它的 ZBrush 宿主进程；宿主退出后 sidecar 在宽限期内退出。
7. sidecar 崩溃不应导致 ZBrush 崩溃；下一次 UI 操作必须能自动重启 sidecar 并恢复状态。
8. ZBrush 退出时没有可靠回调也不能破坏一致性，不能把正常关闭通知作为正确性的前提。

## 7. UI 规则

- 主入口固定为 `ZPlugin:Rodin Bridge`。
- 高频动作保留在面板：输入模式、Generate、Import Result、Status、Cancel/Clear。
- 大量低频配置应使用紧凑分组或 Note 界面，避免继续堆叠几十个同级按钮。
- 不依赖后台 UI 更新。按钮点击时读取最新状态；状态变化通过 NoteBar、Status 和 marker 呈现。
- Generate 不应因为缺少异步回调而永久禁用。读取到 `pending`/`processing` 时应提示用户，
  确认后由 sidecar 原子跳过旧 task 并创建新 task；`result_ready`/`importing` 仍显示冲突。
  状态投影只用于提示，SQLite 事务中的真实状态决定是否允许替换。
- 图片预览由 sidecar 跨平台生成，不调用 PowerShell。
- ZScript 源保持 ASCII；多语言界面通过外部本地化资源处理。

## 8. 模型与材质策略

- 对网页声明的默认目标模型格式必须是 `obj`，这是跨版本基线。
- `fetch_material_config` 每次都必须显式返回 `config.model = obj`，禁止触发网页的 `usdz` fallback。
- FBX 和 STL 属于经过实机能力探测后的可选格式；未验证版本不得在 UI 中承诺。
- 条件模型由 ZBrush 统一导出为 OBJ，并在导出前验证当前 Tool/SubTool 可导出。网页文档把已确认条件载荷描述为 GLB；P0 必须确认网页可直接消费 OBJ，否则 sidecar 负责转换成 GLB 后再创建任务。
- 生成 OBJ 在当前存在有效 PolyMesh3D 时以独立 SubTool 追加到当前 Tool，避免
  `Tool:Import` 替换用户正在雕刻的 SubTool；没有有效 Tool 时创建独立 PolyMesh3D Tool。
  该宿主行为需要在各目标 ZBrush 版本实机回归确认。
- 结果目录必须保留 OBJ 的 `.mtl` 和所有关联纹理。
- sidecar 必须识别常见颜色贴图命名，并以包含数据库 asset ID 的唯一稳定名称发布颜色贴图；
  固定 `texture.txt` 指针只允许引用同一稳定导入目录内的该文件。
- ZScript 只自动应用一个颜色贴图，并执行 V flip。normal、roughness、metallic 等文件保留供用户后续使用。
- 任何导入 ACK 必须发生在导入命令、最低限度的 Tool 状态探测和当前 SubTool 实际贴图标题
  校验之后；无法确认时保持资产可重试，禁止沿用上一资产的 Texture Map。

## 9. 安全和资源边界

- WebSocket 只能绑定 `127.0.0.1`，禁止绑定 `0.0.0.0`。
- 默认 Origin allowlist 只包含 Rodin 正式域名；开发域名必须显式配置。
- `close_server`、clear、cancel、status 等宿主控制禁止注册到公开 WebSocket，只能通过带 session token 的私有 control API 调用。
- 必须使用成熟 WebSocket 库，不维护自定义 RFC 6455 实现。
- 默认单消息上限 256 MiB，同时设置单文件、总文件、文件数和解码后总大小上限。
- `length` 是历史兼容字段，不能作为可信边界；实际长度必须从解码数据计算。
- 存在 `md5` 时按现有协议校验完整 Data URL；内部同时记录 SHA-256。
- 拒绝绝对文件名、`..`、路径分隔符、NUL、保留设备名和不支持扩展名。
- 禁止把 Data URL、认证 token、完整提示词和用户文件内容写入日志。
- 配置错误必须 fail closed；不能因为配置解析失败而关闭 Origin 或大小限制。

## 10. 兼容策略

- ZScript 只使用 ZBrush 2022 已存在的命令；新版路径 token 只能放在运行时版本分支中。
- 源码以最老目标版本编译 `.zsc`，再在所有代表版本验证前向兼容。
- 若单个 `.zsc` 无法跨代运行，允许发布 `legacy` 和 `modern` 两个经过明确版本选择的包，但禁止在运行时静默加载错误版本。
- Windows 只发布 x86_64；macOS sidecar 必须是包含 x86_64 和 arm64 的 universal2。
- OS 支持范围跟随对应 ZBrush 版本的官方系统要求，不独立承诺已被 Maxon 放弃的 OS。
- 2026 Python SDK 未来只能作为对同一控制协议的可替换 host adapter，不能复制任务核心。

## 11. 架构变更规则

以下修改必须先更新本文并记录理由：

- 改变支持的最低 ZBrush 版本。
- 把任何网络或状态核心移入 ZBrush 进程。
- 增加 Python/Node/Java 等用户运行时依赖。
- 修改公开 WebSocket 成功响应或任务载荷字段。
- 改变结果 ACK、覆盖或队列提升语义。
- 在安装目录产生任何运行时写入。
- 新增第二套宿主 UI 实现。
