# 版本管理与发布流程

**语义化版本 + 四处同步 + 发布前 DoD 清单 + 制品命名规范。**

## 语义化版本

遵循 [SemVer](https://semver.org/) 规范：`MAJOR.MINOR.PATCH`

| 版本变更 | 触发条件 | 示例 |
|---------|---------|------|
| MAJOR | 不兼容的 API 变更 | 1.0.0 → 2.0.0 |
| MINOR | 向下兼容的新功能 | 1.0.0 → 1.1.0 |
| PATCH | 向下兼容的 Bug 修复 | 1.0.0 → 1.0.1 |

## 版本号同步

版本号在以下文件中必须一致，发布前统一更新：

| 文件 | 字段 |
|------|------|
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `package.json` | `version` |
| 安装脚本 | 版本变量 |

## Tag 命名

```
v{MAJOR}.{MINOR}.{PATCH}
```

示例：`v0.1.0`、`v1.0.0`、`v1.2.3`

## 发布前检查清单（DoD）

- [ ] `./scripts/check.sh` 全量通过
- [ ] 版本号四处同步一致
- [ ] Change Log 已更新（双语）
- [ ] Tag 已打并推送
- [ ] 发布制品已构建且命名规范
- [ ] 文档已刷新（README / Roadmap / Change Log 双语）
- [ ] 无遗漏在临时分支的代码

## 发布流程

```
1. 确认所有 PR 已合并，main 分支绿色
2. 运行 ./scripts/check.sh 确认全量通过
3. 更新版本号（所有文件同步）
4. 更新 Change Log（双语）
5. 提交版本号变更：chore: bump version to x.y.z
6. 打 Tag：git tag vx.y.z
7. 推送 Tag：git push origin vx.y.z
8. 构建发布制品（NSIS / DMG）
9. 刷新文档（README / Roadmap 双语）
10. 发布 Release（附制品和 Change Log）
```

## 制品命名规范

制品名称必须包含 OS 和架构标识：

| 平台 | 命名格式 | 示例 |
|------|---------|------|
| Windows x64 安装包 | `LumiCatch_{version}_x64-setup.exe` | `LumiCatch_0.1.0_x64-setup.exe` |
| Windows x64 便携版 | `LumiCatch_{version}_x64-portable.zip` | `LumiCatch_0.1.0_x64-portable.zip` |
| macOS Apple Silicon | `LumiCatch_{version}_aarch64.dmg` | `LumiCatch_0.1.0_aarch64.dmg` |
| macOS Intel | `LumiCatch_{version}_x64.dmg` | `LumiCatch_0.1.0_x64.dmg` |

## Change Log 格式

```markdown
## [x.y.z] - YYYY-MM-DD

### Added
- 新功能描述

### Changed
- 变更描述

### Fixed
- 修复描述

### Removed
- 移除描述
```

## 卸载完整性

卸载时必须完成以下步骤：

1. 停止正在运行的进程
2. 取消开机自启注册（Windows 注册表 / macOS LaunchAgent）
3. 释放系统托盘
4. 询问用户是否删除程序数据（SQLite / Manifest / 下载文件 / 配置）
5. 清理临时文件和缓存
