# Phase 3 实现与 Gate P3 证据

状态：**Phase 3 代码与自动化验证已完成；已获 Phase 4 开发准入，Gate P3 尚未完全满足。**

日期：2026-08-25

本文件只记录 Phase 3 的最小 ZScript 适配器、私有导入契约和当前可追溯证据。
本任务没有实现 Phase 4，也不把静态检查、mock 或独立 sidecar 进程测试描述为 ZBrush
实机通过。

## 1. 已实现范围

- `plugin/zscript/RodinBridge.txt` 为严格 ASCII + CRLF，面板只包含 Open Rodin、
  Status、Import Result 和 Diagnostics。
- ZScript 使用 `ZBrushInfo,0/6/7` 检测版本、OS 和 session；2026.1+ 的
  `ZPLUGINDATA_RodinBridge/` 只在版本保护 routine 中求值，legacy 分支使用
  `ZPUBLIC_/ZPluginData/RodinBridge/`。
- ZScript 只从只读 `RodinBridgeData/bin/` 启动短生命周期 sidecar CLI；所有运行写入
  由 sidecar 定向到官方 session root。2026.1+ 使用短命令并由标准 Asset Directory
  安装布局和安全 session 推导 root；legacy 分支继续显式传入绝对 `--root`。
- CLI 实现 `open`、`status`、`begin-import`、`ack-import`、`fail-import` 和
  `diagnose`；除 `ensure` 外，连接失败时自动 ensure 并重试一次。
- daemon 原子生成 `host/status/` 简短投影和 `assets/import-current/` 稳定导入目录。
- daemon 串行生成同一 revision 的状态投影，Diagnostics 会实际探测 session 输出目录，
  不把常量值当作可写性结果。
- 导入选择固定为网页直送 active asset 优先，其次生成结果；同一导入锁在 ACK 前不会
  被下一项覆盖。
- OBJ、原始 MTL/贴图和其他通道全部保留；同时发布 `RodinResult.obj`、
  `RodinResult.mtl` 和确定性选择的 `RodinTexture.*` 别名。
- ZScript 只在用户点击 Import Result 后同步调用 `Tool:Import`。只有 OBJ 导入后
  Tool/SubTool/point 探测出现可验证变化才发送 ACK；不确定或失败时发送
  `fail-import`，资产回到可重试状态。已确认导入后的 ACK 若尚未完成，后续点击只会
  重试 ACK，不会再次调用 `Tool:Import`。
- Diagnostics 只输出版本、build/schema、宿主元数据、session hash、端口、连接数、
  状态、队列数量和能力检查，不输出 token、绝对路径或用户内容。

## 2. 自动化证据

当前改动新增并通过以下验证：

- storage 单元测试：稳定导入目录、网页直送优先、颜色贴图选择、重复 begin 幂等、
  fail 后保留、ACK 后消费及下一来源提升。
- 私有 control 黑盒测试：真实 loopback control API 下 begin/fail/retry/ACK 全流程；
  fail 后 `importable=true` 且 OBJ 保留，ACK 后才移除导入目录。
- 进程测试：Windows sidecar 实际启动、复用、强制 kill、自动重启、正常退出；状态投影
  在重启后恢复。
- 安装树测试：从模拟的只读发布布局运行复制后的 sidecar，启动、status 和 shutdown
  前后安装树文件集合与大小完全一致；2026.1+ 的实际短参数进程测试也能推导官方
  session root，运行数据只出现在该目录。
- 端口测试：固定 loopback 端口被占用时 daemon fail closed；扫描范围会选择下一个端口；
  `61863-61872` 全部占满时真实 CLI 失败并写出可操作错误，且不残留启动 token。
- 错误投影测试：宿主命令被拒绝时生成 ASCII `error.txt`，含稳定错误码和操作建议。
- ZScript 静态测试：ASCII、CRLF、括号/字符串、RoutineCall、四个 UI path、
  `StrMerge` 参数个数和 255 字符启动命令 guard、2022 基线命令白名单、OBJ ACK 探测、
  禁止 `.cmd`、PowerShell、Python、安装目录 runtime 写入及 Phase 4 UI。

适用的最终命令以本任务交付记录为准：

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
git diff --check
```

## 3. Gate P3 逐项状态

| Gate P3 条目 | 当前状态 | 证据与缺口 |
| --- | --- | --- |
| 安装目录保持零写入 | 自动化满足，实机延期 | 安装树进程测试和 ZScript 静态测试通过；实机前后文件清单/哈希对比延期到开发结束。 |
| sidecar 不存在、被杀、签名失败、端口占满时 ZBrush 稳定并给出可操作错误 | 部分满足，实机延期 | kill/restart、端口冲突、缺失文件分支和错误文案已有自动化证据；宿主故障注入和签名阻止启动交由后续测试人员执行。 |
| Windows/macOS 下可执行文件启动、退出和重启 | Windows 开发构建满足，跨平台 Gate 未满足 | Windows ZBrush 2026.2.1.1 已由用户完成启动、退出和重启测试；当前重启后的 ZBrush 与 sidecar 进程也可见。macOS universal2、签名和宿主启动延期。 |
| OBJ 导入失败不会 ACK 或消费资产 | 自动化满足，实机延期 | storage/control 黑盒和 ZScript ACK 静态 guard 通过；真实 `Tool:Import`、`Mesh3DGet` 和颜色贴图验证交由后续测试人员执行。 |

## 4. Windows 2026.2.1.1 首轮实机记录

环境为 ZBrush `2026.2.1.1`、Windows NT `10.0.26200.0` x64、Intel64 Family 6 Model 183。
用户确认 `.zsc` 已加载，Rodin Bridge 面板和四个 Phase 3 按钮均可见。首轮点击时 Status
显示 `Sidecar status unavailable`，网页未打开；此结果只关闭“面板可加载”，不算 sidecar
宿主启动通过。

诊断确认安装的 sidecar 可直接执行；同一二进制用显式 session root 执行 `status` 时能启动、
选择 `61864`、生成状态投影并正常退出。ZScript 原启动命令约 266 字符，而官方 `StrMerge`
结果上限为 255 字符，因此命令在 `ShellExecute` 前已截断。修复版在 2026.1+ 不再传第二条
绝对路径，sidecar 从标准安装布局推导可写 root，并在 ZScript 侧对最终命令长度 fail closed。
该 root 固定对应 `<Asset Directory>/PluginData/RodinBridge/`，与 Maxon 文档定义的
`ZPLUGINDATA_RodinBridge/` 物理位置一致。
修复版 `.zsc` 与 release sidecar 尚待重新部署并由用户复测，不能把上述独立 CLI 结果记为
ZBrush 宿主启动通过。

第一次短命令复测仍显示 `Sidecar status unavailable`。已核对安装 `.zsc` 和 release
sidecar 哈希均与仓库产物一致；ZScript 调用后没有 sidecar 进程或输出目录。随后直接执行
同一安装二进制和同构参数，得到 `status=ready`、`public_port=61864`、完整状态投影及正常
shutdown，故 sidecar 本体已排除。第二次修正按 `ShellExecute` 的单命令语义移除 exe 首词
外层引号，同时保留参数值引号。复测确认 sidecar 启动、网页打开并通过测试端口连接，
实际状态投影持续写入 session `4396`；Status 仍 unavailable 的原因最终定位为 modern
output token 被错误传入 `FileNameResolvePath`。第三次修正直接保留
`ZPLUGINDATA_RodinBridge/` 前缀供 ZBrush 文件 API 展开，但复测仍无法读取投影。最终修正
不再解析目录或把未解析 token 直接传给 `FileExists`，而是先以 token、session 和单字符
文件名构造完整文件路径，再由 `FileNameResolvePath` 得到物理路径并移除该字符；Status、
Diagnostics 和 Import 共用由此得到的 session root。每次 CLI 调用前重新解析一次，避免
插件加载时状态目录尚未创建而固化错误路径。复测 session `4413` 中 sidecar 持续写出
`status=ready`，但 ZScript 仍无法通过 token 路径看到文件。为兼容该实机行为，最终增加
受标准安装布局约束的相对解析 fallback：只从只读 `RodinBridgeData/` 定位同一 Asset
Directory 的 `PluginData/RodinBridge/`，不向安装目录写入。最终复测确认 Open Rodin 行为
正常、网页通过测试端口连接，Status 能显示 `ready`。用户随后完成关闭 ZBrush、sidecar
退出及重新启动恢复的生命周期测试；当前重启后的 ZBrush 和 sidecar 均在运行。

当前仍未执行安装目录前后文件清单/哈希对比、颜色贴图成功应用、缺失或签名失败时的
ZBrush 稳定性测试。真实 `Tool:Import` 已执行，但导入成功探测尚待修正版 `.zsc` 复测。
本次实机复测确认导入目录中的 `RodinTexture.png` 已完整发布。首次修正了纹理标题处理，
随后 session `4370` 的复测进一步确认 OBJ 已被 ZBrush 导入，但插件仍提示无法验证，且贴图
例程没有执行。根因是 ZScript 把 `Mesh3DGet` 的返回状态误当作点数；按 ZBrush 2022 命令
基线改为输出变量后，导入前先选择内置 `Tool:PolyMesh3D` 作为可重复验证的基准。纹理标题
现在只在末字符确为句点时剥离，兼容不同版本的 `IGetTitle` 返回形式。源码和静态回归断言
已更新，但新的 `.zsc` 尚未由 ZBrush 2026.2.1 实机重新编译和复测，因此 OBJ/颜色贴图 Gate
仍保持 Retest，不能记为通过。
本轮运行自动化时，活动 ZBrush 进程占用 `61863`，因此无法同时预占 `61863-61872` 复跑
全端口耗尽用例；该用例须在关闭 ZBrush 后重跑。

session `4424` 的多轮生成复测保留了两个不同结果资产：第一份包含 PBR 贴图组，第二份
包含另一张 `shaded.png`，文件哈希不同，且 task/import 投影已经进入 `imported`/`none`。
第二轮模型仍显示第一轮贴图的根因因此定位在宿主选择：稳定导入目录每轮发布同名
`RodinTexture.<ext>`，旧 ZScript 通过 `PopUp:<title>` 选择时会在 Texture palette 的同名项
之间命中旧条目。修正后改为绑定本次导入产生的最新 palette 数值索引，不改变资产发布、
FIFO 或 ACK 语义。该源码修正尚待重新编译 `.zsc` 并在 ZBrush 2026.2.1 实机执行至少两轮
不同贴图的连续导入，因此颜色贴图 Gate 仍保持 Retest。

上一修正版在 session `4324` 的首轮复测中能把颜色贴图导入 Texture palette，但数值索引
不能直接写入 `Tool:Texture Map:TextureMap`，模型未显示贴图；task 仍被 ACK 为 `imported`，
说明该方案同时存在宿主绑定回归和颜色贴图失败后过早 ACK。当前修正恢复首轮已验证的
`PopUp:<title>` 绑定路径，同时让 sidecar 按数据库 asset ID 发布唯一贴图名称和固定
`texture.txt` 指针，避免多轮同名冲突。ZScript 还会验证指针只引用同一导入目录内的受限
文件名，并以 `Texture On` 作为颜色贴图最低成功信号；有贴图时该信号失败将执行
`fail-import` 而不是 ACK。新源码仍待重新构建 sidecar、编译 `.zsc` 并完成首轮及多轮实机
复测，因此该 Gate 继续保持 Retest。

session `5380` 的再次复测保留了两轮哈希不同的颜色贴图，但运行时没有发布 `texture.txt`
或唯一 `RodinTexture-<asset_id>.<ext>`。部署检查确认 `.zsc` 已更新，而安装 sidecar 仍是
上一构建：安装哈希为 `7A849E75270567CF086E2AB9ADF6B3FD13C48EAE0C1C47FA5F6380FA1F412886`，
新 release 哈希为 `D990D9A4D3ACABCB9F10C93A28B43DBD808034C56FCB1B06E4D3260A0D9E24BA`。
新 ZScript 的固定名兼容分支因此静默退回 `RodinTexture.png`，第二轮再次命中第一轮 palette
项并被 ACK。当前修正删除该回退；缺少 marker 时导入必须失败并保留资产，从而让半升级
显式暴露，而不是产生错误贴图和过早 ACK。完整唯一名称流程仍须在新 sidecar 与新 `.zsc`
同时部署后实机复测。

## 5. 延期和无法执行的验证

### 2026-09-20 macOS 2026.1.2 启动复测

Apple Silicon M4 / ZBrush 2026.1.2 上，GitHub Actions universal2 开发 sidecar 经用户放行
Gatekeeper 后可在 Terminal 成功执行 `status`，返回 `ok=1 public_port=61863`、空 inbox 和
`task_status=idle`。完全重启 ZBrush 后插件仍停留在 `Rodin Bridge is still starting`，且
Activity Monitor 中没有 `rodin-bridge` 进程，因此 sidecar 二进制、daemon 和端口已排除，
故障收敛到 ZScript `ShellExecute` 启动层，而不是 session 投影路径。

第一次修正把 macOS 命令改为以 `/usr/bin/env` 作为无空格首词，再直接 `exec` 已引用的
sidecar 路径。2026-09-20 后续实机复测确认，已安装 sidecar 仍可在 Terminal 手动运行，但
ZBrush 启动后 Activity Monitor 仍看不到 `rodin-bridge`，证明该间接启动方案同样失败。
实现因此改用后台 `.app` bundle。首次 bundle 复测确认，在 Terminal 中执行完整的
`/usr/bin/open -n -g <bundle> --args --host-version 2026.1.2 --session ... ensure` 能发布
`status=ready`；安装 `.zsc` 哈希和命令长度也正确。ZBrush 内点击 Status 时通过了 sidecar
存在和长度检查并进入 `ShellExecute` 分支，但仍未生成新的 session 目录。由于 Maxon 的
macOS `ShellExecute` 文档形式使用 `open ...`，宿主命令改为
`open -n -g <bundle> --args ...`，不再使用 Terminal 可执行但宿主未接受的绝对首词。
源码静态检查不能替代宿主结果；重新编译 `.zsc`、重新运行 GitHub Actions 并在同一 M4 /
ZBrush 2026.1.2 上确认启动、状态、退出和重启前，本项保持 Retest，Gate P3 仍未完全满足。
为区分 ZBrush 内的可见性和 `ShellExecute` 行为，ZScript 另提供不依赖 sidecar/session
目录的 `Launch Diagnostics` 内存投影。它只显示 bundle metadata/二进制探测、命令长度、
调用阶段和 ready marker，不记录绝对路径、session 标识或完整命令；该投影仍须随下一构建
在同一实机上复测。

随后实机投影仅 `ready_marker=0`，其余值为 `stage=shell_execute_returned`、
`adapter=macos-open`、`host_mode=session`、bundle metadata/二进制可见、命令长度合格且
`shell_execute=1`。这排除了 quarantine、执行位、安装可见性和 ZScript 分支；实现进一步
移除 `-n -g`，收敛为 Maxon 文档示例对应的 `open <bundle> --args ...`。若该最小形式仍不
创建 session，则不再继续排列 `open` 参数，而应设计新的 macOS 启动 adapter。

后续完整分层测试确认：直接二进制、Terminal `open <bundle> --args ...`、`open -n -g`、
签名、quarantine、universal2 架构和 session 状态投影均正常；只有从 ZBrush 发起时没有
进程、ready/error/crash 投影，相关计数均为零。为在修改生产 adapter 前取得宿主能力证据，
仓库新增独立手动探针 `tests/manual/macos-shell-execute-probe/`。首轮 M4 / ZBrush 2026.1.2
实测中，绝对 `touch` 和简单 `open <target>` 成功，TextEdit 实际打开；所有包含 sidecar
文件系统路径的 bundle/二进制形式均失败且命令长度低于 255，只有 bundle identifier 加
显式 root 成功写出 marker。这把候选 adapter 收敛为不含 app 绝对路径的 `open -n -b`。
探针进一步增加 bundle identifier 加正式 `--host-version --session` 的组合，用于验证官方
session root 推导。sidecar 测试继续使用故意未知的 `shell-probe` 命令，只写固定去敏错误
marker 后退出，不启动 daemon 或修改任务。用户在同一 M4 / ZBrush 2026.1.2 实机确认
`open_bundle_id=1` 和 `open_bundle_id_session=1`；显式 root 与正式 session 两种 marker 均真实
写出。因此生产 adapter 已按该证据改为
`open -n -b com.rodin.zbrush.bridge.sidecar --args ...`，并把诊断标识改为
`adapter=macos-bundle-id`。2026-09-21 已由 Windows ZBrush 2026.1.2 成功加载该 ASCII/CRLF
源码并重新生成仓库 `.zsc`；这只证明编译完成，不是 macOS 宿主证据。下一步仍须通过 Actions
生成 Developer ID 签名且已公证的 universal2 RC，并在同一 M4 宿主复测
ensure/status/shutdown/restart。bundle ID 还依赖 Launch Services 登记；全新账户及多个 ZBrush
版本含同标识副本时的选择结果尚未验证，因此本证据只关闭 adapter 候选选择，不关闭 Gate
P3/P7。

按 2026-08-25 用户决定，除已完成的 Windows 2026.2.1.1 启动/退出/重启生命周期外，
其余 Gate P3 实机测试统一延期到当前开发结束，并交由其他测试人员执行。延期不改变 Gate
状态，也不能作为支持声明的依据。用户同时明确批准这些 Deferred 项不阻塞 Phase 4
开发，因此后续对话可以开始 Phase 4 实现；该开发准入例外不等于 Gate P3 通过。

在延期证据补齐前，Phase 4 中依赖真实 OBJ 宿主导入、失败不消费、只读安装布局或 macOS
签名启动的行为必须保持实验性或未验证。后续自动化结果不能替代对应平台和 ZBrush 版本的
实机记录，也不能据此关闭 Gate P3、兼容矩阵或发布 Gate。

当前环境不是 macOS，无法验证 `ShellExecute` 启动签名 universal2 sidecar、退出、重启、
Gatekeeper 或 Rosetta/Apple Silicon 行为。开发二进制也不是 Phase 7 签名发布物，不能验证
真实签名失败路径。

Gate P3 只有在 Windows 和 macOS 的 ZBrush 中补齐上述可追溯记录后才能标记完全满足。

## 6. 实机 Gate 关闭记录要求

后续实机记录至少必须包含版本、OS/CPU、sidecar build ID、操作步骤、实际结果和日志/截图
引用，并逐项执行：

1. 从只读安装布局加载插件，确认实际 `ZBrushInfo` 输出路径与 sidecar session root 逐字一致，
   启动、正常退出、再次启动均成功且安装树无变化。
2. 分别模拟 sidecar 缺失、运行中被杀、OS 信任/签名阻止启动、`61863-61872` 全部占满，
   确认 ZBrush 不崩溃且 Status/Diagnostics 给出可执行的恢复建议。
3. 导入一份合法 OBJ，确认 Tool/SubTool/point 探测和颜色贴图行为；再导入损坏 OBJ，确认
   未发送 ACK、`import.ready` 被移除以解除导入锁、资产仍为 available 且同一资产可重试。
4. Windows 与 macOS 分别完成以上记录；macOS 必须使用目标签名 universal2 sidecar，
   分别记录 Intel 或 Apple Silicon 的实际执行架构，不能用交叉编译代替运行证据。

未填写的记录不是通过证据；本节清单本身不改变 Gate 状态。

## 7. 变更边界

- 未改变公开 WebSocket 字段、成功响应、事件集合或时序。
- `docs/PROTOCOL.md` 仅补齐 Phase 3 使用的 modern session root 推导、legacy `--root`、
  `open` 和 `status` 私有 CLI 契约。
- 未改变架构、支持矩阵、依赖方向、安装结构或用户数据迁移语义。
- 未新增生产依赖，SQLite schema 仍为版本 3。
- 未实现 Phase 4 的输入配置、Generate、Retry、Cancel、Clear、condition export 或完整业务 UI。
- 本次只记录 Phase 4 开发准入例外，不改变 Gate P3 条目、协议语义或发布验收标准。
