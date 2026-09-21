# macOS ShellExecute 实机探针

这个探针用于确认 ZBrush 在 macOS 上实际接受哪些 `ShellExecute` 命令形式。它与正式
Rodin Bridge 面板隔离，不修改数据库、任务或安装文件，也不启动 Rodin Bridge daemon。

探针把 `shell-probe` 作为故意未知的 sidecar 命令。只要 sidecar 真正启动、收到参数并成功
解析 root，它就会写入一个只含固定错误码的 `host/status/error.txt`，随后立即退出。marker
存在表示对应命令形式到达了 sidecar；不存在表示失败发生在 sidecar 执行或参数解析之前。

## 前置条件

- 使用包含 `RodinBridgeSidecar.app` 的同一次 GitHub Actions 构建安装
  `RodinBridge.zsc` 和 `RodinBridgeData`。
- 完成该开发包的 quarantine、执行位和签名检查。
- 关闭所有手动启动的 `rodin-bridge`，并确认没有正在生成或等待导入的任务。
- 探针只用于 macOS 实机，不要安装到正式发布环境。

## 安装和加载

1. 从 GitHub Actions 下载独立 artifact
   `RodinBridge-macOS-shell-probe-<commit>`。
2. 把 `RodinShellExecuteProbe.txt` 复制到当前 ZBrush 的 `ZStartup/ZPlugs64/`，使它与
   `RodinBridge.zsc` 和 `RodinBridgeData/` 同级。
3. 启动 ZBrush 2026.1.2。
4. 打开 `ZScript` palette，点击 `Load`，选择 `RodinShellExecuteProbe.txt`。
5. 打开 `ZPlugin > Rodin Shell Probe`。不需要编译 `.zsc`。

如果脚本不在 `ZPlugs64` 根目录，`RodinBridgeData/` 的相对路径将无法正确解析，测试结果
无效。

## 执行顺序

1. 点击 `Environment`。预期 M4 / ZBrush 2026.1.2 显示：

   ```text
   host_os=2
   host_version=2026.12
   bundle_info_visible=1
   binary_visible=1
   modern_marker_resolved=1
   ```

   `host_version` 的实际数字格式由 ZBrush 决定，不要求逐字等于示例，但必须代表 2026.1.2。

2. 点击 `Reset Results`。
3. 从 `1 Absolute Touch` 到 `9 Quoted Binary` 按顺序逐个点击。每次点击后等待至少两秒，
   再点击下一项。不要连续快速点击。
4. `2 Open TextEdit` 没有 marker；单独记录 TextEdit 是否出现在前台或 Dock。
5. 全部完成后等待两秒，点击 `Check Results`，拍摄或抄录完整九行结果。

`len=0` 表示该项未执行。所有非零长度都必须小于 255；脚本会拒绝提交更长的命令。

## 结果含义

| 字段 | 验证的行为 |
| --- | --- |
| `touch_absolute` | `ShellExecute` 能否运行绝对路径命令并传入一个带引号参数 |
| TextEdit 是否可见 | 官方文档所示的简单 `open <target>` 是否工作 |
| `open_current_session` | 正式插件当前的 `open <bundle> --args --host-version --session` 形式 |
| `open_explicit_root` | 保留 bundle 路径和参数，但移除 modern session root 推导 |
| `open_absolute_new` | Terminal 已验证的 `/usr/bin/open -n -g` 是否被 ZBrush 接受 |
| `open_bundle_id` | 不传含空格 app 路径、以 bundle identifier 加显式 root 定位是否工作 |
| `open_bundle_id_session` | bundle identifier 加正式 `--host-version --session` 参数和官方 session root 推导是否工作 |
| `env_binary` | `/usr/bin/env` 能否间接启动含空格路径的内部二进制 |
| `quoted_binary` | ZBrush 是否接受首字符为双引号的完整二进制命令 |

关键分支：

- `touch_absolute=0` 且 TextEdit 不可见：当前宿主的 `ShellExecute` 整体不可用或被系统策略阻止。
- `touch_absolute=1`、TextEdit 可见，但所有 sidecar 项为 `0`：问题集中在 bundle/二进制目标
  或 ZBrush 对长命令的处理。
- `open_explicit_root=1`、`open_current_session=0`：`--session` 参数或 modern root 推导存在差异。
- `open_bundle_id=1`、`open_bundle_id_session=0`：bundle-ID 启动可用，但 modern session 参数或
  官方 session root 推导仍有差异。
- `open_bundle_id_session=1`：生产所需的 bundle-ID modern-session adapter 已真实到达
  sidecar；仍需单独验证全新安装时 Launch Services 的 bundle 注册行为。
- `env_binary=1`：可以采用 `/usr/bin/env` 直接二进制 adapter 候选方案。
- 只有 `open_absolute_new=1`：ZBrush 需要绝对 `open` 路径或强制新实例选项。
- 任一 sidecar 项为 `1`：该命令已真实到达 sidecar，不是仅有 `ShellExecute` 返回。

## 回传内容

只需回传以下内容，不要发送绝对路径或 session ID：

```text
Environment 显示内容
TextEdit visible=yes/no
Check Results 显示内容
```

## 清理

再次点击 `Reset Results` 会删除所有 marker 文件，但保留少量空测试目录。退出 ZBrush 后删除
`ZPlugs64/RodinShellExecuteProbe.txt` 即可卸载探针。空目录不包含 token、任务或用户资产，
可以保留；探针不会删除正式 Rodin Bridge 数据。
