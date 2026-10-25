# TransPop 可用性分析报告

> 分析范围：全量源码（前端 `src/`、Rust 端 `src-tauri/src/`、`tauri.conf.json`、capabilities），版本 v0.2.12，分支 `claude/project-usability-analysis-9f1319`。
> 结论先行：**代码工程质量相当好**（分层清晰、错误码契约、密钥加密、有单测），但产品交互层存在数个互相叠加的设计缺陷，其中三个直接摧毁核心流程，「超级无敌难用」的反馈完全可以从代码中解释。

---

## 一、项目全貌

| 层 | 技术 | 说明 |
| --- | --- | --- |
| 桌面壳 | Tauri 2 | 无边框/透明/置顶/隐藏任务栏窗口，720×420（最大 900×600） |
| 前端 | Next.js 15 (静态导出) + React 19 + Zustand + Tailwind v4 | 3 个路由：`/`（翻译）、`/history`、`/settings` |
| 后端 | Rust 分层架构 | commands → application → domain → infrastructure |
| 存储 | SQLite + AES-GCM + OS keyring | 设置/历史本地化，密钥加密落盘 |

核心交互模型：全局快捷键唤起弹窗 → 粘贴文本 → 停止输入 1 秒自动翻译（或 Enter 立即翻译）→ 失焦自动隐藏。

---

## 二、P0：直接摧毁使用流程的问题

### P0-1 失焦即隐藏窗口是硬编码的，与设置页互相残杀 ⭐ 最大嫌疑

- [lib.rs:87-91](../src-tauri/src/lib.rs#L87)：`WindowEvent::Focused(false)` 无条件 `window.hide()`，不区分当前在哪个页面，设置里也**没有任何「钉住/失焦不隐藏」开关**（`settings/types.ts` 全部字段核对过）。
- 设置页里填 Base URL / API Key 到一半 → 切到浏览器去复制 Key → **窗口瞬间消失**。
- 回来按快捷键唤起 → [app-shell.tsx:98-100](../src/features/shell/hooks/../shell/components/../../layouts/app-shell.tsx#L98) 的 `onFocusInput` 处理器执行 `router.push("/")`，**强制拉回翻译页**，设置页填了一半的表单全部丢失。

首次使用必经「配置 API」流程，而这个流程被上述组合完整摧毁：*填一半 → 查个 Key → 窗口没了 → 再唤起 → 设置页没了*。这是「超级无敌难用」的第一来源。

### P0-2 错误信息两层脱敏，用户完全无法自助排障

错误链路经过两次「降级」，最终所有失败都是同一句话：

1. **Rust 层**（[app_error.rs:103-106](../src-tauri/src/shared/app_error.rs#L103)）：HTTP 401（Key 错）、404（URL/接口类型错）、模型名不存在、余额不足……全部只写日志，给前端的统一是「无法连接翻译服务，请检查网络」。供应商返回的具体 message（[http_translator.rs:63-69](../src-tauri/src/infrastructure/http_translator.rs#L63) 明明取到了）被丢弃。
2. **前端层**（[app-store.ts:183-187](../src/stores/app-store.ts#L183)）：连后端已脱敏的 `message` 都不展示，`REQUEST_FAILED` / `RESPONSE_PARSE_FAILED` / 超时一律显示「无法完成翻译，请重试或检查网络连接」。

后果：用户把 Base URL 少写 `/v1`、Key 粘错、模型名拼错，看到的都是同一句「检查网络连接」——**诊断方向完全被误导**。设置页也没有「测试连接」按钮。新手在此 100% 卡死。

### P0-3 首次使用门槛：必须自备 OpenAI 兼容 API，且零辅助

- 无任何内置/免费翻译引擎，装上即「不可用」，直到用户自己去申请 API Key。
- 模型名需要**手输**（[api-group.tsx:75-83](../src/features/settings/components/api-group.tsx#L75)），没有从 `/models` 拉取列表，没有服务商预设。README 里写了 Kimi/Qwen 示例，但 UI 里完全没有。
- 默认 `api.openai.com` + `gpt-5.4`（[types.ts:38-52](../src/features/settings/types.ts#L38)）：大陆用户第一反应就是连不上，再叠加 P0-2 看不到真实错误。

### P0-4 没有划词/剪贴板翻译，每轮交互四步起步

- capabilities 里剪贴板**只有写权限**（`clipboard-manager:allow-write-text`），读权限未授予——剪贴板翻译在架构上就没做。
- 实际操作路径：`Alt+Space`（唤起）→ `Cmd+V`（粘贴）→ 等 1 秒（自动翻译）→ `Esc`（关闭）。竞品（Bob、EasyDict、PopClip）的「选中即译」「剪贴板监听」「OCR」全部缺失，而这类工具的用户恰恰是被这些交互惯坏的。

---

## 三、P1：高频摩擦

### P1-1 默认快捷键与文档不符，且是 macOS 系统冲突键

- README 写「默认 `Alt + Space`」，代码默认是 **`Alt + \``**（[types.ts:46](../src/features/settings/types.ts#L46)）。文档与实现不一致。
- macOS 上 ``Option+` `` 是系统级「同一应用内切换窗口」快捷键，用户开箱大概率注册失败/行为怪异，直接撞上 P1-2 的注销竞态。

### P1-2 设置每敲一个字符就注销并重注册全局快捷键

- [use-app-bootstrap.ts:80-94](../src/features/shell/hooks/use-app-bootstrap.ts#L80)：`settings` 任意字段变化 → `saveSettings`（SQLite 写）+ `applyShortcut`（IPC）。**无防抖**——在 Base URL 里打 30 个字符 = 30 次落库 + 30 次快捷键重注册。
- [os_shortcut.rs:35-48](../src-tauri/src/infrastructure/os_shortcut.rs#L35)：`apply` 是先 `unregister_all` 再 `register`。如果新组合注册失败，**旧快捷键已经没了**，且不会回滚。此时唯一唤起入口是托盘，叠加 P0-1 的失焦隐藏，用户会认为「软件彻底坏了」。

### P1-3 中文输入法按 Enter 上屏会误触发翻译

- [translation-view.tsx:72-76](../src/features/translation/components/translation-view.tsx#L72) 只判断 `event.key === "Enter" && !event.shiftKey`，**没有检查 `isComposing`**。IME 组词/上屏的 Enter 会直接触发翻译半截句子（LLM 按次计费）。
- 同文件 80-89 行：行首按 `↑` 回看历史，也会与 IME 候选词导航冲突。
- 目标用户恰是中英互译人群，此问题命中核心场景。

### P1-4 自动翻译无守门，渐进输入 = 多次请求多次计费

- 停止输入 1 秒即发请求（[translation-view.tsx:62-70](../src/features/translation/components/translation-view.tsx#L62)），`dedupe` 只拦「完全相同的文本」。长句分段输入（尤其 IME 分段上屏）会产生一串渐进请求，每条都计费。
- **设置里没有「关闭自动翻译」的开关**（全部设置项核对过），只有 autoCopy/智能语言等。

### P1-5 语言能力过窄且无法临时切换

- 目标语言固定 7 种（[constants.ts:7-15](../src/lib/constants.ts#L7)），无自定义输入。
- 智能模式用 `\p{Script=Han}` 判断（[language.ts:15](../src/features/translation/language.ts#L15)）：**日文汉字文本会被判为中文 → 译成英文**，未检测平假名/片假名。
- 翻译界面没有临时目标语言切换（想英→日必须去设置页改全局默认，再撞 P0-1）。

---

## 四、P2：体验粗糙

| # | 问题 | 位置 |
| --- | --- | --- |
| 1 | 设置 8 个卡片挤在 720×420（maxHeight 600）无边框小窗里纵向滚动 | [tauri.conf.json:17-30](../src-tauri/tauri.conf.json#L17) |
| 2 | 窗口每次启动强制居中，不跟随鼠标/记忆上次位置 | [window_adapter.rs:58-65](../src-tauri/src/infrastructure/window_adapter.rs#L58) |
| 3 | 60s 总超时期间只有骨架屏，无进度、无取消 | [http_translator.rs:23](../src-tauri/src/infrastructure/http_translator.rs#L23) |
| 4 | 快捷键录制无法用 Esc 取消，只能等 blur | [shortcut-group.tsx:40-62](../src/features/settings/components/shortcut-group.tsx#L40) |
| 5 | API Key 输入框 `type="password"` 且无「显示明文」切换 | [api-group.tsx:88-100](../src/features/settings/components/api-group.tsx#L88) |
| 6 | `saveSettings` 响应回来后 `setSettings(saved)` 整体替换，可能覆盖用户保存往返期间继续输入的字段 | [use-app-bootstrap.ts:84-87](../src/features/shell/hooks/use-app-bootstrap.ts#L84) |
| 7 | 模型输出非法 JSON 时整段当译文展示（模型输出道歉/说明文字会直接进结果框） | [translation/mod.rs:220-230](../src-tauri/src/domain/translation/mod.rs#L220) |
| 8 | 托盘只有「显示窗口/退出」，没有「暂停失焦隐藏」「打开设置」等高频项 | [tray.rs:19-24](../src-tauri/src/infrastructure/tray.rs#L19) |
| 9 | 历史 100 条、弹窗内只露 3 条；「使用」回填后不翻译也不提示 | [recent-history.tsx](../src/features/history/components/recent-history.tsx) |
| 10 | 输入上限 10000 字符但无任何前置提示，超限才报错 | [translation/mod.rs:54-65](../src-tauri/src/domain/translation/mod.rs#L54) |
| 11 | 命令面板条目里标了 `R`/`H`/`S`/`⌫` 快捷键，实际这些键并未实现 | [command-palette.tsx:16-24](../src/features/shell/components/command-palette.tsx#L16) |
| 12 | 主题只有 system/light/dark 三态按钮 + 字体缩放 0.9–1.2，但窗口透明背景对深色壁纸无适配说明 | [appearance-group.tsx](../src/features/settings/components/appearance-group.tsx) |

---

## 五、做得好的地方（应保留）

- **架构规范**：Rust 四层单向依赖、IPC 信封 `{ok, data|error}`、稳定错误码、DTO camelCase 映射，全部落实且有测试（`domain/settings/tests.rs`、`domain/translation/tests.rs`、两个 service 的 fake 注入测试）。
- **安全**：API Key AES-256-GCM 加密 + keyring 主密钥；密钥只经 Bearer 发往「设置中保存的地址」（后端拒收前端传来的 endpoint，防 SSRF 式滥用）；capability 最小权限。
- **前端状态覆盖**：五类视图状态（loading/error/empty/success/密钥缺失引导）在翻译页和历史页都有落地；请求竞态守卫（`translate-guard.ts`）设计干净。
- **命令面板、⌘K、Esc 层级返回、↑↓ 历史回看**——骨架是对的，缺的是细节打磨。

---

## 六、改进路线建议（按投入产出排序）

### 第一批（小改动，救命级）
1. **设置页/历史页禁用失焦隐藏**，或给主界面加「钉住」图钉按钮 + 设置项（`hideOnBlur` 默认翻译页开、其他页关）。改动点：`lib.rs` 窗口事件处读当前路由状态（或由前端调 `set_focus_behavior` command）。
2. **错误信息透传**：`REQUEST_FAILED` 时把 status + 供应商 message 附在 `details` 里带回前端展示；前端删掉二次脱敏，直接展示 `cause.message`。
3. **设置页加「测试连接」按钮**（发一次 1-token 的最小请求），错误按第 2 条透传。
4. Enter 处理加 `event.nativeEvent.isComposing` 判断；`↑` 回看前加同样守卫。
5. 默认快捷键换掉 `Alt + \``（如 `Alt+Space` 或 `Ctrl+Shift+T`），同步 README。
6. 设置变化加防抖（500ms），快捷键仅在 shortcut/shortcutEnabled 实际变化时才 apply，注册失败时先回滚旧键。

### 第二批（核心体验）
7. 剪贴板读权限 + 「唤起时自动翻译剪贴板内容」选项（Bob 的核心交互）。
8. 服务商预设模板（OpenAI/Kimi/Qwen/DeepSeek/自定义），模型下拉可从 `/models` 拉取。
9. 翻译界面临时语言切换（方向按钮/下拉，不改全局默认）。
10. 「自动翻译」开关 + 延时可调；输入中显示「将翻译为 XX」预览。

### 第三批（打磨）
11. 窗口位置记忆/跟随鼠标；托盘菜单补「打开设置」「暂停失焦隐藏」。
12. 长文进度与取消；模型输出非 JSON 时的降级提示而非直接展示。
13. 快捷键录制支持 Esc 取消；API Key 明文切换；命令面板快捷键标注与实现对齐。

---

## 七、一句话总结

工程底子是优秀的，「难用」不是代码烂，而是**三个 P0 互相放大**：必须先配 API（P0-3）→ 配置流程被失焦隐藏摧毁（P0-1）→ 配错了也看不到真实原因（P0-2）。先修第一批六个小改动，可用性会有质变。
