# General Specs

只有任务、变更文件或代码与场景匹配时才读取 spec。
仅修改 README、文案、注释、样式或格式且不改变运行行为时，不读取任何 spec。

## 工程实现原则

path: .emma/specs/coding/general/implementation-principles.md
场景: 新增或修改业务功能、依赖选型、接口兼容或一致性策略时读取。
tags: architecture, dependency, performance, compatibility, consistency

## 改动纪律与交付检查

path: .emma/specs/coding/general/change-scope.md
场景: 修改产品代码、重构、迁移、调整既有代码结构，或交付前检查改动范围时读取。
tags: architecture, compatibility

## 安全护栏

path: .emma/specs/coding/general/safety-guardrails.md
场景: 涉及外部输入、权限、数据写入或删除、安全控制、可访问性、硬件校准或兼容承诺时读取。
tags: security, compatibility, performance