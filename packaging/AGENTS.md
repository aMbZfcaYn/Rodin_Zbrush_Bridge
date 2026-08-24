# Packaging Instructions

本文件适用于 `packaging/`，并补充仓库根目录规则。

- Windows 与 macOS 产物必须分开构建和发布；单个平台包不得携带另一平台的 sidecar。
- 发布包根必须直接对应 ZBrush `ZPlugs64` 布局，不得增加额外外层目录。
- 安装、升级和卸载必须保留用户配置以及未消费的 active/result/inbox 数据。
- Windows 发布需要 Authenticode；macOS 发布需要 universal2、Developer ID、hardened runtime、notarization 和 staple 的可追溯验证。
- 没有签名、公证和干净机器安装证据时，只能称为开发产物，不能称为可发布包。
- 禁止把源码 runtime、测试缓存、日志、数据库、token、本机路径或用户资产打入产物。
- 打包脚本不得成为插件运行时依赖。

