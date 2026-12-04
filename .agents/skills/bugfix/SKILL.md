---
name: bugfix
description: tsz-rust Bug 的项目现场、跨仓与回归约束；Superpowers 不可用时提供本地修复流程。
---

# 后端 Bug 修复

遵循 [AGENTS.md](../../../AGENTS.md)。以下项目约束始终适用；Superpowers 可用时用 `systematic-debugging` 处理通用排查，复用已有证据，不重复执行。不可用时按下述步骤完成。Bug 默认不走新功能评估；仅在用户已授权交付时进入 [ship](../ship/SKILL.md)。

1. 保存现场和用户改动，记录前置条件、最短操作、预期和实际异常；日志不暴露凭据。跨仓先核对 checkout、SHA、脏改动、运行/部署版本、feature flag 及数据条件；checkout 更新不证明运行进程已加载新代码。
2. 沿实际调用链建立相同因果链的失败基线，再定位根因。允许隔离的诊断测试和临时探针；未复现时继续比较版本、响应、权限、缓存、数据及并发时序，不能以猜测冒充修复。数据库诊断使用隔离库，不清空共享数据库或 Redis。
3. 最小修复后沿原路径回归；可稳定复现的业务 Bug 优先测试先行。API/SQL 变化按需同步 OpenAPI、`.sqlx` 和 fixture，按 [contract-sync](../contract-sync/SKILL.md) 核对选定消费者、严格 runtime、混合版本和发布顺序。
4. 按 [test](../test/SKILL.md) 运行受影响检查，新增测试 target 登记 CI 分区；清除临时探针，复用证据而不重复最终门。报告复现、根因、同路径结果、迁移/契约影响及未验证项。
