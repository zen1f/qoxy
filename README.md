# Qoxy

面向 Qoder 的 OpenAI 兼容代理服务，提供两种运行形态：

- **`qoxy`**：CLI 与 HTTP 代理服务端，适用于终端、服务器与容器部署。
- **`qoxy-app`**：跨平台桌面状态栏应用（macOS / Windows / Linux），内嵌代理服务与独立 `egui` 设置窗口。

## 功能特性

- **OpenAI 兼容接口**
  - `POST /v1/chat/completions`：支持流式 SSE 与非流式响应、函数/工具调用（`tools` / `tool_choice`）、多模态图片输入（`image_url`）、推理思考（`reasoning_effort`、`reasoning_content`、`reasoning_item`、`reasoning_content_signature`）、Token 用量统计（含 `stream_options.include_usage`、`cached_tokens`、`reasoning_tokens`）。
  - `GET /v1/models`：同时输出标准 OpenAI `data` 与 Codex 扩展 `models` 字段（含上下文窗口、视觉/推理能力、思考档位、计费倍率与活动信息）。
- **独立认证与双区支持**：通过 Qoder CLI（1.1.97）PKCE 流程独立登录，支持国际版与中国版（`--cn`），自动刷新令牌并在 HTTP 401 时续期重放，凭证与 `machine_id` 本地持久化。
- **粘性会话（Sticky Session）**：优先按请求中的 `prompt_cache_key` 与模型键派生确定性 UUID v5；开启 `qoder.session.sticky` 时按系统/开发者提示词、首条用户消息与模型键派生稳定 `session_id`；关闭时每次生成随机 UUID v4。
- **Claude 固定路由与空闲会话池**：基于 `ultimate` 暴露独立 `claude` 模型（可自定义名称或关闭），维护独占式空闲会话池：冷启动探测重试、发现上游路由为非 Claude（`resp_*`）时自动丢弃旧会话并新建重放一次、支持后台心跳续期及按用户活跃时间过期释放。
- **模型别名**：通过 `model_aliases` 将自定义模型名映射为 Qoder 实际模型键或 `claude`。
- **鉴权、超时与调试追踪**：
  - 除 `/health` 外所有接口强制校验 `Authorization: Bearer <api_key>`。
  - 支持端到端请求超时（覆盖响应头及流式响应体传输）。
  - 每个请求生成 8 位 `trace_id`，开启 Debug 后按 `trace_id` 分目录落盘请求与响应记录。
- **桌面状态栏应用（`qoxy-app`）**：提供代理状态切换、套餐与额度展示、实时在途请求列表、一键复制 Base URL / API Key / 模型名、国际版/中国版登录与登出、开机自启、日志文件打开及图形化设置窗口。

## 快速开始

### 1. 桌面状态栏应用（`qoxy-app`）

启动 `qoxy-app` 后会在系统状态栏常驻：

1. 首次运行自动初始化 `~/.qoxy/config.yaml`，并生成 `sk-qoxy-<32位随机十六进制>` 格式的默认 `api_key`，默认监听 `127.0.0.1:27680`。
2. 在状态栏菜单中登录 Qoder 账号（国际版或中国版）。
3. 从菜单一键复制 Base URL（如 `http://127.0.0.1:27680/v1`）、API Key 或模型名称填入 OpenAI 客户端；可在「设置」窗口调整监听地址、超时、Claude 会话池与模型别名。

桌面端默认日志路径：

| 平台 | 日志路径 |
| --- | --- |
| macOS | `~/Library/Logs/qoxy/app.log` |
| Windows | `%LOCALAPPDATA%\Qoxy\logs\app.log` |
| Linux | `$XDG_STATE_HOME/qoxy/app.log`（未设置时为 `~/.local/state/qoxy/app.log`） |

### 2. CLI 服务端（`qoxy`）

准备配置文件（默认读取当前目录下的 `qoxy.yaml`，也可通过 `--conf` 指定路径）：

```bash
cp conf/config.example qoxy.yaml
# 编辑 qoxy.yaml，修改 server.api_key 等配置
```

登录 Qoder 账号（凭证默认保存在 `~/.qoxy/credentials.json`）：

```bash
# 国际版
qoxy --conf qoxy.yaml login

# 中国版
qoxy --conf qoxy.yaml login --cn
```

启动代理服务：

```bash
qoxy --conf qoxy.yaml serve
```

登出并删除本地凭证：

```bash
qoxy --conf qoxy.yaml logout
```

### 3. Docker 部署

构建镜像：

```bash
docker build -t qoxy .
```

容器默认暴露 `27680` 端口。将配置文件中的 `server.addr` 改为 `0.0.0.0:27680`、`qoder.profile_dir` 改为 `/var/lib/qoxy`，先完成登录或挂载宿主机已有 `~/.qoxy` 目录，然后启动：

```bash
# 方式 A：先在容器内完成登录（复制终端输出的链接到浏览器授权）
docker run --rm -it \
  -v "$(pwd)/qoxy.yaml:/etc/qoxy/qoxy.yaml:ro" \
  -v qoxy-data:/var/lib/qoxy \
  qoxy qoxy --conf /etc/qoxy/qoxy.yaml login

# 启动代理服务
docker run -d --name qoxy \
  -p 27680:27680 \
  -v "$(pwd)/qoxy.yaml:/etc/qoxy/qoxy.yaml:ro" \
  -v qoxy-data:/var/lib/qoxy \
  qoxy qoxy --conf /etc/qoxy/qoxy.yaml serve
```

## HTTP 接口

| 方法 | 路径 | 鉴权 | 说明 |
| --- | --- | --- | --- |
| `GET` | `/health` | 无 | 健康检查，返回纯文本 `ok` |
| `GET` | `/usage` | Bearer | 查询 Qoder 账号订阅套餐与额度总览 |
| `GET` | `/v1/models` | Bearer | 获取模型列表（标准 OpenAI `data` + Codex 扩展 `models`） |
| `POST` | `/v1/chat/completions` | Bearer | OpenAI 兼容聊天补全（支持 `stream: true/false`） |

调用示例：

```bash
# 查询模型列表
curl http://127.0.0.1:27680/v1/models \
  -H "Authorization: Bearer your-secret-key"

# 发起流式对话
curl http://127.0.0.1:27680/v1/chat/completions \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer your-secret-key" \
  -d '{
    "model": "claude",
    "stream": true,
    "messages": [
      {"role": "user", "content": "Hello"}
    ]
  }'

# 查询账号额度
curl http://127.0.0.1:27680/usage \
  -H "Authorization: Bearer your-secret-key"
```

## 配置说明

完整 YAML 配置（值为默认值或示例值）：

```yaml
server:
  addr: "127.0.0.1:27680"
  # 客户端 Bearer 鉴权密钥（必填，非空）
  api_key: "your-secret-key"
  # 单次请求总超时（秒，含流式响应体传输；0 表示不限制）
  timeout_seconds: 3600

debug:
  # 是否开启按 trace_id 落盘调试日志（可被 QOXY_DEBUG 覆盖）
  enabled: false
  # 调试日志输出目录（可被 QOXY_DEBUG_DIR 覆盖；桌面端默认为 ~/.qoxy/debug-traces）
  output_dir: "./debug-traces"

qoder:
  # 本地档案目录，存放 credentials.json 与 machine_id
  profile_dir: "~/.qoxy"

  protocol:
    # 对话完成后是否异步上报轮次结束事件
    report_turn_completion: true

  session:
    # 未传 prompt_cache_key 时，是否按首轮上下文派生稳定 session_id
    sticky: true

  claude:
    # 是否启用 Claude 固定路由与空闲会话池
    enabled: true
    # 对外暴露的 Claude 模型名称
    model: "claude"

    pool:
      # 无真实用户请求多久后释放空闲会话（0s 表示不过期）
      idle_timeout: "1h"

    keepalive:
      # 后台心跳续期间隔（0s 表示关闭续期）
      interval: "8m"
      # 探测与心跳使用的最小提示词
      prompt: "Reply with 1"

    session_create:
      # 冷启动创建 Claude 会话失败时的最大重试次数（总尝试 1 + max_retries 次）
      max_retries: 5
      # 重试间隔
      retry_interval: "1s"

# 模型别名映射：客户端请求名 -> Qoder 实际 model key（或 claude）
model_aliases:
  qoder-ult: "ultimate"
  qoder-cantus: "cmodel"
  qoder-sonus: "smodel"
```

### 环境变量

| 变量 | 说明 |
| --- | --- |
| `QOXY_DEBUG` | 设为 `1` 或 `true` 时强制开启调试落盘（仅 CLI `qoxy`） |
| `QOXY_DEBUG_DIR` | 覆盖 `debug.output_dir` 路径（仅 CLI `qoxy`） |
| `RUST_LOG` | 控制 `tracing` 日志级别，默认为 `info` |

## 源码构建与打包

### 环境要求

- Rust 工具链：支持 Edition 2024（CI 使用 `1.97.1`）
- 上游传输层依赖 `wreq`（BoringSSL），构建时需要以下系统工具：
  - **Linux**：`cmake`、`clang`、`libclang-dev`、`perl`、`pkg-config`、`binutils`（静态 musl 构建还需 `musl-dev`、`build-base`）
  - **macOS**：Xcode Command Line Tools、`cmake`
  - **Windows**：MSVC Build Tools、LLVM（`libclang`）、`cmake`、`perl`、`nasm`

### 构建二进制

```bash
# macOS / Linux
sh scripts/build.sh --bin qoxy --out-dir dist/bin
sh scripts/build.sh --bin qoxy-app --out-dir dist/bin
```

> Linux 下 `qoxy` 支持 `*-unknown-linux-musl` 全静态构建；`qoxy-app` 依赖桌面 GUI/OpenGL 的 `dlopen`，须使用 `*-unknown-linux-gnu` 目标。

```powershell
# Windows (PowerShell)
./scripts/build.ps1 -Bin qoxy -Target x86_64-pc-windows-msvc -OutDir dist/bin
./scripts/build.ps1 -Bin qoxy-app -Target x86_64-pc-windows-msvc -OutDir dist/bin
```

### 打包脚本

| 脚本 | 用途 |
| --- | --- |
| `scripts/package-tar.sh` | 打包 `qoxy` 为 `.tar.gz` |
| `scripts/package-deb.sh` | 打包 `qoxy` 或 `qoxy-app` 为 Debian `.deb` |
| `scripts/package-dmg.sh` | 打包 `qoxy-app` 为 macOS `.app` 与 `.dmg` |
| `scripts/package-win.ps1` | 打包 Windows `qoxy` `.zip` 或 `qoxy-app` 安装程序 |

## 项目结构

```text
.
├── qoxy/             # HTTP 服务外壳（鉴权、超时、/health、/usage）与 CLI 入口
├── qoxy-app/         # 桌面状态栏应用与 egui 独立设置窗口
├── qoxy-core/        # 核心业务编排（认证状态、模型目录、额度、会话路由、Claude 池、OpenAI 适配）
├── qoxy-openai/      # OpenAI 兼容协议契约层（DTO、Axum 路由、SSE 编码）
├── qoxy-provider/    # 上游能力抽象层（Auth / Model / Chat / Usage Trait 与模型定义）
├── qoxy-qoder-cli/   # Qoder CLI 1.1.97 出口协议实现（TLS、签名、动态端点、PKCE 登录）
├── qoxy-debug/       # 基于 tracing 的请求级 trace_id 上下文与调试落盘
├── conf/             # 配置文件示例（config.example）
├── packaging/        # macOS / Linux / Windows 桌面打包资源
└── scripts/          # 跨平台构建与打包脚本
```

## 许可证

本项目基于 [MIT License](LICENSE) 开源。
