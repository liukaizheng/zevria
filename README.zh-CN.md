# Zevria

[English](README.md) | 简体中文

Zevria 是一个用 Rust 编写的终端编程智能体。它可以检查代码库、准备待审批的计划、编辑文件、运行命令，并在交互式终端界面中委派彼此独立的工作。它也可以作为无头的 Agent Client Protocol（ACP）智能体，供编辑器和其他客户端使用。

<video src="https://github.com/user-attachments/assets/fab67791-6691-473a-b342-975c9924bc7f" controls width="100%" aria-label="Zevria 在交互式终端中处理编程任务"></video>

> **仍在积极开发中。** API、配置、协议和已保存的会话格式都可能发生不兼容变更。

## 亮点

- **协作编写计划：** `/ensemble-plan <prompt>` 会收集已配置 ACP 智能体（默认为 Codex、Claude Code、Antigravity CLI 和 Zevria）各自独立提出的方案；待你审阅并确认这些方案后，再综合生成一份计划。参与的智能体必须已安装并完成身份验证。
- **Vim 风格的对话导航：** 使用熟悉的 Vim 风格按键，在 Normal 和 Insert 模式间切换、快速浏览消息、复制消息或工具内容，以及折叠或展开对话条目和轮次。

## 开始使用

<a id="preparation"></a>
### 准备工作

运行 Zevria 前请安装以下必需工具；Zevria 安装程序不会捆绑这些工具：

- **[ripgrep（`rg`）](https://github.com/BurntSushi/ripgrep)**：快速递归搜索文件和源代码中的文本或模式，是 Zevria 查找相关文件和代码的搜索工具；默认遵循忽略规则。
- **[RTK](https://github.com/rtk-ai/rtk)**：负责转发 shell 命令，并筛选或压缩命令输出，让结果更简洁。Zevria 的命令工作流需要它；例如，使用 `rtk rg "pattern" src` 搜索。
- **仅限 Windows — [Git for Windows](https://gitforwindows.org/)**：提供 Git Bash，这是 Windows 上 Zevria 命令工具唯一使用的 shell。

**终端支持：** Zevria 的状态标记（例如 `○`、`⠏`、`✓` 和 `✗`）是带颜色的 Unicode 字符，并非特殊图片图标。任何支持 Unicode 字形和颜色的终端都可以显示它们。为获得完整的 TUI 输入体验，请选择支持增强键盘报告的终端；该功能让 Zevria 能区分 `Ctrl+Enter` 和 `Enter`（否则前者可能被当作普通 `Enter`）：

- **[Ghostty](https://ghostty.org/)** — macOS 和 Linux 上可选的兼容终端；支持增强键盘输入和带颜色的 Unicode 字形。
- **[WezTerm](https://wezterm.org/)** — macOS、Linux 和 Windows 上均可使用，支持同样的键盘输入和字形显示功能。
- **其他 Windows 终端** — 请选用与 Zevria 的增强键盘输入及 Unicode/颜色显示兼容的终端。

这些终端是为了可靠显示和按键处理而推荐的选择；状态标记本身不依赖专有图标协议。

### 1. 安装 Zevria

**Linux x64 GNU / Apple Silicon macOS**（包括通过 Rosetta 运行的 Bash）：

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://raw.githubusercontent.com/liukaizheng/zevria/main/install.sh | bash
```

**Windows x64**，在 Windows PowerShell 5.1 或 PowerShell 7 中运行（不要在 Git Bash 中运行）：

```powershell
irm https://raw.githubusercontent.com/liukaizheng/zevria/main/install.ps1 | iex
```

这些命令会执行下载的安装程序源代码。如果你的安全策略要求先检查代码，请先下载并检查；其他安装方式、源代码固定、手动下载和未签名版本的限制，参见[安装说明](docs/releases.md#standalone-installers)。这些动态 URL 要等相应文件合入 `main` 后才能使用；如果没有稳定版本，安装会报错，而不会擅自改用未经验证的替代版本。

安装程序会验证发布校验和及可执行文件版本，然后只将 Zevria 安装到解析出的用户主目录下的 `.zevria/bin`，并自动设置**用户级** PATH。无需安装 Rust。Linux 需要 Bash 3.2+、curl、tar，以及 sha256sum 或 shasum；macOS 提供受支持的系统 Bash 和相关工具。目前不提供 Intel macOS、Linux ARM64/musl 或 Windows ARM64 版本。

- 设置绝对路径形式的 `ZEVRIA_INSTALL` 可更改可执行文件的安装根目录（不会更改配置或历史记录位置）。支持空格和 Unicode 字符。
- 可固定二进制版本：在 Bash 安装管道末尾使用 `bash -s -- v0.0.1`，或下载 `install.ps1` 后运行 `./install.ps1 -Version v0.0.1`。示例中的版本号仅为占位符，并不表示最新版本。
- 使用 `--no-path-update` / `-NoPathUpdate` 可不修改 PATH 和配置文件。
- 打开新的 shell，或按安装程序打印的说明刷新环境。管道或子进程中的安装程序无法修改父 shell；Windows 的机器级 PATH 仍可能优先于用户级 PATH。
- 再次运行安装程序会替换选定安装根目录中的内容，包括修复同版本安装或降级。要回退到其他版本，请用该版本重新运行安装程序。其他安装根目录和 provider 文件不会改动。

请配置一个实现 **OpenAI Responses** 或原生 **Anthropic Messages** 的模型端点（仅支持 Chat Completions 并不够）。每个 provider 的 `protocol` 选择 wire adapter，两种协议可以在同一模型目录中共存。安装程序不会安装[准备工作](#preparation)中列出的工具或 Rust，也不会配置 provider 凭据。另请参阅[命令约定](docs/instructions/command-conventions.md)。

**从源码构建：** 如果已有 Rust/Cargo（支持 Rust 2024）、Git、网络访问和本机编译工具，可在代码检出目录中运行：

```sh
cargo install --path crates/zevria --locked
```

从源码构建时，请确保 Cargo 的 bin 目录位于 PATH 中。随后从你希望处理的项目目录启动 Zevria，不必从本仓库启动：

```sh
cd /path/to/your/project
zevria
```

启动时的工作目录决定工作区、项目指导文件、技能和会话存储位置。从仓库的子目录启动不会自动将 Git 根目录选为工作区。

### Windows：原生 Zevria 与 Git Bash

`zevria.exe` 始终作为原生 Windows 进程运行。你可以从 PowerShell、cmd、Git Bash 或 ACP 客户端启动它；命令工具始终使用非交互式 **Git for Windows Bash**，不使用启动它的 shell。使用交互界面或 ACP 之前，请安装 Git for Windows 和 Windows 版 RTK。帮助、版本信息以及 `skills`、`theme` 和 `clean` 命令不需要 Bash、RTK 或模型配置。

运行 `zevria` 启动终端界面，或运行 `zevria --acp` 供 ACP 客户端使用。ACP 使用原生 Windows 路径。请在 Windows 用户主目录中设置 provider。Windows 与 Linux 和 macOS 一样，将工作区状态保存在 `<workspace>/.zevria/`。如果旧版 Windows 的历史记录仍在 `.zevria/windows/` 下，可参阅[可选的离线迁移步骤（英文）](docs/windows.md#optional-offline-transfer-of-legacy-windows-state)。Linux 和 macOS 版仍直接运行，shell 行为不变。

请参阅 [Windows 设置与验收清单](docs/windows.md)，了解 Git Bash 和 RTK 的设置、受支持的文件系统，以及 ACP 和终端检查。

### 2. 配置 provider 和模型角色

首次运行时，Zevria 会创建下表中尚不存在的文件，然后退出，不会打开会话：

| 文件 | 用途 |
| --- | --- |
| `~/.zevria/config.toml` | 模型角色分配，以及会话、技能、ACP、ensemble、命令、主题和日志设置。 |
| `~/.zevria/models.jsonc` | Provider 端点、凭据、模型 ID 和模型能力。 |

生成的文件是带注释的设置模板，**不是可直接工作的默认配置**。你必须至少配置一个 provider/model，并为全部五个模型角色指定配置。

以下是最小配置示例。**请将示例端点、API 密钥、模型 ID、令牌限制和推理能力替换为 provider 实际支持的值。** 以下数字和能力仅用于说明，不是 Zevria 从端点自动检测出来的。

`~/.zevria/models.jsonc`：

```jsonc
{
  "providers": {
    "primary": {
      "protocol": "openai.responses",
      "base_url": "https://provider.example/v1/responses",
      "api_key": "replace-with-api-key",
      "supports_websockets": false,
      "models": {
        "your-model-id": {
          "context_window_tokens": 128000,
          "retained_user_tokens": 10000,
          "reasoning_levels": ["low", "medium", "high"],
          "reasoning_summary_level": "detailed"
        }
      }
    }
  }
}
```

取消注释并替换 `~/.zevria/config.toml` 中的 `[modes]` 配置块：

```toml
[modes]
plan = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
build = { provider = "primary", model = "your-model-id", reasoning_level = "medium" }
review = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
explore = { provider = "primary", model = "your-model-id", reasoning_level = "low" }
builder = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
```

以上五个角色都必须配置，即使它们使用同一个模型也不例外。显式编排使用 `build` 角色；没有单独的 orchestration 模式，也没有第六个模型角色。

重要配置说明：

- `protocol` 可以是 `openai.responses`（省略时的默认值）或 `anthropic.messages`；配置结构和兼容性标志按协议严格验证。
- 仅 `anthropic.messages` 支持在 `models` 同级设置 `prompt_cache_ttl`（默认 `"5m"`，可选 `"1h"`）和 `prompt_cache_keepalive`（默认 `false`）。保活会在长时间推理期间重新发送提示词，可能产生额外费用。旧配置请删除 `compatibility.prompt_caching`。详见 [Anthropic 提示词缓存](docs/anthropic-messages.md#prompt-caching)。
- `base_url` 必须是**完整的端点**（如 `/v1/responses` 或 `/v1/messages`），而不是主机根地址。
- 模型对象的键必须是上游的确切模型 ID，不是本地别名。
- OpenAI Provider 可在 `models.jsonc` 的 `models` 同级声明 `"service_tiers": ["auto", "default", "flex", "scale", "priority"]`。在 `config.toml` 的任意角色或 `[web_search]` 中加入 `service_tier = "priority"` 即可选择列表内的档位；省略则使用上游项目默认策略。不支持的兼容网关应省略列表，Anthropic 不接受该字段。旧配置的迁移方式见[服务档位](docs/responses-compatible.md#service-tiers)。
- `models.jsonc` 中的 `api_key` 支持字面值字符串，或显式配置的本地辅助程序，例如 `{ "command": "auth", "args": ["--key"], "refresh_interval_seconds": 300 }`。辅助程序按需运行，不经过 shell，其去除首尾空白后的标准输出就是密钥。短期密钥可自动轮换，无需重启；HTTP 401 会触发一次刷新。不支持字符串插值或 API 密钥环境变量覆盖。请妥善保护此文件，只配置可信且无需交互的辅助程序。
- JSONC 支持注释和尾随逗号。Provider 兼容性标志、WebSocket 支持、令牌计数和托管搜索均取决于具体端点。
- `ZEVRIA_CONFIG=/path/to/config.toml` 会选择该 TOML 文件**以及同目录下的 `/path/to/models.jsonc`**，不会更改工作区或技能目录。
- `session.max_model_calls` 已移除。请从现有配置中删除；严格解析会将它视为未知字段并拒绝加载。没有替代的调用次数上限。在任务完成、取消或发生其他错误之前，反复调用工具可能增加运行时间和费用；传输重试与上下文容量仍分别受限。

例如，可将 provider 的字面值 `api_key` 替换为：

```jsonc
"api_key": {
  "command": "auth",
  "args": ["--key"],
  "timeout_seconds": 30,
  "refresh_interval_seconds": 300
}
```

两种协议均支持此形式。辅助程序继承 Zevria 的环境，工作目录是 `models.jsonc` 所在目录，而不是项目工作区。缓存、失败处理和平台细节请参阅[命令提供的 API 密钥](docs/responses-compatible.md#command-provided-api-keys)。

完整配置约定、网关兼容性、thinking 和缓存设置，请参阅 [Responses 兼容 Provider](docs/responses-compatible.md) 或[原生 Claude / Anthropic Messages](docs/anthropic-messages.md)。生成的 Claude 示例启用了拒绝回退；此 provider 与通过 ACP 运行 Claude Code 的 `claude` ensemble agent 相互独立。配置完成后，请在项目工作区中再次运行 `zevria`。

<a id="vim-style-transcript-navigation"></a>
## Vim 风格的对话导航

Zevria 使用 Vim 风格的键盘模式浏览对话、复制内容和折叠对话条目。它**不是完整的 Vim 编辑器**：这些按键控制 Zevria 的终端界面，同一个按键会根据你正在浏览、编写还是选择而有不同作用。

### 记住三种模式

终端工作区采用紧凑单栏。开放式 `Message` 输入区最多显示六行正文，超出后内部滚动。Select 模式用连续底色高亮整条消息的正文或单个内容块，包括缩进、行尾空格和段内空行，不移动文字。只读子会话不显示输入框。参见 [TUI 交互](docs/tui-interaction.md)和[主题](docs/themes.md)。

- **Normal — 浏览。** Zevria 启动时以及提交提示后通常处于此模式。使用 `j` / `k` 滚动，`gg` 跳到顶部，`G` 跳到底部。按 `i` 开始编写，按 `v` 选择对话内容。
- **Insert — 编写。** 在输入框中输入和编辑提示。没有正在进行的补全时，`Enter` 会换行，`Ctrl+Enter` 会提交草稿。按 `Esc` 返回 Normal 模式。
- **Select — 操作对话内容。** 在 Normal 模式下按 `v` 选择一条消息，或快速按两次 `Esc`。选择从当前可见消息开始，不会滚动对话。处于 Message 范围时，使用 `j` / `k` 在消息间移动；按 `Enter` 进入 Block 范围，在该消息的各个部分间移动。按 `Esc` 每次退回一个范围，最后返回 Normal 模式。

`v` 是 Normal 模式的快捷键：在 Insert 模式下，`v` 和 `z` 都是普通文本。如果按 `v` 没有反应，请确认你处于 Normal 模式且当前有可见的对话内容；它不会自动滚动对话来寻找条目。

### 选择模型、思考力度与服务档位

在 Normal、Insert（包括补全）或 Select 模式下按 `Alt+M` 打开模型选择器，
不会提交或修改草稿。选好已配置模型及其支持的推理级别后应用；若 Provider 声明了
`service_tiers`，也可以选择档位或 `unset (omit)`。操作只修改打开时捕获的
Build 或 Plan 分配，**仅作用于当前会话**，不会立即轮换模型，也不改变原有 Build/Plan
模式切换快捷键。桌面端使用 macOS 上的 `Ctrl+Cmd+M`、Windows 和 Linux 上的 `Ctrl+Shift+P`，
或通过 Session 菜单、状态栏模型按钮打开选择器。支持时，推理级别下方会显示档位选项。

可写的交互根会话在空闲时，或在引擎已接收普通 Build/Plan 对话后，都能打开选择器；
等待输出、流式输出和工具往返期间也可以。提交尚未获确认、手动压缩、ensemble、召回或编辑历史、
待答问题、Plan 审批（包括已隐藏的审批）等仍会拦截，子面板也不能修改根模型。
`/model-session` 仅修改本会话；`/model` 在应用时还会保存打开时捕获模式的全局默认值。

在 A 回答时选好 B 并应用，选择器会收起，状态区显示 **当前 A · 下一轮 B（待应用）**。
A 完成本轮的工具后续、重试与收尾；引擎确认 B 已应用后，排队消息才会按原顺序交给 B。
应用前可以重新打开选择器撤销。需要转换或切换失败时，队列保持暂停，可重试、改选或明确选择
**继续用当前模型**。关闭弹层或拒绝转换不会恢复队列。`/new`、恢复和交接只继承已提交的选项。

当精确模型配置和上下文策略不变、仅调整推理级别或档位时，所有可见思考、原生推理/签名/加密内容、
工具记录及不透明检查点都会保留。即使现有历史超出输入上限，此操作也不会触发摘要或压缩。
后续普通对话轮次仍会进行容量检查，并可能正常压缩。真正改变模型配置或上下文策略时，
仍会检查兼容性，并在需要转换上下文时单独请求确认。

### 浏览对话

在 **Normal** 模式下：

- `j` / `k`：向下 / 向上滚动。
- `gg` / `G`：跳到顶部 / 底部。连续按两次 `g` 输入 `gg`。
- `PageDown` / `PageUp`（或 `Ctrl+F` / `Ctrl+B`）：向下 / 向上移动一页。
- `Ctrl+D` / `Ctrl+U`：向下 / 向上移动半页。
- `[` / `]`：跳到上一处 / 下一处轮次起点，包括用户提示和已批准的 Plan 交接。从某轮中间按 `[` 时，先回到当前轮的开头；再按一次才到上一轮。到达首尾后不会循环跳转。

轮次跳转会把目标消息的标题放在**对话内容区域的第一行**；即使最后一轮很短，也会在下方留白以保持对齐。跳转保留折叠状态和草稿，保持 Normal 模式，并暂停自动跟随底部；按 `G` 或 `End` 可恢复跟随。在 Insert 模式下，方括号仍是普通文本，在 Select 模式下不会触发轮次跳转。

在 **Select** 模式下，`j` / `k` 移动选择项，而不是滚动。处于 Message 范围时，它们选择下一条 / 上一条消息；按 `Enter` 进入 Block 范围后，则在该消息的内容块间移动。按一次 `Esc` 返回 Message 范围，再按一次退出 Select 模式。在 Select 模式中，`Ctrl+D` / `Ctrl+U` 会跳到下一条 / 上一条用户消息；与 Normal 模式不同，它们不会按半页滚动。

### 复制消息或工具输出

1. 在 Normal 模式下，将目标内容滚动到可见位置，然后按 `v`。
2. 使用 `j` / `k` 选择消息。按 `y` 将消息内容复制到剪贴板。
3. 若只复制其中一部分，按 `Enter` 进入 Block 范围，再用 `j` / `k` 选择内容块。按 `y` 复制该块的文本或工具参数。
4. 若要复制工具输出，选择其工具块并快速按两次 `y`：`yy`。在 Message 范围中，`yy` 与 `y` 相同，不代表复制工具输出。

### 折叠和展开对话内容

先选择要操作的消息或内容块，然后依次按组合中的两个按键，例如先按 `z`，再按 `a`：

- `za`：切换所选消息（Message 范围）或内容块/条目（Block 范围）的折叠状态。
- `zc`：折叠所选消息或内容块/条目。
- `zo`：展开所选消息、内容块/条目或摘要所代表的全部内容，保留其中的独立折叠状态。
- `zm`：展开每轮对话的最终输出，保留提示首行，并将思考、搜索等活动合并为计数摘要。桌面版对应「View → Fold earlier content」（⇧⌘R / `Ctrl+Shift+R`），标题栏上的同名按钮也可执行此操作。
- `zM`：只展开最后一轮的最终输出。更早的轮次显示提示和回答的首行以及活动计数。桌面版对应「View → Fold older turns」（⌥⇧⌘R / `Alt+Shift+R`）。
- `zR`：在 TUI 中展开全部内容。桌面版「Unfold all」（⌥⌘R / `Ctrl+Shift+A`）则清除当前窗格的批量折叠和手动设置，恢复默认显示。普通工具详情和已完成的思考收起，正在生成的思考展开，完成后自动收起。

`za`、`zc` 和 `zo` 针对当前选中项操作，因此请在 Select 模式下使用。`zm`、`zM` 和 `zR` 在 Normal 模式下也可用。

最终输出是已完成的回答（含引用来源）或已提交的计划。相邻的已折叠活动合为一行，即使跨越多次调用，例如 `2 thoughts · 3 searches · 1 page ✓`。`zM` 下，没有最终输出的轮次只显示提示首行和活动计数；如果最后一轮没有最终输出，也不会展开更早的回答。批量折叠会重新展开它所保留的最终输出，包括手动折叠过的回答；在 `zM` 之后按 `zm`，会恢复较早轮次的最终输出，但不会展开这些轮次的活动。这些操作仅针对当前窗格中已有的内容，新输出仍会展开。折叠只改变显示，不会编辑对话记录，也不会改变 Zevria 发给模型的内容。

### 简短练习

Zevria 回复后，你会回到 Normal 模式。试试以下步骤：

1. 按 `G` 滚动到对话底部，然后按 `v` 选择当前可见消息。
2. 按 `k` 移到上一条消息，或按 `j` 再向前移动。
3. 按 `Enter` 查看该消息的内容块。用 `j` / `k` 移动，再按 `y` 复制内容块；在工具块上按 `yy` 可复制工具输出。
4. 按 `Esc` 返回 Message 范围，然后按 `za` 折叠或展开该消息。再按一次 `Esc` 退出 Select 模式。
5. 按 `i` 开始另一条提示，输入内容后按 `Ctrl+Enter` 提交。响应生成期间，Zevria 会回到 Normal 模式。

按 `y` 复制内容；`Ctrl+C` 不是复制命令，可能会取消正在进行的工作。其他常用按键见下方的[终端 UI 控件](#using-the-terminal-ui)章节。

<a id="collaborative-plan-writing"></a>
## 协作编写计划

如果希望多个智能体一起探索任务，并在实现前协助形成一份明确的计划，请使用 `/ensemble-plan`。Zevria 会启动相互独立的 ACP 计划工作智能体并收集各自方案。所有参与者都明确确认其当前方案后，Zevria 才会发布最终计划。存在多个工作智能体时，Zevria 会核实证据并综合方案。这不同于 `/orchestrate`：后者会为 Build 请求委派实现子任务。Ensemble 工作智能体负责提出和讨论计划，不会实现计划。

### 1. 准备智能体

Zevria 自身必须配置好工作用的 provider/model，以完成根计划的综合步骤。工作智能体也必须已配置并可启动。新配置默认在计划和审查中使用 Codex、Claude Code、Antigravity CLI 和 Zevria。Codex 和 Claude Code 条目通过 `npx` 启动 ACP 适配器；Antigravity 直接运行 `agy acp`。请确保所需的可执行文件在 `PATH` 中，并按各外部智能体的常规 CLI 流程完成身份验证。Zevria 无法替你登录外部智能体。

如果**只想使用 Codex 和 Claude Code** 作为工作智能体，请在 `~/.zevria/config.toml` 的 `[ensemble]` 部分设置 `plan_agents`。如果该表已存在，请替换其 `plan_agents` 值，不要再添加第二个 `[ensemble]` 表：

```toml
[ensemble]
plan_agents = ["codex", "claude"]
```

这里的名称是配置 ID（`codex` 和 `claude`）；界面上显示的工作智能体名称分别是 **Codex** 和 **Claude Code**。此设置只选择工作智能体，不会更改 Zevria 的根综合模型；后者仍使用已配置的 Plan 角色。自定义智能体和设置详情请参阅 [ensemble 配置指南](docs/ensemble.md#configuration-and-resource-lifetime)。

### 2. 启动计划流程

在根输入框中按 `i`，输入 `/ensemble-plan` 和清晰的任务描述。请说明目标、约束、重要的现有行为，以及希望最终计划涵盖的内容。例如：

```text
/ensemble-plan 为大型文件设计一个可续传上传功能。
比较简单实现与分块实现。保留现有的取消行为，指出可能涉及的文件和测试，
并说明哪些假设需要我做决定。请返回分步实施计划；不要修改代码。
```

按 `Ctrl+Enter` 提交。Zevria 会启动已配置的工作智能体，其进度和方案会显示在 ensemble 对话中。

### 3. 审阅方案并要求修改

在根对话中按 `v` 选择 ensemble 消息，然后按 `Enter` 进入 Block 范围。使用 `j` / `k` 移动到某个工作智能体的行，再按 `Enter` 打开它的面板。阅读其方案；如有帮助，可与另一位工作智能体的面板比较。按 `Ctrl+O` 返回根 ensemble。每个工作智能体都有自己的对话和方案。

工作智能体完成任务，**不等于**确认其方案。若要要求修改，请在该工作智能体的面板中按 `i`，输入普通反馈（例如“补充迁移路径，并为上传中断编写测试”），然后按 `Ctrl+Enter`。反馈被接受后，该工作智能体之前的确认会撤销。等待它发布完整的新 Markdown 计划，审阅新版本并确认。

方案准备就绪后，在该工作智能体的面板中按 `i`，输入 `/confirm`，再按 `Ctrl+Enter`。这会确认当前显示的确切修订版本，将其纳入 ensemble 的最终计划；这**不会授权修改代码**。每个参与的工作智能体都必须确认当前方案。Zevria 不会擅自将未确认或失败的工作智能体视为已批准。

### 4. 获取综合计划，并决定是否实施

所有仍参与的工作智能体都明确确认当前方案后，Zevria 才会完成计划流程。如果有多个工作智能体，Zevria 会检查相关证据并综合方案；如果仍有重要偏好未解决，它可能会向你提问。如果启动流程时恰好只有一个工作智能体，Zevria 会原样发布该工作智能体确认过的 Markdown，而不会再让第二个模型改写。

已发布的计划只是规划结果，**不会自动开始实施**。准备好修改后，请用 `/implement` 为已批准的版本启动独立 Build 会话。其他工作智能体控制、故障恢复和边缘情况，请参阅完整的 [ensemble 指南](docs/ensemble.md)。

Plan 会话记录会预留一个 Build 会话 ID。若启动失败且 Build 尚未写入首份记录，请恢复原 Plan 并重试 `/implement`。一旦写入，即使任务失败或取消，也应恢复已关联的 Build，在其中用 `/review-implementation` 请求审查，再在原 Plan 中用 `/fix-implementation` 请求修复。不支持单独删除其中一份会话记录。旧审批若未预留 ID，请恢复原 Build 或重新审批计划。

<a id="using-the-terminal-ui"></a>
## 使用终端 UI

上文的 [Vim 风格对话导航](#vim-style-transcript-navigation)介绍了模式、提示提交、移动、复制和折叠；[协作编写计划](#collaborative-plan-writing)介绍了 `/ensemble-plan`。本节介绍其他终端 UI 控件和弹窗。

在 Insert 模式中输入 `/` 可浏览内置命令补全。按 `Enter` 接受高亮行；仅当整个草稿是有效且不需要参数的内置命令时，才会立即执行。需要提示文本的命令、技能和文件引用只会补全文本；若草稿末尾还有其他内容或附加了图片，也不会自动执行。没有匹配结果时按 `Enter` 不会产生操作。

根输入框和仍在运行的计划工作智能体输入框，在工作待处理或运行期间仍可编辑。在根面板中，按 `Ctrl+Enter` 可将普通提示（包括图片）、`/orchestrate` 和 `$skill` 后续消息加入可见的先进先出队列，最多 20 条，仅保存在内存中。先前工作完全结束后，每条消息会按入队时的 Build/Plan 模式单独运行。请求取消、失败/拒绝、新的 Ready Plan 或模式不匹配都会暂停队列，直到明确发送；仅做出 Plan 决定不会恢复队列。空闲且暂停时，直接发送新的提示类工作会先于队列执行并恢复队列。队列未发送完或清空前，不能替换会话。计划工作智能体的提交规则不变。确认消息不会清除更新的草稿。历史面板和冻结面板为只读。

| 按键 | 操作 |
| --- | --- |
| `Shift+Tab` | 在 Build 和 Plan 之间切换。 |
| `Ctrl+V` | 在 Insert 模式下优先粘贴 Windows 剪贴板文件列表中的图片；无文件列表时依次尝试位图、非空文本。 |
| `Home` / `End` | 将焦点所在编辑器、列表、对话或对话框中的光标移到开头 / 末尾。 |
| `Tab` / `Ctrl+I` | 可导航面板时打开最新子面板；补全激活时仅接受高亮文本。 |
| `r` | 在 Normal 模式且输入框为空时，恢复暂存的、被拒绝的草稿。 |
| 忙碌时 `Ctrl+Enter` | 将根面板的普通提示、`/orchestrate` 或 `$skill` 后续消息入队并返回 Normal；内置控制和 ensemble 不入队。 |
| `e` | 在根面板 Normal 模式、输入框为空且可编辑、未处于历史草稿编辑状态时，编辑最新的队列草稿，保留图片和撤销历史。 |
| 空输入框上的 `Enter` / `Ctrl+Enter` | 根面板空闲时，按显示的入队模式发送队首消息并恢复队列，即使还在等待引擎空闲屏障。使用 Normal Enter（有待重试的新会话计划交接时除外）或 Insert Ctrl+Enter。 |
| `Ctrl+C` | 仅作用于当前焦点区域：输入框先清空草稿；对话区取消符合条件的本地工作并暂停后续队列。空闲时先清空根队列，再按一次才退出。对话框仅在本地关闭或取消。 |

Plan 审阅默认选中 **Revise（修改）**。使用方向键、数字键或 `n` 进行选择；按 `Enter` 执行当前符合条件的选项。按 `Esc` 和 `Ctrl+C` 只会隐藏审阅界面，不会批准或修改计划；按 `p` 可重新打开。隐藏的 Ready Plan 仍要求你明确决定后，才能提交新工作。取消和所有权详情请参阅 [TUI 交互约定](docs/tui-interaction.md)。

在 Windows 上，可用文件资源管理器或提供系统文件列表的应用的 **复制** 操作粘贴图片文件；**复制文件路径** 得到的是文本，不会打开对应文件。TUI 仅读取本地 NTFS 或 ReFS 驱动器上的普通文件；任一条目无效时整批拒绝并显示本地错误。合规 GIF 保留动画，多选时一次 `Ctrl+Z` 即可撤销整批粘贴。粘贴不会发送图片；提交后，图片会嵌入保存的会话历史。剪贴板图片输入需要桌面剪贴板访问权限，并且终端要能转发按键。限制以及无头/SSH 环境说明见[图片输入](docs/image-input.md)。

### 引用工作区文件

在 Insert 模式中，可在草稿开头或空白字符之后输入 `@`，然后按文件名或相对路径搜索。例如，`Explain @app` 可以补全为 `Explain @crates/tui/src/app.rs `。引用也适用于多行提示、同一提示中多次引用以及技能/ensemble 参数中。电子邮件地址和转义后的 `\@` 仍按普通文本处理。

**Files** 弹窗会显示完整路径。使用 Up/Down、PageUp/PageDown 和 Home/End 选择；按 Enter、Tab 或 Ctrl+I 插入，但不会提交。加载中或空结果行不能被接受。按 Esc 会关闭弹窗但保留查询；更改查询或光标位置可以重新打开。Ctrl+Enter 始终提交实际草稿，即使存在尚未解析的引用也一样，不会接受当前高亮结果。

选择结果**只是插入文本，不会附加文件内容**。含空格、引号或反斜杠的路径使用可逆的引号形式，例如 `@"docs/my file.md"`；在引号内，`\"` 表示引号，`\\` 表示反斜杠。已有图片和周围草稿文本都会保留；一次撤销即可还原查询文本。

搜索使用启动时捕获的工作区，而不是 Git 根目录。它遵循 `.gitignore`、`.ignore` 和适用的父目录/Git 排除规则，即使当前目录不在 Git 仓库中也一样。未被忽略的隐藏文件、配置文件和二进制文件也会纳入索引；`.git` 元数据、目录、根目录外或失效的符号链接，以及不安全的名称都不可选。不会遍历指向目录的符号链接。索引会在后台延迟构建，并在弹窗再次打开时刷新；刷新期间可能仍显示缓存的建议。达到限制或遇到不可读/省略条目时，会显示 **Partial index（索引不完整）** 状态，而不会暗示索引完整。系统不监视文件系统变化；引用也不是文件快照，更不保证路径之后仍然存在。限制和生命周期详情请参阅[文件引用约定](docs/tui-interaction.md#workspace-file-references)。

### 选择工作流

| 命令 | 工作流 |
| --- | --- |
| `/build` | 在当前工作区实施，可选择只读 Explore 子任务。 |
| `/plan` | 调查、逐步保存和编辑计划草稿，再提交审批；不实施更改。 |

普通 Build 可以使用 Explore，但不能启动 Builder。`/orchestrate <prompt>` 必须在同一个 `launch_subtasks` 批次中至少启动两个不同且已接受的子任务；它不是持续生效的模式。父任务也可以自行调查并直接实施，然后整合和验证结果。调度器必须配置 `session.max_concurrent_subtasks >= 2`。分别启动单个子任务不符合要求；如果始终无法满足委派条件，最多经过一次纠正性续接后就会失败。下一条提示会恢复为普通 Build。

单独输入 `/orchestrate` 会保留草稿并要求你补充提示。`/build` 和 `/orchestrate <prompt>` 都不会批准或修改待处理的 Plan；请明确处理该计划。包含已移除 Orchestrate 模式的旧对话记录会被拒绝，且不会被改写；请改为启动新的 Build 会话。

其他常用命令：

| 命令 | 用途 |
| --- | --- |
| `/new` | 在此工作区启动空白 Build 对话，保留两种模式各自的模型设置。 |
| `/resume` | 选择此工作区中的先前会话。 |
| `/compact` | 将当前模型上下文压缩为已保存的检查点。 |
| `/model` | 选择此角色的模型、推理级别和可选档位，并保存到会话及全局配置。 |
| `/model-session` | 选择当前模式的模型、推理级别和可选档位，在重置或恢复时保留，不更改全局默认值。 |
| `/skills` | 查看、启用、禁用和重新加载本地技能。 |
| `/ensemble-review <prompt>` | 收集独立 ACP 审阅意见并综合成只读审阅结果。 |
| `/side [问题]`、`/btw [问题]` | 打开只读支线对话，不打断主会话。 |

Build 和 Plan 各自独立保存提供商、模型、推理级别和可选档位；切换模式、执行 `/new` 或
`/implement`（包括审批对话框中的等效操作）都会保留这两组选项。
在空闲的关联 Build 会话中运行 `/review-implementation`；即使上次 Build 失败、取消，或只有手动修改，也可以发起审查。每个实施版本首次审查时，原 Plan 会话收到 `Review the current implementation against your plan`，并根据对话中已有的计划进行只读审查，不会自动启动修复。
工具目录有变化时，无需额外发送 Plan 消息。审查沿用已声明的工具，执行时仍检查当前只读权限。若目标会话已打开但任务未能启动，TUI 和 Desktop 会在目标会话显示原因。

在原 Plan 会话运行 `/fix-implementation`，即可把最近一次完成的审查回复原样发回对应的 Build 会话，作为普通 Build 请求执行。两个命令都不接受参数；只要目标 Build 会话空闲，就可以再次修复。

如果针对最近一次审查的修复已完成，复审会把该次修复以来 Build 最新一条已完成的回复原样发给 Plan，也可以是后续普通 Build 轮次的回复。只读 `PostFixReply` 指令要求 Plan 将 Build 的说法视为未经核实的说明，并直接重新检查工作区。若没有可用的非空完整回复，就使用固定的修复后复审提示。如果修复失败或在完成前被取消，则提示 Plan 检查是否有部分修改，不转发未完成的 Build 输出。如果没有针对最近一次审查的新修复（例如手动修改后），则使用中性的复审提示，请 Plan 结合计划和上次审查直接重新检查工作区。

提示项仅显示在收到任务的会话中，默认折叠。终端中选中提示项后按 `z` 或 `Enter` 展开或折叠，按 `y` 复制完整原文；Desktop 中点击展开，使用 **Copy** 复制原文。

新会话中的实施使用已保存的 **Build** 选项，而不是 Plan 的模型。`/new` 清空对话、
Plan 状态及已激活技能历史，不会自动请求模型，也不会重置模型偏好，即使配置默认值已改变。
独立启动的会话使用当前默认值；`/resume` 和 `--continue` 则恢复目标对话记录中的两组选项。
`/model-session` 从不写入配置；`/model` 还会保存所选模式的全局默认值。

#### Side Chat

通过 `/side <问题>` 或 `/btw <问题>`，可在主会话运行时并行提问。Desktop 使用 `⇧⌘S`（Windows：`Ctrl+Shift+L`）；也可以选中主会话的对话或 Diff 文本后点击 **Ask in Side Chat**。主输入框和支线输入框都可以用附件按钮选图、粘贴图片或拖入图片文件，也支持带图发送 `/side <问题>`。

在 Desktop 支线内选中对话或代码，按 `⌘L`（Windows：`Ctrl+L`）或右键选择 **Quote selection**，即可把快照加入本支线草稿，不会自动发送。从这条支线按 `⌘P`（Windows：`Ctrl+P`）打开文件，也能把文件选区引到同一草稿。两类卡片可分别展开检查、移除，共限 8 条，每条 32 KiB，合计 64 KiB。补充问题或图片后才能发送；发送时快照会提供给模型并保存在历史中。

`⌘I` 聚焦支线，或在输入框和对话间切换；`⌘T` 新建空白支线。焦点在支线内时，`Ctrl+Tab` / `Ctrl+Shift+Tab` 循环切签，`⌘1`…`⌘9` 按顺序直达，`⇧⌘Enter` 展开或还原，`⌘.` 仅停止当前支线轮次，`⌘W` 收起面板。Windows 将 `⌘` 换成 `Ctrl`，`⇧` 表示 `Shift`。按 `⌘/` 或 `Ctrl+/` 可查看 **Side Chat** 快捷键分组。

TUI 使用 `Alt+B` 打开支线列表。按 `v` 选中消息，再按 `Enter` 进入块；在已展开的块上按 `Enter` 进入 Vim 文本选区。用 `v` 逐字符选取、`V` 按行选取、`s` 提问、`y` 复制。也可以用终端原生选区复制文本，再在列表按 `p`（或输入 `/side --clip`）。在支线内按 `m` 把摘录插入主草稿，按 `Ctrl+O` 返回主会话。

支线空闲时，可在 Desktop 的 Copy 旁点击 **Edit and resend**，或在 TUI 选中问题或其中的块后按 `Ctrl+E`，调回本支线已发送的问题（包括首问）。`Esc` 恢复原草稿。引擎接受重发后，才会替换该问题及其后的本支线内容；父会话、其他支线和已发送的引用不变。新的 `@side` 引用使用改写后已提交的回答。编辑不排队；Desktop 的 `↑` 仍只调回未发送的排队项，TUI 支线没有队列。

Side Chat 独立保存继承历史和模型设置。首轮保留父会话的可缓存请求前缀，是否命中由 provider 决定。支线的 `command` 使用独立任务注册表在前台运行 shell 命令，并限制运行时间和输出量。运行时拒绝 `background: true`，也不提供结构化文件写入工具；shell 本身不是文件系统沙箱，只读查看由指令约束。其他可用工具包括读取图片、读取技能资源、已配置的网页搜索，以及 Plan 允许且声明为只读的 MCP 工具。

支线不会自动把结论写进主会话：请主动引用回答，或提交 `@side:<id>`（可加 `#<轮次>`）。Desktop 在原消息下方显示可展开的引用芯片，可查看摘录并打开对应支线；TUI 在同一位置显示简短引用标签。

### 从命令行恢复会话

```sh
zevria --continue
# 简写：
zevria -c
```

这两个命令都会恢复当前工作区中最近的会话。若要选择更早的会话，请在 UI 中使用 `/resume`。

## 项目指导与技能

将共享项目指令放在 `<workspace>/AGENTS.md`，将个人默认设置放在 `~/.zevria/AGENTS.md`。Zevria 会在打开或恢复会话时读取这些文件；项目指导优先于冲突的全局指导。它不会搜索祖先目录或嵌套目录；修改指导文件后，需要重新打开或恢复会话才会生效。平台和文件安全限制请参阅[指导文件说明](docs/guidance.md)。

Zevria 提供两个内置技能，无需安装。可以用自然语言提出请求：

- `skill-creator`：“创建一个用于审查迁移的项目技能。”
- `mcp-setup`：“添加地址为 `https://notes.example.org/mcp` 的 `notes` MCP 服务器。”

也可以在 TUI 中用 `$skill-creator` 或 `$mcp-setup` 显式调用，或在 ACP 中将技能名称传给 `_zevria/skills/invoke`。[`mcp-setup`](docs/mcp.md) 还可指导迁移、权限调整和故障排查。导入内容只是数据，并不授权执行命令、运行凭据助手或连接端点。技能先离线检查配置，再单独报告已获授权且已启用的目标的在线探测结果。这是给模型的指导，不是自动导入器，也不构成安全边界。已在使用 MCP 的会话可在空闲时打开 `/mcp` 并按 `R` 加载变更；首次配置需新建或重新打开会话。

**MCP 配置**：全局 `[mcp]` 设置（总开关 `enabled`、默认超时与输出预算）放在 `config.toml`；服务器定义直接以顶层 `[<名称>]` 表的形式放在同目录的 `mcp.toml`（默认 `~/.zevria/mcp.toml`，设置 `ZEVRIA_CONFIG=/x/work.toml` 时为 `/x/mcp.toml`）。如仍有旧 `[mcp.servers.*]` 配置，请手动移到 `mcp.toml` 并去掉 `mcp.servers.` 前缀，检查重名并保留权限限制。工程可共享 `<工作区>/.zevria/mcp.toml` 中不含密钥的服务器定义。工程配置自动生效，无需确认。即使禁用，工程条目也会整条替换同名全局条目；启停直接写回来源文件。首次提问可能运行工程指定的命令和凭据助手，请先检查文件，可用 `zevria mcp list` 离线查看。[配置和生效步骤](docs/mcp.md#share-project-servers)。

安装的技能存放在 `~/.zevria/skills/`（全局）或 `<workspace>/.zevria/skills/`（项目）。同名技能的优先级为**项目 > 全局 > 内置**。仅允许显式调用的自定义技能仍会覆盖内置版本，但不会作为可由模型首次选择的技能展示。用 `/skills` 或 `zevria skills list` 查看候选项；启用或禁用按名称作用于所有来源，并且需要已有配置文件。重新加载遇到不完整扫描时会失败并保留原目录视图。技能首次激活后，会话会保留该快照；要使用更新后的版本，请开启新会话。内置技能只有正文；`skill_read` 需要已激活且启用的包技能。布局、验证和管理命令见[技能指南](docs/skills.md)。

## 编辑器集成

ACP 客户端可以不启动终端 UI，直接运行 Zevria：

```sh
zevria --acp
```

请先完成 provider 配置。该命令会通过 stdin/stdout 提供以换行符分隔的 JSON-RPC 服务；它是 ACP 服务器，不是一次性提示 CLI。关于客户端集成、会话处理、能力和单独的 ensemble 工作智能体配置文件，请参阅 [ACP 智能体指南](docs/acp-agent.md)。

## 存储与安全

关于发送给 provider 的数据、本地保留与删除控制，请参阅[隐私政策（英文）](PRIVACY.md)。

Zevria 使用当前用户的文件系统和进程权限执行工具。**它不提供操作系统级沙箱。** Plan/Explore 限制和委派工作区所有权都不构成安全隔离。ACP 前端不会在运行工具前向客户端请求许可。处理不可信工作时，请使用权限受限的操作系统账户、容器、虚拟机或沙箱。

在 Windows、Linux 和 macOS 上，工作区历史和生成的产物都保存在 `<workspace>/.zevria/` 下的 `sessions/`、`subsessions/`、`ensemble-sessions/`、`agent-runs/`、`plans/` 和 `side-chats/` 中。继续或恢复会话以及 ACP 会话列表均不会查找旧的 `.zevria/windows/`。日志默认保存在 `~/.zevria/logs/`。对话、工具输出和提交的图片可能包含敏感源材料；图片会以 Base64 形式嵌入纯文本历史记录并长期保存。请保护这些文件，勿将凭据提交到版本控制，并注意提示和相关工具输出会发送给配置的 provider。

`zevria clean` 会**不经确认就删除上面列出的六个目录**，无论其中的数据由哪个操作系统写入。执行前请先停止所有使用该工作区的会话和工作智能体，并备份需要保留的状态。该命令会保留 `.zevria/windows/`、项目技能和其他未列出的文件，不会删除全局日志或 provider 保存的数据。统一目录布局不保证跨平台或跨文件系统的并发访问安全；进程之间必须使用兼容的文件锁。

旧版本可能在 `.zevria/implementations/` 留有敏感数据。Zevria 不再管理此目录，`zevria clean` 也不会删除它；如不再需要，请手动删除。

## 开发

在仓库根目录运行：

```sh
cargo build --workspace --locked
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
# macOS 原生桌面前端（CLI 使用 -p zevria）：
cargo run -p zevria-desktop --locked --release -- /absolute/path/to/workspace
```

工作区主要目录：

| 目录 | 职责 |
| --- | --- |
| `crates/zevria` | CLI 入口和终端启动。 |
| `crates/desktop`（`zevria-desktop`） | macOS 和 x64 Windows 的原生 GPUI 前端；Linux 提供不依赖 GPUI 的路由与测试，以及提示改用 CLI 的占位程序。 |
| `crates/host`（`zevria-host`） | 前端无关的配置、会话生命周期、恢复、发现和宿主服务。 |
| `crates/presentation` | 原生前端共享的会话 reducer、生命周期/Plan 状态、语义块及命令/补全语法。 |
| `crates/core`、`crates/session-api` | 会话引擎以及前端/provider 契约。 |
| `crates/provider`、`crates/responses` | 模型路由和 Responses 传输/回放。 |
| `crates/acp`、`crates/ensemble` | ACP 前端和多智能体工作流。 |
| `crates/tui`、`crates/tui-input`、`crates/tui-widgets` | 终端界面、输入、渲染和终端主题适配器。 |
| `crates/theme` | 不依赖 Ratatui 的语义 sRGB 令牌、主题生成、持久化和验证。 |
| 其他工作区 crate | 共享值、指令、模型、工作流、工具和对话记录。 |

桌面版与 CLI 共用 host、会话模型和锁文件。GPUI 和 RaTeX 只用于原生桌面构建，不会进入 CLI 的依赖图。

在 **x64 Windows** 上安装 Rust MSVC 工具链、C++ 生成工具和 Windows SDK 后，可在 PowerShell 中运行：

```powershell
cargo run --locked --release -p zevria-desktop -- 'C:\Projects\我的工作区'
```

不带路径时可选择工作区；传入 `.` 打开当前目录，或使用 `--continue` 恢复当前目录中的最近会话。Git for Windows 的 Bash 和原生 RTK 是命令工具的前置依赖，不影响打开 GUI。参阅[桌面设置](docs/desktop.md#build-and-run)和[无需 Fn 的 Windows 快捷键](docs/desktop.md#keyboard-shortcuts)。

`python tools/package-windows-desktop.py` 可构建并测试**未签名的 Windows 开发 ZIP**。CI 仅在显式选择的手动构建中将其上传为 Actions 构建产物，不发布 Release，也不纳入 CLI 安装程序。

关于 crate 边界和数据流，请参阅[架构说明](docs/architecture.md)。贡献代码时请遵循 [AGENTS.md](AGENTS.md)；所有更改都必须保留 provider 可缓存的提示前缀。

## 延伸阅读

- [Provider 配置与兼容性](docs/responses-compatible.md)
- [基于 ACP 的计划与审阅](docs/ensemble.md)
- [将 Zevria 作为 ACP 智能体运行](docs/acp-agent.md)
- [自动项目指导](docs/guidance.md)
- [本地技能](docs/skills.md)
- [图片输入与剪贴板行为](docs/image-input.md)
- [终端主题](docs/themes.md)
- [检查策略及其限制](docs/instructions/inspection-policy.md)
- [架构说明](docs/architecture.md)

## 友情链接

[Linux.Do](https://linux.do/) — 一个全新的理想社区。
