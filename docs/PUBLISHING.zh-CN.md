# 发布到 Winc 官方插件市场（winc-registry）指南

本插件为 Winc **代码插件（`type: "code"`）**，上架 [DEEIX-AI/winc-registry](https://github.com/DEEIX-AI/winc-registry) 遵循以下标准流程：

## 1. 推送代码到公开 GitHub 仓库

在 GitHub 上新建一个**公开仓库**（例如 `https://github.com/AshCove/winc-todo-plus`），然后推送本地已准备好的提交：

```sh
git remote add origin https://github.com/AshCove/winc-todo-plus.git
git push -u origin main
```

> 如果你的 GitHub 用户名不是 `AshCove`，请先同步修改 `plugins/todo-plus/plugin.json` 中的 `"id"` 以及所有 `main:ashcove.todo-plus.*` / `page:ashcove.todo-plus.*` 命令前缀。

## 2. 打 Tag 触发 GitHub Actions 跨平台构建

推送与 `plugin.json` 版本一致的标签（如 `v0.3.0`）：

```sh
git tag v0.3.0
git push origin v0.3.0
```

`.github/workflows/release.yml` 会自动完成：
- 在 macOS、Linux、Windows 上编译 6 个架构产物（`macos-arm64`、`macos-x64`、`linux-arm64`、`linux-x64`、`windows-arm64`、`windows-x64`）
- 运行 `--selftest` 自检
- 打包为 ZIP（并校验 Unix 可执行位 `+x`）
- 创建 GitHub Release `v0.3.0` 并附带自动生成的 `binaries.json`（含全部 6 个包的 `url`、`sha256`、`size`）

## 3. 将 Release 二进制摘要写回 `plugin.json`

等 GitHub Actions Release 跑完后，在本地执行一条命令自动同步 `main.binaries`：

```sh
python3 scripts/sync-binaries.py --from-release AshCove/winc-todo-plus --tag v0.3.0
```

然后本地校验清单并提交推送到 `main`：

```sh
/Applications/Winc.app/Contents/MacOS/winc plugin check plugins/todo-plus
git add plugins/todo-plus/plugin.json
git commit -m "chore: fill v0.3.0 release binaries in plugin.json"
git push origin main
```

记录此时 `main` 的**完整 40 位提交 SHA**：

```sh
git rev-parse HEAD
```

## 4. 向 `DEEIX-AI/winc-registry` 提交收录 PR

1. 查询你的仓库数字 ID（需安装并登录 `gh` CLI）：

```sh
gh api repos/AshCove/winc-todo-plus --jq '{repository: .full_name, owner_id: .owner.id, repository_id: .id}'
```

2. Fork [DEEIX-AI/winc-registry](https://github.com/DEEIX-AI/winc-registry)，新增注册文件 `plugins/ashcove.todo-plus.toml`（无需手动改 `index.json`，CI 会自动生成）：

```toml
repository = "AshCove/winc-todo-plus"
owner_id = <替换为上面查到的 owner_id>
repository_id = <替换为上面查到的 repository_id>
path = "plugins/todo-plus"
version = "0.3.0"
commit = "<替换为第 3 步的完整 40 位 SHA>"

[[authors]]
name = "AshCove"
github = "AshCove"
```

3. 提交 PR 到 `DEEIX-AI/winc-registry`，在 PR 描述中附上：
   - 第 2 步 GitHub Actions 构建记录（Workflow Run）的链接
   - 插件运行的命令、申请的权限（`process`、`file: workspace`、`edit`、`projects`）以及离线无网络外发的说明
   - 等待 CI 校验通过与维护者审核合并即可出现在 Winc 市场（Winc > 0.4.0 显示社区代码插件）。
