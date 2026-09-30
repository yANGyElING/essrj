# Coding Specs

只有任务、变更文件或代码与 type 和 tags 匹配时才读取 spec。
具体 spec 优先于 general spec；未覆盖的通用工程原则继续适用。

仅修改 README、文案、注释或格式且不改变运行行为时，不读取任何 spec。

## Types

### backend

path: .emma/specs/coding/backend/index.md
场景: 服务端、业务逻辑、数据访问、接口或性能相关改动时读取。
tags: architecture, dependency, performance, domain-model, data-model, consistency

### general

path: .emma/specs/coding/general/index.md
场景: 跨类型通用纪律（实现原则、决策、交付检查、修复、安全）时读取。
tags: architecture, dependency, performance, compatibility, consistency, security

## Tags

按 tag 过滤任务信号；命中后进入对应下一层索引读取具体 spec。

### architecture

场景: 涉及模块归属、服务边界、分层、组件拆分、接口抽象或跨模块依赖时使用。
index: .emma/specs/coding/backend/index.md、.emma/specs/coding/general/index.md

### dependency

场景: 涉及新增依赖、框架、中间件、基础设施选型或公共代码抽取时使用。
index: .emma/specs/coding/backend/index.md、.emma/specs/coding/general/index.md

### performance

场景: 涉及 SQL、索引、缓存、吞吐、延迟或资源优化时使用。
index: .emma/specs/coding/backend/index.md、.emma/specs/coding/general/index.md

### compatibility

场景: 涉及接口、数据格式、历史行为、升级兼容或兼容承诺时使用。
index: .emma/specs/coding/general/index.md

### consistency

场景: 涉及事务、并发、同步、异步或一致性策略时使用。
index: .emma/specs/coding/backend/index.md、.emma/specs/coding/general/index.md

### domain-model

场景: 涉及核心业务流程、领域实体、生命周期、业务规则或实体关系时使用。
index: .emma/specs/coding/backend/index.md

### data-model

场景: 涉及权威数据源、表或集合、写模型、派生数据、删除或归档策略时使用。
index: .emma/specs/coding/backend/index.md

### security

场景: 涉及安全、授权、信任边界校验、数据丢失保护、可访问性或硬件校准时使用。
index: .emma/specs/coding/general/index.md