# Todo++（Winc 版）

为 [Winc](https://github.com/DEEIX-AI/Winc) 打造的原生 Rust 纯文本 `.todo` / `TODO` / `.taskpaper` 任务管理插件，将 **Todo+**、**Todo++** 与 **Projects+ Todo+** 的核心工作流整合为一体。

## 核心功能

- **语法高亮**：支持 `.todo`、`.todos`、`.task`、`.tasks`、`.taskpaper`、`TODO`、`todolist.txt`，已完成/已取消行正文自动置灰，保留符号与时间标签高亮。
- **高效快捷键**：
  - `Cmd/Ctrl + Enter` 或 `Alt + Enter`：新建 / 切换待办框（`☐`），空行自动继承上下文缩进
  - `Alt + S`：开始 / 取消开始（自动写入 `@started(YY-MM-DD HH:MM)`）
  - `Alt + D`：标记完成（`✔` + `@done(...)`，若已开始自动计算 `@lasted(...)`）
  - `Alt + C`：标记取消（`✘` + `@cancelled(...)`）
  - `Alt + Shift + S`：按优先级对任务稳定排序（进行中 → `@critical` → `@high`/`@today` → 普通 → `@low` → 已完成 → 已取消）
  - `Shift + Cmd/Ctrl + A`：一键归档已完成/已取消项到 `Archive:`，自动附带 `@project(...)`
  - `Alt + Shift + T`：快速打开或创建工作区根目录的 `TODO` 文件
  - `Alt + Shift + P`：打开 **Todo++ 跨项目总览** 标签页
- **Todo++ 四栏侧边栏**：`进行中（Doing）`、`高优（Critical）`、`文件（Files）`（全工作区自动发现与实时监听）以及 `代码（Code）`（扫描源码 `TODO`/`FIXME`/`HACK`/`BUG` 注释，支持仅看当前文件）。
- **跨项目待办总览页**：基于 Winc 原生 `winc/getProjects` 聚合最近打开的所有本地项目待办，分 `全部项目` / `全部进行中` / `全部高优` 三栏，支持隐藏空项目、隐藏已完成项与新窗口一键打开目标项目。
- **编辑器增强**：项目行尾进度统计与 `@est(...)` 汇总、行号栏点击快捷菜单、状态栏实时计时与点击跳转、`@` 标签自动补全。

## 数据与隐私说明

- **读取的数据**：读取当前 Winc 工作区内的待办文件与源码文本文件（用于代码内 `TODO` 扫描）；在你批准 `projects` 权限并打开「跨项目总览」页时，会读取 Winc 最近项目列表中本地目录的 `.todo` / `TODO` 文件。
- **保存的数据**：仅在你主动触发快捷键或菜单动作时修改当前待办文档，或在执行「打开或新建 TODO」且工作区尚无待办文件时创建默认 `TODO` 文件。
- **网络传输**：无。本插件完全在本地离线运行，不向任何外部服务发送任何数据。
