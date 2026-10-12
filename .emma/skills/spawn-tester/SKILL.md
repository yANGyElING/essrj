---
name: spawn-tester
description: 调用 Tester 子代理进行端到端测试。
---

使用 `Tester` 子代理。任务输入必须遵循以下格式：

```markdown
## Context

<被测功能或修复、需求与相关计划、变更摘要、任务目录、
可用测试环境与凭据获取方式、项目级测试规范。>

## Test Items

- [功能] <用例与预期结果>
- [体验] <场景与关注点>
```

用户未提供 Test Items 时，根据需求与计划整理核心场景。

不要追加工作流程、限制事项或输出格式。禁止 hand-holding：
不限定具体测试步骤或工具；用户或项目规范有明确要求时在 Context 说明。
