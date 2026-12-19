# Changelog

All notable changes to Context Lens are documented in this file. Earlier Claude HUD history is retained below.

## [0.15.0] - 2026-12-19

### 纯 Rust 全栈重构与架构升级

- 使用纯 Rust Cargo Workspace（`lens-types`、`lens-hud-core`、`lens-hud-runtime`、`lens-core`、`lens-web`、`lens-server`、`lens-cli`、`lens-desktop`、`xtask`）与 Leptos 0.8 WASM 前端完整重写桌面端、CLI、回环 HTTP 服务与多客户端采集引擎，彻底移除 Node.js、Electron、Swift、PowerShell 与旧版脚本依赖，仅保留单个原生应用与统一 `context-lens` 可执行文件。
- 桌面悬浮球与 Web 界面接入上游 HUD 能力：支持四段用量阈值（`usageCautionThreshold`、`usageWarningThreshold`、`usageCriticalThreshold`）、受保护分支告警（悬浮球红边指示与界面标签）、上一轮词元统计、运行中子代理与工作流计数，并在设置窗口新增终端 HUD 配置编辑器（`GET/POST /api/hud-config`，自动校验键值并拒绝经 HTTP 修改外部文件路径，支持撤销上次保存）与系统诊断面板（`GET /api/diagnostics`）。
- 细化多客户端活动状态与遥测对齐：新增 `rejected`（已拒绝）活动状态以区分用户拒绝授权与真实执行失败，覆盖 Claude Code、Codex 与 Antigravity，并在三类原生客户端间对齐上一轮词元及运行中子代理和工作流统计，同时修复 AGY 与 Codex 的 MCP 及技能调用恢复与明细加载。
- 强化桌面端运行机制与交互：新增基于 `flock` 与 `NSDistributedNotificationCenter` 的单实例互斥锁与二次启动唤醒、基于 macOS 原生 `FSEventStream` 文件监听的 `GET /api/events` SSE 事件驱动刷新、`Option+Shift+L` 全局快捷键（Carbon `RegisterEventHotKey`）、macOS 菜单栏实时读数（支持在仅图标、上下文、费用、上下文与费用间切换），并修复 macOS 右键菜单重入与环形岛事件分发。
- 修复 macOS 发布剥离链路与启动项维护：关闭 Cargo 发布阶段对损坏 `rust-objcopy` 的调用，改为在签名打包前通过 `/usr/bin/strip -x` 剥离 `ContextLens` 与 `context-lens` 符号，安装 LaunchAgent 时自动清理历史备份仅保留最新 3 份；同步修复 Linux 与 Windows 跨平台条件编译与 GDI 类型校验。

### 上游同步

- 合入 Claude HUD `v0.15.4` 至 `v0.23.0`（`34bd955`）并完成纯 Rust 移植：新增 `gitStatus.protectedBranches` 受保护分支告警、`display.showLastTurnTokens` 上一轮词元统计、`display.showAgentCount` 与 `display.showWorkflowCount` 运行中子代理和工作流计数、`display.promptCacheFormat` 相对过期时间显示、`display.usageCautionThreshold` / `usageWarningThreshold` / `usageCriticalThreshold` 与 `colors.usageCaution` 用量阈值分层、巴西葡萄牙语（`pt-BR`）界面文本、`compactions` 排序定位，以及紧凑行分段排序、运行中 `Bash` 命令截断、分叉会话 `task-notification` 完结识别、拒绝授权的 MCP 调用错误状态隔离、多用量窗口 `5h` 标签、`contextValue: "both"` 跨压缩窗口分母保护与 `⏱` 单空格排版修复。

## [0.14.5] - 2026-12-12

### 修复

- 适配 Orca 1.4.305 为 Antigravity 会话创建的独立目录，恢复模型、上下文用量、请求次数、费用和 MCP 调用统计。主会话与各级子会话按归属汇总，迁移前后的重复请求只计一次。
- 补充 GPT-6.3 Astra 计价，适配 OpenAI 的 Batch、Flex 分表和 GPT-6.2 Ultrafast 费率切换规则。更新 Gemini 文本价格时跳过实时音频模型 Gemini 4 Live。
- 修复 Codex 对话取消后计时仍在继续的问题。首轮在上报用量前取消时，保留已记录的上下文窗口容量。

## [0.14.4] - 2026-12-05

### 修复

- 修复 Antigravity 清理会话历史步骤后，MCP 调用次数减少或显示为零的问题。Context Lens 会从同一会话的转录中恢复已执行的调用、成功或失败状态以及已记录的耗时，适用于 Orca 中的 AGY 对话。
- 同一次调用在数据库和转录中只计一次。历史转录不足以确认全部调用时，面板显示已确认的次数下限，无法确认任何调用时显示 `—`。

## [0.14.3] - 2026-11-21

### 修复

- 使用 `orca worktree activate` 切换本机工作区后，悬浮球会跟随该工作区选中的 Claude Code 或 AGY 对话，自动更新上下文和费用。工作区执行主机字段为空时，按选中的标签组和标签核对会话归属。
- macOS 悬浮球首次汇总长对话及子代理时可等待快照读取完成。切换对话时会取消旧请求，避免迟到的数据覆盖当前读数。

## [0.14.2] - 2026-11-21

### 会话与悬浮球

- macOS 和 Windows 现在按 Orca 当前工作区、选中的聊天或终端窗格跟随会话。切换对话时，之前的请求即使稍后返回，也不会覆盖当前读数。
- 悬浮球优先显示上下文占用率。只有已用 token 时直接显示数量，悬停或展开可查看模型、窗口剩余量和距自动压缩的余量。
- Antigravity 支持从会话数据库或同一会话的转录读取用量，迁移前后的重复请求只计一次。Windows 支持通过进程持有的会话锁定位 AGY 终端。

### 第三方模型费用

- 修复 Claude Code 经 `codex/` 路由使用 GPT 模型时的缺价问题。完整路由的自定义单价优先，费用岛、逐请求明细和历史汇总使用相同的计价规则。

## [0.14.1] - 2026-11-20

### 新增

- 费用累计查询支持按会话查看，使用真实会话标题。逐请求账单展示输入、输出、缓存读取、缓存写入和推理 Token 分项。
- 用量页显示 Codex、Antigravity CLI 和 Claude Code 已上报的订阅额度与重置时间。
- 会话页补充可用的工作区、Git、Hook、停止检查、文件和任务记录。

### 修复

- 改善 macOS Antigravity 桌面端的前台对话识别，对话页焦点可在窗口控件短暂不可读时辅助确认会话。
- 支持在 Orca 中识别经启动参数显式恢复的本机 Codex 会话，切换标签页后按实际选中的终端更新。
- macOS 悬浮球右键先收起环形岛，再在屏幕可用区域内弹出原生菜单。

## [0.14.0] - 2026-11-19

### 新增

- 接入 macOS Antigravity 桌面端与 agy CLI，支持前台会话跟随、上下文分类、MCP、命令行和技能活动。
- 更新 OpenAI、Anthropic、Google、DeepSeek、MiMo 和 Z.AI 的模型定价，保留自定义单价的优先级。

### 修复

- 修复 Claude Code 桌面端和 Codex 使用第三方模型时的会话识别与用量显示。模型窗口容量缺失时，详情仍显示已获取的 token 数。
- 输入总量包含未缓存输入、缓存读取与缓存写入，各分项独立显示，计价按相应单价计算。
- 修复设置窗口切换时逐步缩小的问题，以及 macOS 详情页首次点击失效的问题。

### 上游同步

- 合入 Claude HUD v0.15.3 的终端隔离渲染、HUD 诊断、启动目录显示和周费用周期选项。
- 状态栏默认静默采集，终端 HUD 使用 Node.js 22.18 或更新版本。桌面安装包自带运行环境。

## [0.13.0] - 2026-10-25

### 新增
- 合并 Claude HUD 主分支至 `3bb6835`，支持词元与费用自定义排列、子代理推理强度和会话日志增量读取。
- Claude Desktop 本地会话映射与前台对话跟随，支持 code、epitaxy 路由并拒绝歧义匹配。
- Gemini Standard 按请求日期计价，空单价配置不再遮蔽官方单价。
- GitHub Actions 保存 macOS 应用 ZIP、Windows 安装版与便携版及各自的 SHA-256 校验文件。

### 修复
- Claude 主读数采用当前会话窗口占用率，缺少可靠数据时保持未知；压缩预算不改变窗口分母。
- macOS 悬浮球拖动时收起展开窗口，吸附完成后保存位置，旧动画不能覆盖后续拖动。
- 接入上游 Git 配置命令防护、并发费用记账、任务删除状态、重放工具记录过滤与 Unicode 截断修复。
- 自定义词元排列继续遵守 Context Lens 的显式隐藏设置。
- Windows 内置 Electron 更新至 44.9.3，并更新受安全公告影响的 brace-expansion、fast-uri 和 undici 构建依赖。

## Claude HUD [0.13.0] - 2026-10-24

### Added
- `cost` can now be placed in `elementOrder`. Listed there, the cost segment leaves the first line and becomes its own element, so a `display.mergeGroups` group can show it beside context and usage. Left out (the default), it stays on the first line as before (#827, #828).

### Fixed
- Tasks deleted with `TaskUpdate` no longer count toward todo progress (#826).

## Claude HUD [0.12.1] - 2026-10-21

### Fixed
- Recent Claude Code versions log `api-request-blob` lines that repeat earlier tool calls. These no longer make finished tools show as running, count tasks twice, or reset agents to `(<1s)` (#820, #821).
- Truncated labels (todos, agent descriptions, tool names, file paths, skill and MCP names, added dirs, `--extra-cmd` and external usage labels) no longer cut an emoji or accented letter in half (#822, #823).

## Claude HUD [0.12.0] - 2026-10-19

### Added
- `display.showAgentEffort` option to show each subagent's reasoning effort next to its model in the agents line, e.g. `◐ code-reviewer [haiku-4.5 ◔ medium]`, read from the subagent's own transcript (#815).

### Fixed
- Options that read the transcript (tools, agents, todos, config counts, session tokens, and others) no longer reread the whole file on every render. Each run picks up where the last left off, so a long session's HUD no longer slows down and then disappears once the transcript reaches hundreds of MB (#816).

## Claude HUD [0.11.3] - 2026-10-16

### Fixed
- Background agents whose completion notice is logged as a queued command (seen in forked or resumed sessions) no longer stay `◐` running after they finish (#810).

## Claude HUD [0.11.2] - 2026-10-13

### Fixed
- The context bar no longer drops to 0% mid-response behind gateways that write all-zero usage for thinking blocks; it keeps the last real size (#809).

## Claude HUD [0.11.1] - 2026-10-12

### Security
- Git status no longer runs commands that a repository's own config names. A directory whose `.git/config` (or a file it includes, or a submodule's config) set `core.fsmonitor` or a filter driver could run any command as you on every render ([GHSA-fq7j-8hxj-jfqh](https://github.com/jarrodwatts/claude-hud/security/advisories/GHSA-fq7j-8hxj-jfqh)). Filters from your global or system config, such as git-lfs, still run.

### Changed
- Uncommitted changes inside a submodule no longer mark the repository dirty; a submodule moved to a new commit still does.

## Claude HUD [0.11.0] - 2026-10-12

### Added
- A `sessionTokens` element, so `elementOrder`, `display.mergeGroups`, and `display.rightAlign` can place the `display.showSessionTokens` summary, for example on the first line. It isn't in the default order: left out, the summary keeps its own last line (#808).

### Fixed
- Fork agents whose completion notice has no `<tool-use-id>` no longer stay `◐` running after they finish (#798, #799).
- Input that stalls partway through stdin no longer keeps the HUD waiting until Claude Code closes the pipe (#801, #805).
- Two sessions updating the daily and weekly cost ledger at the same moment no longer drop one session's baseline (#800, #802).
- Line diffs come from `git diff-index`, which never writes the index, so a timed-out render can't leave `.git/index.lock` behind. `--no-optional-locks` didn't stop `git diff` from writing it (#807).
- A folder name containing ` │ ` no longer leaves the project link open over the rest of the HUD when line 1 wraps.
- macOS download instructions identify the v0.11.0 ad-hoc signature and first-launch requirement. Distribution builds support Developer ID signing, Apple notarization, ticket stapling and Gatekeeper verification.

## [0.11.0] - 2026-10-08

### Added
- Nine fixed desktop themes and seven islands for context, usage, costs, commands, skills, MCP and session runtime.
- Parsed Claude context attachments, message breakdowns, compactions, hooks, files, tasks and linked agents; paged details retain the existing accounting boundaries.
- Separate current-session, cumulative-query and per-request cost pages; unused models and absent categories are hidden.
- GitHub stable-release checks in Settings, pinned to Chin-Jing1998/context-lens.
- A shared application icon, a standalone macOS app and Windows 10+ x64 setup and portable executables.
- Windows foreground tracking, process-parent matching, Claude live-session registration and explicit resumed-session matching.

### Fixed
- Floating-ball percentage alignment and click feedback preserve ring and glyph geometry.
- Island label spacing, auto-hiding scrollbars, content-sized session details and theme gallery sizing.
- Old session responses cannot overwrite a newly selected session; foreground recognition reports native permission and refresh states.

## [0.10.0] - 2026-10-01

This release is a rewrite for simplicity, with the same options (except `display.showDiskUsage`, below) in about half the source and a quarter of the test code. It needs Claude Code v2.1.260 or later.

### Changed
- Read `version`, `cost`, `prompt_cache`, `session_name`, `output_style`, and `workspace.repo` from Claude Code's stdin instead of deriving them.
- The prompt-cache expiry and hit rate come from Claude Code's `prompt_cache`, so the expiry no longer reads `expired` while the cache is warm.
- `display.showCost` shows Claude Code's own cost; the local pricing-table estimate is removed.
- Context percentage always follows Claude Code's `used_percentage`, falling back to the last request's size in the transcript when Claude Code reports none. `display.autocompactBuffer` and `display.promptCacheTtlSeconds` no longer exist.
- Session duration is Claude Code's running time for the session.
- Git status comes from one `git status --porcelain=v2` call, down from four or five, and the branch link comes from `workspace.repo`. A repository with no commits now shows its branch.
- The compact layout gains expanded's branch link and push-threshold colours, and `display.timeFormat: "elapsed"` now works there.
- `/claude-hud:setup` installs a small launcher and writes `settings.json` with a helper script instead of hand-built shell commands. Existing setups keep working; re-run setup to switch. It asks nothing unless it would replace another status line; customize afterwards by asking Claude or with `/claude-hud:configure`. A `refreshInterval` you set yourself is kept.
- `/claude-hud:configure` asks one short set of questions and previews the diff.
- The default HUD no longer parses the transcript, runs `claude --version`, or keeps context or transcript caches on disk.

### Removed
- `display.showDiskUsage`. OS gauges are out of scope; show free disk space with `--extra-cmd` instead. Unknown config keys are ignored, so a config that still sets it keeps working without the segment (#796).

### Fixed
- The macOS memory reading no longer blocks the rest of the render.
- The daily cost ledger no longer throws on a non-string `session_id`.

### Security
- Sanitize the output style, tool names, tool targets (paths, Grep patterns, Bash commands), todo text, and the model name before display. They reached the terminal raw.
- `/claude-hud:setup` writes `settings.json` through a dotfiles symlink and keeps its permissions.

## [0.9.0] - 2026-10-01

### Added
- `gitStatus.showWorktree` option to show the linked worktree name after the branch, e.g. `git:(feat/x) ⎇ feat-x`, read from stdin `workspace.git_worktree` (#780).
- `display.usagePace` option to colour usage windows amber or red, marked `▲`, when they are on track to run out before they reset (#779).
- `display.skillsMaxVisible` option to control how many skill names the skills line shows before `+N more`; `0` means unlimited, default stays 4 (#739).
- `display.showWeeklyCost` option to show spend since the weekly quota window opened (`Week $123.45`), from the same ledger as `showDailyCost`; subscribers only (#762).
- `display.showDailyCost` option to show today's cumulative spend across sessions (`Today $12.34`), accumulated from the native stdin `cost.total_cost_usd` into a per-day ledger that resets at local midnight (#695).
- `display.showCacheHitRate` option to show the session's prompt-cache hit rate as `Cache hit X%` (#741).
- Expand a leading `~` and `${VAR}` in `display.externalUsagePath` and `display.externalUsageWritePath` (#760).
- `display.showModelScopedUsage` option to hide the per-model weekly windows (e.g. Fable) while keeping the 5h/7d windows (#728).

### Fixed
- Read `.claude.json` from inside `CLAUDE_CONFIG_DIR` when it is set, as Claude Code does, so `showAuth`, `showAuthUser`, and MCP counts work with a custom config directory (#776).
- Refresh the prompt-cache clock when a request starts rather than when its response arrives, ignoring client-side slash command records, interrupt markers, and subagent requests (#719).
- Treat Agent `tool_result` payloads with `isAsync` or `status: async_launched` as background so the agents line stays up until the task-notification (#734).
- Pass `--no-optional-locks` on `git diff --numstat` so a timed-out statusline poll cannot leave `.git/index.lock` behind (#726).
- Render the prompt-cache clock as `until <time>` so the value reads as expiry, not write time (#727).
- Price 1-hour prompt-cache writes at 2x input instead of 1.25x in the local cost estimate (#758).
- Show the running session's Claude Code version from stdin, falling back to `claude --version`, so `CC v…` no longer sticks when `claude` is a wrapper script (#753).
- Keep the context cache fresh when Claude Code reports `used_percentage: 0` while `current_usage` already holds real tokens, so a later empty frame no longer restores a stale percentage (#743).
- Show the latest response's output speed from the API time it added instead of diffing tokens against wall-clock time between renders (#772).
- Launch the Windows + Git Bash statusline through the `cmd.exe` launcher so a statusLine shell killed mid-spawn can no longer strand a suspended `node.exe`; re-run `/claude-hud:setup` to pick it up (#748).
- Ignore `<synthetic>` assistant records when tracking the transcript model (#774).
- Show Claude Code's generated `ai-title` as the session name when the session was never renamed (#754).
- Decode every C-style escape git uses in quoted porcelain paths (#765).
- Count unmerged (`UU`, `UA`) paths in git file stats (#763).
- Translate the elapsed usage-window suffix (#768).

### Security
- Exit quietly when the setup command cannot resolve the plugin directory instead of running `dist/index.js` relative to the current project; re-run `/claude-hud:setup` to pick it up (#759).
- Sanitize session names before display (#754).
- Validate and read config files through a single file descriptor so a file swapped between the checks cannot bypass them (#732).

### Dependencies
- Update the development-only `@types/node` package from 26.2.0 to 26.6.2 (#775).

### Docs
- Document the HUD scope bar in `CONTRIBUTING.md` (#738).
- Add the ten missing config options and the absolute-path caveat for `display.externalUsagePath` to `README.zh.md` (#730).

## [0.8.0] - 2026-08-18

### Added
- Load optional per-config-directory overrides from `$CLAUDE_CONFIG_DIR/claude-hud.json` while preserving shared plugin settings (#714).
- `display.effortFormat` option (`full` | `symbol` | `text`) to render the effort indicator as symbol only or level text only; `full` keeps the current output (#691).

### Security
- Bound config file size and nesting, reject symlinked or prototype-sensitive config input, and sanitize terminal-bound config labels (#714).

## [0.7.2] - 2026-08-17

### Fixed
- Anchor prompt-cache expiry to the main-session request, ignore subagent cache writes, and detect 5-minute or 1-hour cache tiers while preserving the configured fallback (#702).

### Security
- Bound transcript request identifiers before grouping prompt-cache writes (#702).

### Dependencies
- Update the development-only `@types/node` package from 26.1.2 to 26.2.0 (#711).

## [0.7.1] - 2026-08-11

### Fixed
- Remove completed agents on the next HUD refresh after one minute and keep completed history from displacing running agents (#704).

### Security
- Sanitize, validate, and bound agent labels before terminal output (#704).

## [0.7.0] - 2026-08-07

### Added
- Read bounded model-scoped usage windows from an optional external snapshot while preserving explicit empty stdin snapshots (#690).
- Configure wall-clock hour cycles and optional seconds without changing the locale-driven default (#692).
- Right-align an ordered suffix of merged expanded rows with `display.rightAlign` (#693).
- Price Claude Opus 5, Sonnet 5, and Fable 5 in local cost estimates, including Sonnet's time-limited introductory rate (#694).
- Detect the official MiniMax Anthropic-compatible endpoints and estimate MiniMax M2.7 token/cache cost without guessing MiniMax M3's request-tier pricing (#696).
- Surface bounded MCP server failures when MCP activity or config counts are enabled, clearing a failure after a later successful result (#699).
- Cache derived opt-in authentication labels against the source profile identity (#700).

### Fixed
- Prevent short-lived Windows statusline processes from orphaning their owned Git process trees, with bounded output, timeouts, and non-interactive read-only Git behavior (#703).
- Silence `/dev/tty` probe failures during setup command execution (#686).
- Treat Unicode variation selectors as zero-width in terminal-cell calculations (#687).
- Count completed and progressive assistant token records after zero-value transcript placeholders (#698).
- Preserve configured element order in right-aligned rows and cap hostile terminal/config widths (#693).

### Security
- Sanitize, bound, cache-version, and opt-in MCP error names before terminal rendering (#699).
- Validate and version derived-auth cache entries, reject symlink/oversized reads, use private permissions, and write through unique exclusive temporary files (#700).

### Dependencies
- Update the development-only `@types/node` package from 26.1.1 to 26.1.2 (#697).

## [0.6.0] - 2026-07-20

### Added
- Support `pathLevels: "full"` to show the entire absolute working directory in the project badge, instead of being capped at the last 3 segments (#678).
- Allow users to reorder visible first-line segments with `projectLineOrder` while preserving the existing default output (#680).

### Fixed
- Show each agent's resolved runtime model when the launch input omits a model alias, while preserving unknown and provider-qualified model identifiers (#679).

### Security
- Keep full working-directory paths terminal-safe across compact, expanded, and reordered layouts by stripping control and bidirectional characters before rendering (#678, #680).

## [0.5.1] - 2026-07-17

### Fixed
- Align context, usage, and opt-in memory progress bars by terminal cell width in CJK locales, including merged and narrow layouts (#673).

## [0.5.0] - 2026-07-16

### Added
- Render bounded model-scoped weekly usage windows from Claude Code statusline input in expanded and compact layouts, including remaining-value, reset-time, threshold, and custom-color modes (#669).

### Security
- Sanitize and bound model-scoped usage labels and values before terminal rendering, and keep scoped-only input from overwriting shared external usage snapshots (#669).
- Clean compiled output before every build and enforce source-to-artifact parity so removed modules cannot remain in release packages (#670).

## [0.4.2] - 2026-07-15

### Fixed
- Show a useful git ref for detached HEAD sessions by preferring exact tags and falling back to a linked short commit label (#664).
- Preserve slash-separated branch names in GitHub branch links so clicking the HUD branch opens the expected remote branch (#664).
- Allow opt-in `--extra-cmd` hooks to use the last non-empty line of sanitized plain-text output in addition to JSON labels (#664).
- Strip control and bidirectional characters from Git refs in compact rendering (#664).

## [0.4.1] - 2026-07-14

### Fixed
- Restore the default 80% weekly-usage threshold when the setting is omitted or invalid, preventing the weekly segment from appearing at 0% while preserving the existing usage and environment defaults (#662).

## [0.4.0] - 2026-07-13

### Added
- Add opt-in routed-provider cost display for Bedrock and Vertex sessions, with explicit native-versus-estimated labeling (#648).
- Add opt-in authentication method and account display with terminal-safe truncation and active API-key precedence (#652).
- Add Traditional Chinese (`zh-Hant` / `zh-TW`) across configuration, onboarding, and rendered labels (#645).
- Add opt-in transcript and automatic model-source modes for proxy users, with bounded terminal-safe model labels (#643).

### Changed
- Show ultracode sessions as `ultracode(xhigh)` from transcript attachment and `/effort` signals (#640).
- Move locale-specific time layout into named interpolation patterns so translations control word order and spacing (#647).
- Keep effort suffixes attached to model names and enforce opt-in render guards consistently (#650).

### Fixed
- Deduplicate repeated assistant usage by bounded message IDs while preserving the idless transcript fallback (#646).
- Show cache creation and cache read tokens in compact session-token summaries (#653).
- Count symlinked rule files and directories with cycle-safe, bounded traversal and cache invalidation (#644).
- Handle non-ASCII checkout paths correctly in direct-entrypoint tests (#655).

### Removed
- Drop the `ps`-based parent-process `--effort` fallback (#471); the effort label now comes solely from Claude Code's stdin, which carries the level directly.

### Dependencies
- Bump `@types/node` from 25.9.3 to 26.1.1 (#657).
- Bump TypeScript from 6.0.3 to 7.0.2 (#656).

## [0.3.0] - 2026-06-19

### Added
- Add `display.showProvider` and `display.providerName` so custom proxy users can optionally show provider labels before the model name in compact and expanded layouts (#629).

### Changed
- Extract shared model badge formatting so compact and expanded layouts keep provider labels and effort suffixes consistent (#629).

### Fixed
- Harden and document external usage snapshot read paths as absolute-only, with focused regression coverage for relative-path rejection (#637).
- Add regression coverage for private `speed-cache` directory and cache file permissions introduced by the cache hardening work (#637).

## [0.2.1] - 2026-06-18

### Fixed
- Require explicit `CLAUDE_HUD_ALLOW_EXTRA_CMD` opt-in before running `--extra-cmd`, and document the local command trust boundary (#619).
- Merge missing seven-day usage from a configured external snapshot when stdin only supplies the five-hour usage window (#617).
- Correct Opus 4.5+ local cost estimates to the current standard Anthropic rate while keeping older Opus 4.0/4.1 pricing unchanged (#625).

## [0.2.0] - 2026-06-15

### Added
- Add opt-in session compaction count display from reliable transcript `compact_boundary` entries (#609).
- Add `CLAUDE_HUD_DISABLE` as a per-session environment kill switch that exits before stdin, transcript, config, or git work (#610).

### Changed
- Sync `/claude-hud:configure` documentation with current display options, including compaction count, Skills, MCP, prompt cache, memory, cost, and reset-label controls (#613).

### Dependencies
- Bump `@types/node` from 25.9.2 to 25.9.3 (#614).

## [0.1.1] - 2026-06-09

### Added
- Add default-off Skills and MCP activity lines, with sanitized active names and Skill-tool suppression when the Skills line is enabled (#527, #595).
- Add optional advisor model display with sanitized transcript-derived and override labels (#573).
- Add `display.autoCompactWindow` support for context denominator calculations, including token-display denominator handling (#589).

### Fixed
- Render external `balance_label` values alongside stdin `rate_limits` instead of treating them as mutually exclusive (#598, #599).
- Preserve inherited terminal width in setup-generated statusline commands before probing `/dev/tty`, fixing narrow-pane wrapping/flicker in terminals without a controlling TTY (#581).
- Use a lightweight Windows Node launcher for PowerShell/cmd setup instead of a PowerShell wrapper on every statusline refresh, reducing Windows render-time overhead while preserving update discovery (#555).
- Collapse whitespace in multiline Bash tool targets before truncation so the tools line stays single-line (#594).
- Harden advisor, Skills, and MCP labels against control characters, terminal escapes, bidi controls, and oversized activity names (#573, #595).
- Validate `autoCompactWindow` as an integer before using it in context calculations (#589).

### Changed
- Clarify in release docs that `.claude-plugin/plugin.json` is the Claude Code update/cache version source (#591).

### Dependencies
- Bump `@types/node` from 25.9.1 to 25.9.2 (#593).
- Refresh the lockfile to clear the transitive `brace-expansion` audit advisory.

## [0.1.0] - 2026-06-03

### Added
- Effort-level display in the model bracket (#471).
- Native stdin `cost.total_cost_usd` support, external usage snapshot fallback, prompt-cache countdown, and optional JSON snapshots for stdin `rate_limits` (#381, #477, #478, #570).
- Vertex AI provider detection with cost estimation disabled for Vertex sessions (#479).
- Usage display controls for reset labels, absolute/relative reset times, compact display, remaining mode, elapsed/percentage mode, and third-party balance labels (#415, #421, #433, #536, #541, #572).
- Layout and configuration controls for expanded merge groups, wrapped branch display, terminal width fallbacks, `/add-dir` workspace directories, progress bar colors, tool name wrapping/truncation, and custom line placement (#474, #476, #501, #502, #505, #571, #575).
- Session start date, last response timestamp, and Skill tool target display (#497, #537).

### Changed
- Setup is more defensive around marketplace install paths, Windows runtime guidance, Git Bash/MSYS routing, existing statusline backups, and PowerShell wrapper generation (#399, #473, #532, #538, #546, #567).
- Rendering now handles narrow terminals, unknown terminal widths, CJK ambiguous-width glyphs, branch links, progress-label padding, OSC 8 hyperlinks, and tool wrapping more consistently (#427, #439, #443, #489, #509, #518, #561, #571).
- Chinese documentation was added and later synced with the English README (#435, #557).

### Fixed
- Bounded stdin reads to prevent statusline hangs (#378).
- Context and cache behavior for initial zero-percent frames, post-compact resets, live zero-percent usage, nonzero token totals with zero usage, and fallback todo rendering (#430, #460, #492, #508, #579).
- Transcript and task state handling for default subagent labels, duplicate-content `TodoWrite` task IDs, background-agent timing, stale transcript agent caches, and adjacent session usage deduplication (#455, #456, #515, #560, #579).
- Git and render correctness for renamed files, quoted arrow filenames, Unicode paths, line diffs, and OSC link truncation (#451, #543, #561).
- Platform-specific behavior for Bedrock provider labels, Linux memory parsing, Windows console flashes, unsafe progress-bar code points, and PowerShell setup output (#468, #523, #567).
- Speed and cost display edge cases, including native cost fallback, speed cache scoping, short-window accumulation, Claude Haiku 4.x pricing, enterprise aliases, and effort schema changes (#440, #453, #486, #491, #496).
- Windows + PowerShell `/claude-hud:setup` now writes a `statusline.ps1` wrapper with a guarded width fallback and corrected version-directory glob (#521).
- Added Windows PowerShell 5.1 guidance for writing `settings.json` without a UTF-8 BOM.

### Dependencies
- Bumped TypeScript and `@types/node` development dependencies across the 0.1.0 cycle (#383, #426, #465, #533, #554, #565).

## [0.0.12] - 2026-04-04

### Added
- Chinese (`zh`) HUD labels as an explicit opt-in, while keeping English as the default.
- Guided language selection in `/claude-hud:configure` so users can choose English or Chinese without hand-editing JSON.
- Offline estimated session cost display via `display.showCost` for known Anthropic model families, derived from local transcript token usage only.
- Session token totals, output-style display, git push count threshold coloring, configurable model badge formatting, and a custom model override.
- Git file diff rendering with per-file and total line deltas, plus clickable OSC 8 file links where supported.

### Changed
- Usage display now relies only on Claude Code's official stdin `rate_limits` fields. Background OAuth usage polling, related cache/lock behavior, and credential-derived subscriber plan labels were removed.
- Setup and configure flows now better support simple onboarding: Windows setup prefers Node.js guidance, the GitHub star prompt includes `gh` compatibility guidance, and configure now exposes language as a first-class guided choice.
- Plugin detection, config caching, and transcript-derived activity/session metadata are more robust and better covered by tests.

### Fixed
- Stabilize Claude Code version cache behavior across resolved binary paths and mtimes, fixing Node 20 CI failures.
- Stop guessing auth mode from environment variables alone.
- Preserve task IDs across `TodoWrite`, detect transcript agents recorded as `Agent`, and improve narrow-terminal wrapping including OSC hyperlink width handling.
- Improve macOS memory reporting, config cache invalidation, and fallback rendering when terminal width is unavailable.
- Clarify official usage-data behavior and keep Bedrock/unknown pricing cases hidden rather than showing misleading estimates.

## [0.0.10] - 2026-03-23

### Added
- Configurable HUD color overrides, including named presets, 256-color indices, and hex values.
- `display.customLine` support for a short custom phrase in the HUD.
- New opt-in display toggles for session name, combined context mode (`display.contextValue: "both"`), Claude Code version, and approximate system RAM usage in expanded layout.

### Changed
- Setup and plugin detection now better handle `CLAUDE_CONFIG_DIR`, Windows shell quoting, and Bun `--env-file` installs without inheriting project environment files.
- Usage display now prefers Claude Code stdin `rate_limits` data when available, still falls back to the existing OAuth/cache path, and presents weekly-only/free-user usage more cleanly.
- Context percentages and token displays now follow Claude Code's reported context window size, including newer 1M-context sessions, with a lower fallback autocompact estimate that better matches `/context`.
- Usage text output now keeps the last successful values visible while syncing, shows the 7-day reset countdown when applicable, and clarifies that standard proxy environment variables are the supported way to route Anthropic traffic.
- Progress bars and expanded-layout output now adapt more cleanly to narrow terminal widths.

### Fixed
- Setup is more reliable in sessions that previously failed to surface the HUD until Claude Code restarted, and plugin command discovery no longer fails with unknown-skill errors after install.
- Usage handling is more resilient under OAuth token refreshes, proxy tunnels, explicit TLS overrides, zero-byte lock files, stale-cache recovery, and rate-limit edge cases that previously caused repeated `429` or syncing failures.
- Account-scoped credential lookup and plugin selection are more reliable for multi-account setups and multiple installed plugin versions.
- Expanded-layout rendering now preserves speed, duration, extra labels, and weekly-only usage output correctly.
- Tool execution no longer scrolls the terminal to the top, and transcript reparsing now avoids repeatedly caching partial parse results on large histories.

---

## [0.0.9] - 2026-03-05

### Changed
- Add Usage API timeout override via `CLAUDE_HUD_USAGE_TIMEOUT_MS` (default now 15s).

### Fixed
- Setup instructions now generate shell-safe Windows commands for `win32 + bash` environments (#121, #148).
- Bedrock startup model labels now normalize known model IDs when `model.display_name` is missing (#137).
- Usage API reliability improvements for proxy and OAuth token-refresh edge cases:
  - Respect `HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY` with `NO_PROXY` bypass.
  - Preserve usage and plan display when keychain tokens refresh without `subscriptionType` metadata.
  - Reduce false `timeout`/`403` usage warnings in proxied and high-latency environments (#146, #161, #162).
- Render output now preserves regular spaces instead of non-breaking spaces to avoid vertical statusline rendering issues on startup (#142).

---

## [0.0.8] - 2026-03-03

### Added
- Session name display in the statusline (#155).
- `display.contextValue: "remaining"` mode to show remaining context percent (#157).
- Regression tests for `CLAUDE_CONFIG_DIR` path handling, keychain service resolution fallback ordering, and config counter overlap edge cases.

### Changed
- Prefer subscription plan labels over API env-var detection for account type display (#158).
- Usage reset time formatting now switches to days when the reset window is 24h or more (#132).

### Fixed
- Respect `CLAUDE_CONFIG_DIR` for HUD config lookup, usage cache, speed cache, and legacy credentials file paths (#126).
- Improve macOS Keychain credential lookup for multi-profile setups by using profile-specific service names with compatibility fallbacks.
- Fix config counting overlap detection so project `.claude` files are still counted when `cwd` is home and user scope is redirected.
- Prevent HUD rows from disappearing in narrow terminals (#159).
- Handle object-based legacy layout values safely during config migration (#144).
- Prevent double-counting user vs project `CLAUDE.md` when `cwd` is home (#141).

### Dependencies
- Bump `@types/node` from `25.2.3` to `25.3.3` (#153).
- Bump `c8` from `10.1.3` to `11.0.0` (#154).

---

## [0.0.7] - 2026-02-06

### Changed
- **Redesigned default layout** — clean 2-line display replaces the previous multi-line default
  - Line 1: `[Opus | Max] │ my-project git:(main*)`
  - Line 2: `Context █████░░░░░ 45% │ Usage ██░░░░░░░░ 25% (1h 30m / 5h)`
- Model bracket moved to project line (line 1)
- Context and usage bars combined onto a single line with `│` separator
- Shortened labels: "Context Window" → "Context", "Usage Limits" → "Usage"
- Consistent `dim()` styling on both labels
- All optional features hidden by default: tools, agents, todos, duration, config counts
- Bedrock provider detection (#111)
- Output speed display (#110)
- Token context display option (#108)
- Seven-day usage threshold config (#107)

### Added
- Setup onboarding now offers optional features (tools, agents & todos, session info) before finishing
- `display.showSpeed` config option for output token speed

### Fixed
- Show API failure reason in usage display (#109)
- Support task todo updates in transcript parsing (#106)
- Keep HUD to one line in compact mode (#105)
- Use Platform context instead of uname for setup detection (#95)

---

## [0.0.6] - 2026-01-14

### Added
- **Expanded multi-line layout mode** - splits the overloaded session line into semantic lines (#76)
  - Identity line: model, plan, context bar, duration
  - Project line: path, git status
  - Environment line: config counts (CLAUDE.md, rules, MCPs, hooks)
  - Usage line: rate limits with reset times
- New config options:
  - `lineLayout`: `'compact'` | `'expanded'` (default: `'expanded'` for new users)
  - `showSeparators`: boolean (orthogonal to layout)
  - `display.usageThreshold`: show usage line only when >= N%
  - `display.environmentThreshold`: show env line only when counts >= N

### Changed
- Default layout is now `expanded` for new installations
- Threshold logic uses `max(5h, 7d)` to ensure high 7-day usage isn't hidden

### Fixed
- Ghost installation detection and cleanup in setup command (#75)

### Migration
- Existing configs with `layout: "default"` automatically migrate to `lineLayout: "compact"`
- Existing configs with `layout: "separators"` migrate to `lineLayout: "compact"` + `showSeparators: true`

---

## [0.0.5] - 2026-01-14

### Added
- Native context percentage support for Claude Code v2.1.6+
  - Uses `used_percentage` field from stdin when available (accurate, matches `/context`)
  - Automatic fallback to manual calculation for older versions
  - Handles edge cases: NaN, negative values, values >100
- `display.autocompactBuffer` config option (`'enabled'` | `'disabled'`, default: `'enabled'`)
  - `'enabled'`: Shows buffered % (matches `/context` when autocompact ON) - **default**
  - `'disabled'`: Shows raw % (matches `/context` when autocompact OFF)
- EXDEV cross-device error detection for Linux plugin installation (#53)

### Changed
- Context percentage now uses percentage-based buffer (22.5%) instead of hardcoded 45k tokens (#55)
  - Scales correctly for enterprise context windows (>200k)
- Remove automatic PR review workflow (#67)

### Fixed
- Git status: move `--no-optional-locks` to correct position as global git option (#65)
- Prevent stale `index.lock` files during git operations (#63)
- Exclude disabled MCP servers from count (#47)
- Reconvert Date objects when reading from usage API cache (#45)

### Credits
- Ideas from [#30](https://github.com/jarrodwatts/claude-hud/pull/30) ([@r-firpo](https://github.com/r-firpo)), [#43](https://github.com/jarrodwatts/claude-hud/pull/43) ([@yansircc](https://github.com/yansircc)), [#49](https://github.com/jarrodwatts/claude-hud/pull/49) ([@StephenJoshii](https://github.com/StephenJoshii)) informed the autocompact solution

### Dependencies
- Bump @types/node from 25.0.3 to 25.0.6 (#61)

---

## [0.0.4] - 2026-01-07

### Added
- Configuration system via `~/.claude/plugins/claude-hud/config.json`
- Interactive `/claude-hud:configure` skill for in-Claude configuration
- Usage API integration showing 5h/7d rate limits (Pro/Max/Team)
- Git status with dirty indicator and ahead/behind counts
- Configurable path levels (1-3 directory segments)
- Layout options: default and separators
- Display toggles for all HUD elements

### Fixed
- Git status spacing: `main*↑2↓1` → `main* ↑2 ↓1`
- Root path rendering: show `/` instead of empty
- Windows path normalization

### Credits
- Config system, layouts, path levels, git toggle by @Tsopic (#32)
- Usage API, configure skill, bug fixes by @melon-hub (#34)

---

## [0.0.3] - 2025-01-06

### Added
- Display git branch name in session line (#23)
- Display project folder name in session line (#18)
- Dynamic platform and runtime detection in setup command (#24)

### Changed
- Remove redundant COMPACT warning at high context usage (#27)

### Fixed
- Skip auto-review for fork PRs to prevent CI failures (#25)

### Dependencies
- Bump @types/node from 20.19.27 to 25.0.3 (#2)

---

## [0.0.2] - 2025-01-04

### Security
- Add CI workflow to build dist/ after merge - closes attack vector where malicious code could be injected via compiled output in PRs
- Remove dist/ from git tracking - PRs now contain source only, CI handles compilation

### Fixed
- Add 45k token autocompact buffer to context percentage calculation - now matches `/context` output accurately by accounting for Claude Code's reserved autocompact space
- Fix CI caching with package-lock.json
- Use Opus 4.5 for GitHub Actions code review

### Changed
- Setup command now auto-detects installed plugin version (no manual path updates needed)
- Setup prompts for optional GitHub star after successful configuration
- Remove husky pre-commit hook (CI now handles dist/ compilation)

### Dependencies
- Bump c8 from 9.1.0 to 10.1.3

---

## [0.0.1] - 2025-01-04

Initial release of Claude HUD as a Claude Code statusline plugin.

### Features
- Real-time context usage monitoring with color-coded progress bar
- Active tool tracking with completion counts
- Running agent status with elapsed time
- Todo progress display
- Native token data from Claude Code stdin
- Transcript parsing for tool/agent/todo activity
