# Contributing to LumiCatch

完整的贡献规范在 [docs/contributing/contributing.zh-CN.md](docs/contributing/contributing.zh-CN.md)。

AI Agent 请先阅读 [AGENTS.md](AGENTS.md)。

## Quick Reference

- **Commit format**: `<type>(<scope>): <subject>` (Conventional Commits, English)
- **Branch naming**: `<type>/<kebab-case-description>`
- **Merge method**: Squash Merge via PR (no direct push to `main`)
- **Pre-commit**: `./scripts/check.sh`
- **Staging**: `git add <file1> <file2>` — never `git add .`
- **Autonomous release rules** (when an AI Agent may release, the L1–L6 ladder, abort/rollback): [docs/explanation/release-process.md](docs/explanation/release-process.md) (自主发布治理)
- **Dependency governance** (three detection sources, the R1–R4 upgrade ladder, exemption registry): [docs/explanation/dependency-governance.md](docs/explanation/dependency-governance.md) (依赖治理)
