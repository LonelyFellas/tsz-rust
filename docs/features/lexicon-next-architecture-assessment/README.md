# 新版智能词库后端优化方案

评估日期为 2026-12-01。后端基线为 `tsz-rust@75b5013`，范围为管理端 `/api/v1/admin/lexicon-next`、PostgreSQL 的 `lexicon_next` schema，以及直接影响它们的发布、审核、维护工具和 AI 生成链路。前端调用点取自 `tsz@f086aa64`，Agent 单步执行取自 `tsz-agent@86d3aea`。结论来自主线源码、迁移、已有测试与历史验收记录。当前环境的并发量、表大小、耗时分布和异常数据量均待测。

## 架构判断

建议保留 PostgreSQL 内的现有边界。先让编辑、修复和发布对“这个版本包含什么”给出一致答案，再减少一次编辑要查询和重写的数据量。影响多词条的锁和新增检索表安排在取得基准之后。

| 数据 | 当前职责 | 优化方向 |
| --- | --- | --- |
| `entries`、`nodes`、`form_editor_nodes` | 词条身份、当前修订、生命周期、永久节点归属。内容版本、生命周期版本、标注版本独立 | 保留稳定 ID 和三个版本的业务含义。把活跃同名词的非空标注唯一性落到数据库 |
| `draft_revisions` 与当前内容表 | 每次正常保存记录完整文档。词形、词义、释义、译词及部分引用另有当前关系行供查询、校验和装配 | 文档适合保存有序、多语言的编辑内容。把当前关系行与其来源版本一起更新，支持按词条核对、重建 |
| `sentences` 与关联表 | 共享例句有自己的修订。语法和例句关联按来源节点记录 | 在一个读取快照中批量装配。删除来源时同步移除当前关联 |
| `publications`、发布依赖、`learning_source` | 发布冻结词条、例句和依赖。审核通过后再生成学习侧数据 | 保留不可变的发布内容、依赖引用、审核门槛及幂等回执。管理端需查草稿时走编辑域 |

依据见[建表迁移](../../../migrations/20261111090000_lexicon_next.up.sql)、[生命周期与标注](../../../migrations/20261111120000_lexicon_next_list.up.sql)、[发布约束](../../../migrations/20261116090000_lexicon_next_publications.up.sql)和[审核写入学习侧数据](../../../src/lexicon_next/assessment.rs#L103)。

## 第一批要解决的行为问题

| 优先顺序 | 触发条件与用户影响 | 建议及通过判据 |
| --- | --- | --- |
| 1. 编辑详情与语言视图使用同一读取快照 | 先取草稿与 revision，再按当前表补语法链接，方言和内联例句还会另取连接。同一语法变体的链接在两次查询间发生保存时，响应可能出现旧文本配新链接。[详情入口](../../../src/lexicon_next/mod.rs#L358) · [语法装配](../../../src/lexicon_next/grammar.rs#L360) | 复用已有的 `get_on` 及发布状态读取的只读 `REPEATABLE READ` 方式，把一次响应所需的内容查询交给同一事务。两个连接控制提交顺序，响应必须全旧或全新。持旧 revision 写入仍返回 409。[已有事务范例](../../../src/lexicon_next/publications.rs#L66) · [PostgreSQL 事务隔离](https://www.postgresql.org/docs/16/transaction-iso.html) |
| 2. 删除语法变体时清理当前关联 | 保存只为这次出现且携带 `form_links` 的变体替换关联。所有语法都删除时会提前返回。外键指向永久节点，旧关联可以存活，同 ID 变体恢复后可能带回旧链接。[保存逻辑](../../../src/lexicon_next/grammar.rs#L215) · [关联外键](../../../migrations/20261119120000_lexicon_next_associations.up.sql#L22) | 从完成旧客户端兼容合并后的草稿计算有效变体，在同一事务清理已移除来源的当前行。验证删除单个变体、清空全部语法、同 ID 恢复。重开时链接正确，旧客户端保存其他字段和已有发布快照均保真。历史残留先只读盘点，按确证的来源 ID 处理 |
| 3. 对齐 AI 单步和 HTTP 超时 | 生成路由走 Rust 通用 20 秒截止时间，Rust→Agent 的单次请求给 50 秒，Agent 内部单步允许 43 秒。一次本可在 25 秒返回的步骤会先向编辑者报 503。Admin 已经用同一运行标识分步推进。[HTTP 边界](../../../src/reliability.rs#L17) · [生成调用](../../../src/lexicon_next/generation.rs#L678) · [Agent 单步](https://github.com/LonelyFellas/tsz-agent/blob/86d3aea5ef190228ca87a6fd35f5e629a535ab9e/src/tsz_agent/supervisor/workflow.py#L363) · [Admin 续跑](https://github.com/LonelyFellas/tsz/blob/f086aa64514806cb4f79ecd2129d8f28c127fd28/apps/admin/src/features/lexicon-next/GenerationPanel.tsx#L578) | 先按精确生成路由对齐整条请求的时间预算，包含上下文准备、兼容重试及最后的权限、版本复核。各次下游请求共享剩余时间。核对入口代理配置。用可控延迟的 Agent 替身走完整 Router，覆盖 25 秒成功、超预算失败及同 `run_id` 续跑。避免真实模型调用 |
| 4. 维修工具的内容变更也推进修订 | 工具的 `apply` 直接更新当前 `draft_revisions.document`。若正好修复了刚发布的版本且例句未变，发布页靠 revision 比较，可能显示没有待发布更改，旧编辑会话也能通过初始版本检查。[原地更新](../../../src/lexicon/rich_text_repair_scan.rs#L369) · [状态计算](../../../src/lexicon_next/publications.rs#L86) | 下次运行该工具前，让实际有变化的修复追加一版，记录可审计的维护身份，并在同一事务推进当前指针、同步方言绑定、分类和资产引用。保留现有 dry-run 和清单摘要校验。验证旧发布、旧修订可追溯，新草稿显示待发布，旧保存收到 409，重复修复零新增修订。[已有追加修订范例](../../../src/lexicon_next/dialect_pairs.rs#L405) |

前两项改动集中在后端，适合先落地。AI 超时可以独立交付。维护工具修订涉及历史语义，单独做回归。

## 表结构与写入契约

**同名标注的唯一性应覆盖恢复和改名。** 目前仅在修改标注时检查同组重复。A 带标注 1 归档，活跃同名 B 改为 1，再恢复 A，两个活跃词条便可能同号。沿用现有规范化词头、目标语言、媒介语、词类定义分组，对活跃记录中非空的标注建立部分唯一索引。词条本身允许同名，空标注草稿仍可创建。先盘点重复组，保留编辑者对历史编号的决定。先让标注、恢复、改名三个入口识别同一种冲突，再启用数据库约束。建议恢复冲突返回可定位的 409，保留归档状态，编辑者可处理活跃词条的冲突再重试。需要在恢复对话框直接改号时再扩充契约。[分组规则](../../../src/lexicon_next/workspace.rs#L17) · [标注检查](../../../src/lexicon_next/workspace.rs#L355) · [恢复](../../../src/lexicon_next/workspace.rs#L549) · [保存词头](../../../src/lexicon_next/repository.rs#L452)

**让数据库接受的文档版本和 Rust 一致。** 草稿与例句都用 `->>'schema_version' = '1'` 检查版本。缺键会产生 SQL NULL，能通过 CHECK。字符串 `"1"` 也会通过，Rust 字段要求整数。这是存储约束缺口，历史异常数量未知。对两表新增命名检查，显式要求对象、数字类型和版本文本为 `1`，整个布尔表达式使用 `IS TRUE`。可先以 `NOT VALID` 保护新写入，核对并处理历史行后再 `VALIDATE`。隔离库验证缺键、JSON null、字符串和合法整数。down 只移除新增约束，历史数据修复另留记录。[草稿约束](../../../migrations/20261111090000_lexicon_next.up.sql#L47) · [例句约束](../../../migrations/20261115120000_lexicon_next_sentences.up.sql#L6) · [PostgreSQL CHECK 语义](https://www.postgresql.org/docs/16/ddl-constraints.html#DDL-CONSTRAINTS-CHECK-CONSTRAINTS)

**给创建词条增加可选幂等键。** 服务端每次创建都分配新 ID。首次提交成功、响应丢失时，Admin 拿不到 ID，再次提交同一操作就可能生成第二个草稿。参考发布回执，在创建事务中登记操作者、操作键、请求摘要、结果身份和测试归属。旧客户端可继续创建。新客户端一次创建意图复用一个键。验收同键并发与超时重试只生成一个词条，同键换内容返回 409，独立操作仍能创建同名词。后端先支持并验证混部，再启用客户端重试。回执的有效期和删除后重放语义须随契约明确。[创建事务](../../../src/lexicon_next/repository.rs#L139) · [发布回执](../../../src/lexicon_next/publications.rs#L655) · [Admin 创建](https://github.com/LonelyFellas/tsz/blob/f086aa64514806cb4f79ecd2129d8f28c127fd28/apps/admin/src/features/lexicon-next/EntryStart.tsx#L174)

## 读写性能的测量与优化顺序

| 路径 | 可确认的成本 | 实施与决策依据 |
| --- | --- | --- |
| 打开带例句的词条、查看发布状态 | 例句主行已经批量取回，随后逐句查关联。发布状态另按冻结例句逐个查当前 revision。[例句装配](../../../src/lexicon_next/sentence_drafts.rs#L41) · [发布状态](../../../src/lexicon_next/publications.rs#L87) | 按例句 ID 集合一次取关联，按例句及变体分组。发布状态单次取版本集合。1、20、100 句下，这两类 SQL 次数应为常数。回读顺序、缺失资源判定、旧文档兼容和权限逐项比对。投入小到中 |
| 保存一个字段、预检、发布 | 保存会删除并重建四类当前内容，节点逐个登记、检查身份。不同词条竞争同一把列表写锁。保存还与旧词库和运维修复共用另一把排他锁。预检与正式发布都进入列表写锁。[保存事务](../../../src/lexicon_next/repository.rs#L245) · [重建投影](../../../src/lexicon_next/repository.rs#L380) · [维修锁](../../../src/lexicon/rich_text_repair.rs#L13) · [预检](../../../src/lexicon_next/publications.rs#L128) | 先记录 SQL 次数、两把锁各自的等待与持有时间、事务时长和 WAL。先批量登记、比对永久节点并写当前内容，保留整个事务的原子性。按实测再考虑差量更新。若排队仍占主要耗时，优先把预检改为一致快照读取，正式发布仍在锁内重算 token 和依赖。缩小写锁范围属于高风险变更，须验证跨词配对、归档与引用、撤权、维护任务及新旧实例并行 |
| 列表、搜索、引用抽屉 | Admin 的普通列表分别获取分页和统计。服务端对同一组筛选做精确计数、取分页行和统计。词面和释义用字面子串搜索，等级展开当前 JSON。反向引用已有独立优化，历史 5,000 条合成词条、1,666 个发布快照的单条分页查询由约 1,065 ms 降到 29 ms。[列表查询](../../../src/lexicon_next/workspace.rs#L77) · [Admin 调用](https://github.com/LonelyFellas/tsz/blob/f086aa64514806cb4f79ecd2129d8f28c127fd28/apps/admin/src/features/lexicon-next/EntryList.tsx#L173) · [历史基准](https://github.com/LonelyFellas/tsz/blob/f086aa64514806cb4f79ecd2129d8f28c127fd28/docs/features/lexicon-next-inbound-references/README.md#L17) | 用代表性筛选跑 `EXPLAIN (ANALYZE, BUFFERS)`，覆盖首屏、深页、短中文、同名密集和热门目标。首屏排序若主导成本，验证按语言、媒介语及页序的活跃词条部分索引。重复筛选若主导，试一次查询提供首屏所需统计，兼容旧分页。当前反查随规模增长超出约定目标时，再为仍位于文档内的引用建立可重建投影，对账草稿、冻结版本、归档、权限计数和分页 |
| 修订及快照增长 | 每次保存追加完整 JSONB，发布还冻结当时的例句等依赖。词条数相同，编辑频率和文档大小不同，存储成本也不同。[保存快照](../../../src/lexicon_next/repository.rs#L180) · [发布快照](../../../src/lexicon_next/publication_model.rs#L45) | 采样每词修订数、文档大小分位数、表与索引占用、每次保存 WAL，结合备份和恢复耗时估算增长。先验证实际容量压力，再决定分区或冷存储。迁移前列出发布、方言、分类引用及历史读取依赖 |

## 后端代码、兼容与权限

详情、语言视图、保存分别解释能力请求头。详情会按 `grammar-form-links` 隐藏语法链接，语言视图复制变体后主要裁剪语法和音频。内联例句的关联也有两套输出路径。建议先提取一次请求的能力解析，再让详情和视图共用语法、例句子对象的输出规则，保存仍按稳定 ID 保留旧客户端未见的字段。用同一个丰富草稿分别走旧能力、部分能力和当前能力的真实 API client 解码，比较读取及回存结果。这样可以随第一批修正确认行为边界，文件拆分随后按职责进行。[详情裁剪](../../../src/lexicon_next/mod.rs#L713) · [语言视图](../../../src/lexicon_next/mod.rs#L542) · [实际消费者](https://github.com/LonelyFellas/tsz/blob/f086aa64514806cb4f79ecd2129d8f28c127fd28/packages/api-client/src/lexicon-next.ts#L81)

另有一个产品口径值得明确。当前草稿的内联例句和反向引用对例句明细检查 `sentences.access`，已发布词条的读取按 `words.access` 返回含冻结例句的发布快照。若词条读者应能看到随词发布的例句，就固定这个例外和回归。若例句明细始终单独授权，则调整响应投影，并验证现有客户端和发布摘要。这个决定独立于前面的修复。[草稿权限](../../../src/lexicon_next/mod.rs#L364) · [引用权限](../../../src/lexicon_next/inbound_references.rs#L159) · [发布读取](../../../src/lexicon_next/publications.rs#L57)

## 实施、验证及回退

1. **首批复现与修复。** 先为上述有确定触发条件的写读交错、删除和超时各做一个能在旧版失败的定向回归。修复工具单独使用可修复的已发布 fixture。通过真实 Admin→Rust 保存、重开、发布，分别核对草稿 revision 与原发布内容。AI 的超时边界使用可控替身。
2. **表约束分步上线。** 先盘点存量及基线，在独占 PostgreSQL 16 副本验证 up/down，再上线兼容的错误处理，最后验证约束和唯一索引。旧后端如不能把唯一冲突映射为 409，先完成实例轮换再启用约束。可回退新增读路径或索引。追加修订、已建立的幂等回执和人工确认的数据修正要保留，切换前确认旧版本仍可读取。
3. **性能改动逐项对照。** 复用现有按路由、状态码和耗时的 HTTP 日志，补充保存、预检的锁分段与 SQL 次数。隔离库同一份数据分别跑单人编辑、多人编辑不同词条、两人抢写同词条和带共享例句的发布，记录 P50/P95、锁等待、SQL 次数、WAL 和返回内容。先做例句批读与批量写入，按剩余瓶颈选择索引或缩锁。[现有 HTTP 观测](../../../src/lib.rs#L181)

实施时，在已确认独占的 PostgreSQL/Redis 环境，可用以下现有入口回归。补入的新用例与对应阶段一起执行。

```bash
SQLX_OFFLINE=true cargo test --locked --all-features --test lexicon_next
SQLX_OFFLINE=true cargo test --locked --all-features --lib lexicon_next
```

## 第一批实施结果

第一批四项已在隔离环境完成验收。详情和语言视图在并发保存时返回同一快照，删除语法变体会同步清理当前链接。生成路由共享 50 秒准备及下游调用预算，并为返回前检查预留 5 秒。受控 Agent 在第 25 秒返回成功，预算耗尽返回 503，同一运行标识可续跑。

富文本维修会追加带维护管理员身份的修订，保留旧修订和发布快照。修复新版词库前须使用当前二进制重新执行 `dry-run`，以其摘要设置 `MIGRATION_MANIFEST_DIGEST`。运行 `apply` 时用 `MIGRATION_ADMIN_ID` 指定实际维护管理员。通过 GitHub 维护工作流执行时，在 `maintenance_admin_id` 输入栏填写其 UUID。重复扫描和应用修复后，新增修订数应为零。

隔离 PostgreSQL 16 和 Redis 上通过 79 项词库集成测试、18 项词库单测、2 项维修单测和 5 项请求边界测试。Admin API client 经本地 HTTP 完成保存、重新读取、发布和维修后回读。历史性能样本用于后续复测，线上流量表现和存量异常数量仍待测量。

## 第三批例句批量读取

词条详情、语言视图、保存和发布共用例句资源的装配逻辑。取回例句后，通过一条 SQL 读取全部关联，按例句和语言变体归组，按文本位置输出。如果某个变体没有关联表记录，则沿用该变体在旧 JSON 中记录的关联。发布状态用一次查询比对冻结版本和当前版本，当前例句缺失也会标记为待发布。

在独占 PostgreSQL 16 上，以 `fbab88d` 为基线，用相同 fixture 向两个版本发送真实 HTTP 请求，记录每次请求前后 `pg_stat_statements.calls` 的增量。

| 路径与计数对象 | 0 条例句 | 1 条例句 | 20 条例句 | 100 条例句 |
| --- | ---: | ---: | ---: | ---: |
| 详情、语言视图、发布预检各自的例句关联 SELECT | 0 → 0 | 1 → 1 | 20 → 1 | 100 → 1 |
| 发布状态的当前例句修订 SELECT | 0 → 0 | 1 → 1 | 20 → 1 | 100 → 1 |

两版 23 组完整 JSON 响应的摘要逐组相同，包括权限及客户端能力裁剪、历史文档、预检 token 和共享例句变更后的冻结快照。详情、视图和预检另有读取资源正文等 SQL，上表只统计本批优化的查询。
