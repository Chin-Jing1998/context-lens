# 上游同步与本仓库维护

Context Lens 由 Chin-Jing1998 维护，派生自 [jarrodwatts/claude-hud](https://github.com/jarrodwatts/claude-hud)。保留完整提交历史与原 MIT 许可。

## 分支与远程

| 名称 | 用途 |
| --- | --- |
| `origin` | `https://github.com/Chin-Jing1998/context-lens.git`，本项目的推送目标 |
| `upstream` | `https://github.com/jarrodwatts/claude-hud.git`，原项目的只读同步源 |
| `main` | 本项目经过验证的改名与功能提交 |
| `codex/hud-multi-client` | 多客户端 HUD 功能开发分支 |

派生基线为 `33b51db6ceb5d0c91dc9c22404abcabacc8603b0`（上游 0.10.0，2026-10-05 核对）。`main` 包含本项目改动，不能通过强制覆盖的方式同步上游。

## 同步上游 main

2026-12-19 同步基准为上游 `v0.23.0`（`34bd955b6d42937ab6f34e3bee7c6b3deeade1a7`）。合入父提交为 `8140a7d2e3ca8122d03c793945b2da6dabb3a235`，从前次基线 `5402e8059ccd5b06d0c040e641f9035d9abe7bdc`（上游 `v0.15.3` / `9d2b6fa4df43c8ced61c0c23956fd291551726ac`）连续重放上游提交，保留原作者、时间戳与提交结构，不含 AI 共同作者条目。本项目已全面采用纯 Rust Cargo Workspace 实现，合并上游时需将上游 TypeScript/Node 源码增量同步移植至 `crates/lens-hud-core` 与 `crates/lens-hud-runtime`，并保持语料库（`tests/corpus/`）和金标准（`tests/golden/expected.txt`）对齐。

先确认工作区没有未提交的修改。后续同步以前述上游原始基准定位增量，从对应的合入父提交接续。将本轮准备合入的上游引用设为 `context_lens_upstream_ref`，再执行以下命令。

```bash
git status --short
git switch main
git pull --ff-only origin main
git fetch upstream main
git merge --no-commit --no-ff "$context_lens_upstream_ref"
# 清理遗留 TypeScript/Node 文件、解决文档与金标准冲突，并将上游增量移植到 Rust crates
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask arch-check
git commit
git push origin main
```

如果 `git merge` 报告冲突，停止后续步骤，先解决冲突并检查 Context Lens 的插件名、安装命令、配置目录、环境变量和仓库链接。保留上游的功能修复，同时保留本项目身份与纯 Rust 架构。解决后提交合并、运行测试并推送。不要使用 `reset --hard`、强制推送或 `gh repo sync --force` 替换本项目的提交。

再把通过验证的主分支合入开发分支：

```bash
git switch codex/hud-multi-client
git merge --no-edit main
cargo test --workspace
git push origin codex/hud-multi-client
```

GitHub 的 Fork 关系提供上游对照与 Sync fork 入口；当改名或功能提交与上游冲突时，使用上述本地合并流程处理。此仓库不配置定时自动合并。

主分支推送会运行 CI 与构建。首次启用 Fork 的 Actions 后，或需要重新验证某次同步时，也可手动运行：

```bash
gh workflow run ci.yml --ref main
gh workflow run build-dist.yml --ref main
gh run list --branch main
```

等待 CI 和 Build dist 成功后，执行 `git pull --ff-only origin main`，接收构建工作流生成的 `dist/` 提交。

## 重新克隆

```bash
git clone https://github.com/Chin-Jing1998/context-lens.git
cd context-lens
git remote add upstream https://github.com/jarrodwatts/claude-hud.git
git remote set-url --push upstream DISABLED
git config remote.pushDefault origin
gh repo set-default Chin-Jing1998/context-lens
git fetch upstream main
cargo test --workspace
```

`upstream` 的推送地址故意设为 `DISABLED`，避免把本项目改动误推向原作者仓库；拉取地址不受影响。

## 改名与许可证

- 插件与市场标识：`context-lens`。
- 安装和配置命令：`/context-lens:setup`、`/context-lens:configure`。
- HUD 配置：`~/.claude/plugins/context-lens/config.json`；目录覆盖文件：`$CLAUDE_CONFIG_DIR/context-lens.json`。
- 本项目环境变量前缀：`CONTEXT_LENS_`。`CLAUDE_CONFIG_DIR` 属于 Claude Code，自身名称保持原样。
- 现有 Claude HUD 安装与配置不会被本仓库的构建或测试改写。安装 Context Lens 是独立步骤，setup 会备份被替换的状态栏设置。
- `LICENSE`、历史 `CHANGELOG.md` 及原始 Git 提交保留上游归属；这些历史名称不代表当前产品名称。
- 按上游约定，功能提交不纳入生成的 `dist/`；主分支的构建工作流负责更新它。发布前需确认构建工作流已成功。
