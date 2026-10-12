# Upstream

`SKILL.md` 是第三方 skill 的**改编副本**（在 openspec 的 explore-mode skill 基础上移除 openspec 绑定、泛化工件捕获而来），**可以手工编辑**。

- 来源：openspec 的 `openspec-explore` skill（用户提供，frontmatter 声明 `license: MIT`、`metadata.author: openspec`、`generatedBy: 1.1.1`）
- 许可：上游声明为 MIT。上游 LICENSE 原文未随附，故本目录**没有** LICENSE 文件；取得上游原文后应补上。

## 相对上游的改动

1. 移除 openspec 绑定：`openspec list --json` 上下文检查、`openspec/changes/<name>/*` 工件读写、`/opsx:new` 与 `/opsx:ff` 命令引用。
2. 工件捕获泛化：结论改落到「调用方指定的工件」（如 `design.md` / `prd.md`），不预设上游的 proposal/design/tasks/specs 布局；保留「offer、不 auto-capture」的约束。
3. frontmatter 精简为 `name` + `description`（沿用本仓库 skill 惯例），去掉 `license` / `compatibility` / `metadata` 字段。
4. 入口示例中的 `/opsx:explore` 调用改为一般性描述。

## 同步新版本

上游若更新，手工对照其 explore mode 文档，把新增规则并入本文件后重跑 `npm run test:pi-core`；**不要整文件覆盖**，会丢失上述改编。
