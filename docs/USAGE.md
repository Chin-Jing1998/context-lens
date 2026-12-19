---
author: Chin_Jing1998
last_modified_by: Chin_Jing1998
revision_date: 2026-12-19
---

# Context Lens 使用说明

Context Lens 默认在 Claude Code 的状态栏入口静默采集，并通过原生桌面悬浮球展示。Codex CLI 保持官方程序和原生指标，完整统计通过悬浮球或本地网页查看。主会话与其子代理分别累计。Windows 安装版、便携版、主题和发布签名见 [桌面应用](DESKTOP.md)。

## 独立桌面应用

在仓库执行：

```sh
cargo xtask build-macos-app --install
```

构建依赖 Rust 工具链（`rust-toolchain.toml`、`wasm32-unknown-unknown` 目标）与 `trunk`。应用采用纯 Rust 原生二进制与 Leptos WASM 详情页，无需外部 Node.js 运行时。应用声明的运行下限为 macOS 13.5：macOS 26+ 使用 `NSGlassEffectView`，旧系统使用标准磨砂材质。常规本地构建产物使用临时签名，未进行 Apple 公证。

应用默认安装至 `/Applications/Context Lens.app`，并配置 `~/Library/LaunchAgents/io.github.Chin-Jing1998.context-lens.plist` 登录监听，同时在 `~/.local/bin/context-lens` 建立命令行链接。打开或激活 Claude、Codex、Antigravity、Orca 及常见终端时，悬浮球自动显示。应用启用单实例锁，重复启动时自动唤起已有实例；更新时保留最近 3 份 LaunchAgent 备份。

- 圆球直径 56 pt，显示占用率与四档阈值进度环，处于受保护分支时显示外圈警示描边，客户端名称位于悬停提示中，拖动后自动吸附边缘并保存位置。
- 悬停或点击圆球展开直径 256 pt 的七扇区环形岛，覆盖上下文、用量、费用、命令行、技能、MCP 与运行七项视图。悬停扇区打开对应详情卡片，点击可保持展开。
- 详情卡片直接展示对应指标，高度随内容自适应并在屏幕可见区域内滚动。
- 移出环形岛和详情卡片后延迟收起，再次点击圆球或按 Escape 可关闭；也可使用全局快捷键 `Option+Shift+L` 切换显隐。
- 菜单栏图标支持在仅图标、上下文、费用、上下文与费用四种读数模式间切换，并提供展开、收起、隐藏／恢复、固定位置、全局快捷键开关、设置与退出。
- 切到无关应用时自动隐藏圆球与面板，下次进入支持应用时恢复圆球。手动隐藏保持到下一次进入支持应用，后台刷新不会撤销隐藏。
- 从菜单主动打开或恢复立即生效，下一次外部应用切换后继续按前台应用跟随。操作本应用窗口和菜单不会误判为离开支持应用。
- 收起与隐藏均保留展开状态和未保存的价格草稿；退出会停止应用内嵌的服务实例。
- 独立网页顶部显示当前活跃对话的标题和完整会话编号；桌面设置通过菜单栏或悬浮球右键菜单打开，包含主题、桌面、价格、HUD、诊断与更新六个页签。

自动定位优先使用前台窗口的会话编号或唯一对话标题，再结合前台进程归属、Claude 会话登记、Codex 会话文件与 Antigravity 数据库。前台窗口提供编号或标题时，同一应用内切换对话无需发送新消息，后台输出不会改变归属。终端提供当前目录或 TTY 时，候选会话进一步限定到该终端。重复标题、缺少标识及尚未产生本地记录的对话保持未知。

读取前台窗口标识需要 macOS 辅助功能权限。可在设置中的“桌面”或“诊断”页核对授权状态，并在系统设置的“隐私与安全性 > 辅助功能”中允许 Context Lens。应用仅读取导航标识与标题，不读取聊天正文；未授权时继续使用进程归属与明确交互记录定位。

停用登录监听：

```sh
launchctl bootout "gui/$(id -u)/io.github.Chin-Jing1998.context-lens"
mv ~/Library/LaunchAgents/io.github.Chin-Jing1998.context-lens.plist ~/Library/LaunchAgents/io.github.Chin-Jing1998.context-lens.plist.disabled
```

临时启动而不安装登录监听可执行 `context-lens desktop`。其他操作系统可使用 `serve` 网页和 `watch` 终端模式。

## Claude CLI 静默采集

插件安装方式见 [README.zh.md](../README.zh.md)。默认 `display.showTerminal: false`，终端不输出 Context Lens 状态信息，实时窗口、缓存和计数仍供悬浮球使用。

使用应用内或已安装的 `context-lens` 可执行文件配置 Claude Code 状态栏，安装器会自动备份原配置并迁移旧版脚本入口：

```sh
context-lens setup install --shell posix
```

后续 Claude 状态栏刷新时生效。需要终端兼容显示时，设置 `display.showTerminal: true`，再按需开启 `display.showLens` 显示完整统计；安装命令的 `--lens` 参数同时开启这两个选项。

Claude 分类优先使用当前压缩区间内的 `/context` 报告；没有报告时，对日志中的提示快照、工具定义、已加载指令、技能列表和 MCP 指令执行本地 tokenizer 计数。同一区间的新报告覆盖本地计数，加载内容发生变化时重新计算受影响分类。仅统计实际记录的加载内容，不按安装清单推断。压缩和真实模型切换会使旧分类失效，错误占位响应不参与计数。

界面仅显示正数分类，未知和零值条目隐藏，未能归属的实际占用保留为“未分类占用”。本地分类计数不改写客户端总占用，采集文件仅保存必要计数和标识，不保存提示词或工具定义。

## Codex CLI 与本地网页

```sh
context-lens codex -- --model YOUR_MODEL
context-lens list --client codex
context-lens watch --session codex:SESSION_ID
context-lens watch --session codex:SESSION_ID --once --json
context-lens serve --port 47831
```

`codex` 子命令按原样传递参数给官方 CLI，不创建 tmux 分区，也不修改 Codex 源码或用户配置。直接运行 `codex` 也可使用悬浮球。

本地网页默认地址为 `http://127.0.0.1:47831/`，通过 SSE（`/api/events`）接收本机文件监听推送，并在后台维持兜底同步。接口仅监听回环地址，拒绝跨站 Origin、无效 Host、路径形式的会话标识与无效价格。`watch` 无会话参数时显示选择器，按 `q` 或 `Ctrl+C` 退出。

## 统计口径

- 默认占比为已用 tokens / autocompact 预算，可切换模型窗口口径。配置在刷新时重读。Claude 环境、可观察的启动覆盖、模型及作用域设置，以及 Codex TOML/profile/运行时元数据均参与解析。
- `display.autoCompactWindow` 是显式 HUD 手动覆盖，优先于自动发现预算，删除后恢复跟随客户端设置；关闭自动压缩时使用模型窗口。
- 预算内缓冲按 `Free = max(预算 - 已用 - 缓冲, 0)` 计算，预算外预留仅在模型窗口视图显示，未知缓冲不按零计。
- 累计输入包含缓存读取与写入，推理输出包含在输出中。按响应 ID 去重，流式更新取每项最大值。
- 命中率按累计缓存读取 tokens 除以累计全部输入 tokens 计算，读取次数是缓存读取 tokens 大于零的去重请求数。
- 数字检查点保存在 `~/.config/context-lens/ledger/`，仅保留已观测的去重统计。

## 会话费用

会话费用按请求记录中的模型和 tokens 自动匹配 OpenAI、Anthropic、Google、DeepSeek、Xiaomi MiMo 和 Z.ai 官方 API 单价，单位为美元／百万 tokens。输入、输出、缓存读取、缓存写入分别计价，长上下文与服务档位使用对应费率；DeepSeek 按 UTC+8 请求时间与公共假日区分峰谷单价。

应用内置已核验价目表，后台定期从官方价格文档刷新，下载或解析失败时沿用上次有效数据。价格缓存位于 `~/.config/context-lens/official-prices-<provider>.json`，与用户自定义单价分开保存。

“设置 > 价格”自动填入当前会话模型的官方单价。修改并保存后，该模型使用自定义单价；未修改的官方价格继续自动更新。自定义价格优先于官方价格，`*` 为其他模型的统一单价。非 USD 币种使用自定义价格，不自动转换汇率。

自定义配置保存至 `~/.config/context-lens/config.json`，支持 `input`、`output`、`cacheRead`、`cacheWrite`、`cacheWrite5m`、`cacheWrite1h`，均以每百万 tokens 计价。可通过 `CONTEXT_LENS_HOME` 指定存储目录。

### 日期、工具及模型费用

费用卡片保留当前会话金额，并提供当天、本周、近 7 天、近 14 天、本月、本季度、本年与自定义日期。本周从查询时区的周一零点起算，自定义开始日和结束日均包含在内。

当期费用统计所选日期内的请求，累计费用统计截至结束日的请求。工具筛选同步作用于总计、模型费用和会话费用。没有活跃会话时仍可查询历史费用。

自动读取 Claude Code、Codex、Antigravity、OpenCode、MiMo Code、DeepSeek Harness 和 ZCode 的本地记录。SQLite 与 Zstandard（`.jsonl.zstd`）均由内嵌 Rust 库直接解析，无需外部命令行工具或 Node.js 运行时。

费用账本位于 `~/.config/context-lens/cost-history/`，仅保留工具、会话标识、标题、请求时间、模型和 token 计数。其他工具可写入 `cost-imports/` 统一计数文档，或通过本机 `POST /api/costs/import` 接入。统一文档采用 `version: 1` 和 `sessions` 数组，单次请求体上限 4 MiB。

## 验证

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask arch-check
cargo xtask build-macos-app
"desktop/build/Context Lens.app/Contents/MacOS/ContextLens" --self-test
codesign --verify --deep --strict "desktop/build/Context Lens.app"
```

CI 覆盖 Linux、macOS 与 Windows 的 Rust 测试、架构边界检查、WASM 前端构建、macOS 应用打包与 Windows 原生打包验证。更多说明见 [桌面应用](DESKTOP.md) 与 [上游同步说明](../UPSTREAM.md)。
