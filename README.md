<div align="center">
  <img src="crates/ds-app/assets/icon-256.png" alt="DS Note RS" width="96" height="96">
  <h1>DS Note RS</h1>
  <p>基于 <strong>100% Safe Rust</strong>（<code>#![forbid(unsafe_code)]</code>）与 <strong>GPUI 0.3.0</strong> 构建的跨平台 Synology Note Station 桌面客户端与自动化 CLI</p>

  [![CI & Release](https://github.com/szxypi/ds-note-rs/actions/workflows/ci-release.yml/badge.svg)](https://github.com/szxypi/ds-note-rs/actions/workflows/ci-release.yml)
  [![Rust](https://img.shields.io/badge/Rust-1.100.1-orange.svg)](https://www.rust-lang.org/)
  [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
</div>

---

## 核心特性

- **零 `unsafe` 安全内存架构**：全工作区所有 crate 启用 `#![forbid(unsafe_code)]`，无 C++/NW.js 运行时开销。
- **Synology DSM 同步与安全连接**：支持局域网直连、HTTPS、QuickConnect 解析、双因素认证（2FA/OTP）及 TLS 证书 TOFU 指纹固定。
- **高性能本地存储与全文检索**：基于 SQLite + FTS5（含中文/CJK 分词预处理）及本地附件 Blob 存储，离线可用、冲突可检出。
- **多模式笔记编辑器**：
  - **富文本 / Markdown 编辑 / 实时预览 / 分屏模式**自由切换；
  - 支持表格编辑与列对齐调整、标题/块级/Markdown 撤销重做、跨块选区删除/剪切与全平台快捷键（Windows / Linux / macOS）。
- **内置 AI 工作流与隐私保护**：
  - 统一模型底座（支持 OpenAI Compatible / Ollama / Anthropic / Gemini）、Diff 预览与单步撤销（含空响应/截断/内容大幅缩水保护）；
  - 支持提取待办、自动打标与归类建议、标题/摘要生成、多选笔记碎片汇总、自定义 Prompt 模板、1064 冲突 AI 辅助合并、自然语言智能记事本；
  - 加密笔记与排除标签内容永不外发，支持仅本机回环端点模式。
- **完整历史版本与本地快照**：
  - 支持 Synology DSM 服务器历史版本列表、版本内容差异对比、一键恢复与存为新笔记；
  - 编辑自动附带 `listable: true` 提交元数据，并在本地 SQLite 自动保留修改前快照（离线与未同步笔记同样可回溯）。
- **高效笔记管理与待办中心**：
  - 笔记本拖拽移动与笔记快速归档/移动到指定笔记本；
  - 支持标准列表、紧凑单行仅标题列表、网格卡片三种视图切换与虚拟化平滑滚动；
  - 内置待办事项（To-Do）与子任务管理。
- **导入导出与安全策略**：支持 `.nsx`、Markdown、HTML 导入导出；安全识别加密笔记/附件（CLI 默认禁止访问加密内容以防止明文泄露）。
- **JSON-first CLI 与内置 MCP Server（`ds-note-cli`）**：支持非交互式笔记管理、AI 批处理以及标准 stdio MCP Server 供 AI Agent 调用（详见 [`docs/CLI_API.md`](docs/CLI_API.md)）。

## 工作区结构

| Crate | 职责说明 |
| --- | --- |
| `crates/ds-types` | 核心领域模型、强类型 ID、错误枚举与 trait 定义 |
| `crates/ds-core` | HTML/Markdown 转换、导出、NSX 导入导出、加密笔记加解密与检索内核 |
| `crates/ds-ai` | 统一 AI Provider 客户端（OpenAI Compatible / Ollama / Anthropic / Gemini）、Prompt 模板、Diff 引擎与结构化笔记任务，严格隔离加密笔记 |
| `crates/ds-storage` | SQLite 存储、FTS5 检索、迁移、同步队列、本地版本快照、本地 Blob 与凭据库 |
| `crates/ds-sync` | Synology DSM API 客户端、QuickConnect 解析、TLS TOFU 校验与同步引擎 |
| `crates/ds-cli` | 非交互式 JSON 命令行工具 `ds-note-cli` |
| `crates/ds-app` | GPUI 0.3.0 原生桌面客户端 `ds-note-rs` |
| `crates/ds-installer` | Windows 免 UAC 并存安装/卸载器 `ds-note-rs-setup.exe` |

## 下载与 CI 自动打包

仓库已配置 [`.github/workflows/ci-release.yml`](.github/workflows/ci-release.yml)：

- **日常提交 / PR**（push 到 `main` / `master`）：自动在 Ubuntu 运行 `cargo clippy -- -D warnings` 与 `cargo test --workspace`，随后并行打包 **Windows x64 / macOS arm64 / Linux x64** 产物并上传至 Actions Artifacts。
- **版本发布**（推送 `v*` tag，如 `git tag v0.1.0 && git push origin v0.1.0`）：自动打包三端安装包并创建 **GitHub Release**，附带汇总校验文件 `SHA256SUMS.txt`：
  - **Windows x64**：`ds-note-rs-<version>-windows-x64-setup.exe`、`ds-note-rs-<version>-windows-x64-portable.zip`
  - **macOS arm64**：`ds-note-rs-<version>-macos-arm64.dmg`、`ds-note-rs-<version>-macos-arm64.zip`
  - **Linux x64**：`ds-note-rs-<version>-linux-x64.tar.gz`

## 本地构建与测试

### 环境要求

- Rust `1.100.1`（见 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **Ubuntu / Debian** 额外依赖（GPUI X11/Wayland/Vulkan）：
  ```bash
  sudo apt-get update && sudo apt-get install -y \
    pkg-config libx11-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libfontconfig1-dev libfreetype-dev libvulkan-dev libasound2-dev \
    clang libclang-dev cmake
  ```
- **Windows**：Visual Studio 2022（MSVC x64 + Windows SDK，提供 `cl.exe`、`rc.exe`、`fxc.exe`）
- **macOS**：Xcode Command Line Tools（macOS 12.0+ / Apple Silicon）

### 常用命令

```bash
# 代码检查与全量测试
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 编译桌面客户端与 CLI（Release）
cargo build --release -p ds-app --bin ds-note-rs -p ds-cli --bin ds-note-cli

# Windows 打包独立安装器（需先编译 Windows release 的 ds-note-rs.exe）
cargo build --release -p ds-installer --target x86_64-pc-windows-msvc

# macOS 打包 .app 与 .dmg
bash scripts/package-macos.sh
```

## CLI 快速上手

更多参数与退出码规范请查阅 [`docs/CLI_API.md`](docs/CLI_API.md)：

```bash
# 使用隔离测试数据目录初始化并查看状态
ds-note-cli --data-dir /tmp/ds-note-demo status

# 创建笔记本与笔记
ds-note-cli --data-dir /tmp/ds-note-demo notebook create --title "工作笔记"
ds-note-cli --data-dir /tmp/ds-note-demo note create --notebook "工作笔记" --title "Hello" --markdown "# Hi DS Note RS"
ds-note-cli --data-dir /tmp/ds-note-demo note list --notebook "工作笔记"
```

## 数据隔离说明

`ds-note-rs` 与 `ds-note-cli` 使用独立的本地数据目录（如 `%LOCALAPPDATA%\ds-note-rs` 或 `$XDG_DATA_HOME/ds-note-rs`），安装、运行与卸载均不会读写或修改官方 Synology Note Station 客户端的数据目录（`.note_data`）。

## License

本项目采用 [MIT License](LICENSE) 开源。
