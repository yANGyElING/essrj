# Backend Specs

只有任务、变更文件或代码与场景匹配时才读取 spec。
仅修改 README、文案、注释、样式或格式且不改变运行行为时，不读取任何 spec。

## 架构设计

path: .emma/specs/coding/backend/architecture-design.md
场景: 涉及系统分层、服务边界、部署单元、跨模块依赖时读取。
tags: architecture

## 模块设计

path: .emma/specs/coding/backend/module-design.md
场景: 涉及模块归属、组件拆分、接口抽象、共享代码或公共代码抽取时读取。
tags: architecture, dependency

## 性能

path: .emma/specs/coding/backend/performance.md
场景: SQL、索引、缓存、吞吐、延迟或资源优化时读取。
tags: performance

## 数据建模

path: .emma/specs/coding/backend/data-modeling.md
场景: 设计或修改核心业务流程、领域实体、表或集合、权威数据源、跨系统数据同步、删除、归档或冷热分层时读取。
tags: domain-model, data-model, consistency
skip: 仅修改展示层且不改变业务规则或持久化行为时不读。