# Todo++（Winc 版）

为 [Winc](https://github.com/DEEIX-AI/Winc) 打造的原生 Rust 纯文本 `.todo` / `TODO` / `.taskpaper` 任务管理插件，将 **Todo+**、**Todo++** 与 **Projects+ Todo+** 的核心工作流整合为一体。

## 核心功能

- **语法高亮**：支持 `.todo`、`.todos`、`.task`、`.tasks`、`.taskpaper`、`TODO`、`todolist.txt`，已完成/已取消行正文自动置灰，保留符号与时间标签高亮。
- **高效快捷键**（可在 **设置 › 插件 › Todo++ › Shortcuts** 中按需单独自定义）：
  - `Cmd/Ctrl + Enter` 或 `Alt + Enter`：新建 / 切换待办框（`☐`），空行自动继承上下文缩进
  - `Ctrl + Option + S`（macOS）/ `Alt + S`（Windows/Linux）：写入本地时间 `@started(YY-MM-DD HH:MM:SS)`。再按一次删除这条开始记录，重新开始时从零计时。仍可读取旧的分钟格式。
  - `Ctrl + Option + D`（macOS）/ `Alt + D`（Windows/Linux）：标记完成（`✔` + `@done(...)`，若已开始自动计算 `@lasted(...)`）
  - `Ctrl + Option + C`（macOS）/ `Alt + C`（Windows/Linux）：标记取消（`✘` + `@cancelled(...)`）
  - `Ctrl + Option + A`（macOS）/ `Alt + A`（Windows/Linux）：一键归档已完成/已取消项到 `Archive:`，自动附带 `@project(...)`（若已完成任务下仍有未完成子任务则自动保留不移走）
  - `Ctrl + Option + Shift + S`（macOS）/ `Alt + Shift + S`（Windows/Linux）：按优先级对任务稳定排序（进行中 → `@critical` → `@high`/`@today` → 普通 → `@low` → 已完成 → 已取消）
  - `Ctrl + Option + T`（macOS）/ `Alt + Shift + T`（Windows/Linux，`.todo` 文件内，或在状态栏 / 侧边栏 / 项目菜单中点击）：快速打开工作区 `TODO` 文件（无现有文件时会先弹窗确认再创建）
  - `Ctrl + Option + P`（macOS）/ `Alt + Shift + P`（Windows/Linux）：打开 **Todo++ 跨项目总览** 标签页
- **多级层级任务支持**：
  - 侧边栏 `文件（Files）` 与跨项目总览 `全部项目` 原生支持多级 `Project:` 与多级缩进子任务树状折叠展示。
  - 在「进行中」展开已开始的父任务可查看未完成子任务。只启动子任务时，父级仍会显示，方便定位，但不增加进行中数量。
  - 单击侧栏任务或选中后按 Enter 可定位到任务正文。已打开的文档在 Winc 确认定位后会短暂显示 `◀`，不会选中或修改文字。点击父任务也会展开或收起子任务。
  - 父任务优先显示自己的耗时。没有开始时间时，显示所有层级子任务的合计耗时，重叠部分只算一次，间隔不计。悬停父任务行尾可看子任务汇总。汇总随文档更新，不写入文件。
  - `@doing` 只标记状态。计时从 `@started` 算到 `@done`、`@cancelled` 或当前时间，包含关闭编辑器的时间。`@lasted` 只记录本条任务的耗时。
  - 父任务行尾自动汇总子任务进度（如 `▶ 5m · 1/4 (25%)`），状态栏同步展示子任务完成进度（`▶ 任务 (1/4) · 5m`）。
  - 支持父子状态联动设置开关（`hierarchy.cascadeDone` 完成父任务级联完成子任务、`hierarchy.autoCompleteParent` 子任务全部完成自动完成父任务，均默认开启），并在行号栏与右键菜单新增「完成整棵任务树（含子任务）」与「添加子任务」。
- **Todo++ 四栏侧边栏**：`进行中（Doing）`、`高优（Critical）`、`文件（Files）`（全工作区自动发现与实时监听）以及 `代码（Code）`（扫描源码 `TODO`/`FIXME`/`HACK`/`BUG` 注释，支持仅看当前文件）。
- **跨项目待办总览页**：基于 Winc 原生 `winc/getProjects` 聚合最近打开的所有本地项目待办，分 `全部项目` / `全部进行中` / `全部高优` 三栏，支持隐藏空项目、隐藏已完成项与新窗口一键打开目标项目。
- **编辑器增强**：项目行尾进度统计与 `@est(...)` 汇总、行号栏点击快捷菜单、状态栏实时计时与点击跳转、`@` 标签自动补全。

## 数据与隐私说明

- Winc 的 `commands` 权限允许插件执行编辑器命令。Todo++ 只用它调用 `winc/setSelection` 定位光标。工作区文件访问范围保持不变。

- **读取的数据**：读取当前 Winc 工作区内的待办文件与源码文本文件（用于代码内 `TODO` 扫描）；在你批准 `projects` 权限并打开「跨项目总览」页时，会读取 Winc 最近项目列表中本地目录的 `.todo` / `TODO` 文件。
- **保存的数据**：仅在你主动触发快捷键或菜单动作时修改当前待办文档，或在执行「打开或新建 TODO」且工作区尚无待办文件并经你明确确认后，才创建默认 `TODO` 文件。
- **网络传输**：无。本插件完全在本地离线运行，不向任何外部服务发送任何数据。
