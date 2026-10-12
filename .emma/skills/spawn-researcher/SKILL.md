---
name: spawn-researcher
description: 调用 Researcher 子代理进行深度网络调研。
---

使用 `Researcher` 子代理。任务输入必须遵循以下格式：

```markdown
## Context

<任务背景、已知事实与必要约束。>

## Topic

<调研主题与需要弄清的问题。>
```

不要追加工作流程、限制事项或输出格式。
禁止 hand-holding：不指定搜索步骤或关键词，不预设调研结论。
用户明确的调研要求与已知来源在 Context 中说明。
