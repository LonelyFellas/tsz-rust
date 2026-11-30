# tshb-test 后端无中断切换

2026-11-30，部署 b6a0238 的停服到正式 ready 间隔为 3.931 秒。Admin 在此期间收到一次 refresh 502，后续续期和 profile 恢复。该版本把主机切换命令合并成一次 SSH 调用，仍先停旧进程。 [部署记录](https://github.com/LonelyFellas/tsz-rust/actions/runs/46336370194)

首期适用于无新增迁移、两个版本可以同时读写同一 PostgreSQL/Redis 的发布。兼容判断包括进程启动写入、鉴权和会话、数据格式、队列任务与重试语义。发布者在隔离环境核验正向组合和旧版本对新写入的回读后，向手动 plan 提供 `--overlap-from <当前活动 SHA>`，或为自动 CD 的执行仓配置 `TSZ_TEST_API_OVERLAP_PAIR=<当前活动 SHA>:<候选 SHA>`。计划校验精确基线与迁移区间，主机在候选启动前核对嵌入迁移账本。未声明的版本沿用受控停机切换。

## 过渡顺序

1. 从配套仓部署带共享 API 上游的 Web 发布。Nginx 初次创建 include 时指向仍在运行的 `8383`，后续前端发布保留由后端切换器维护的 include。Web 服务端 API 地址切到 Nginx 的 loopback 稳定入口 `18382`。Admin 的 HTTPS 入口随同一模板生效。在跳到第二槽位前验证旧后端、两个 HTTPS 入口和 Web 运行环境。
2. 用现有受控流程发布支持 worker 排空的过渡后端，保留 `8383`。b6a0238 的后台任务由旧运行时取消，过渡版需要先落地才能承诺下一次无中断发布时让它们跑完。同步独立备份脚本和双 unit 日志配置，核实备份能力及采集。现网部署尚待另行授权。
3. 对下一份兼容候选启用精确版本配对。预检须确认双实例 CPU、内存、磁盘和 PostgreSQL 连接预算，以及 Nginx 没有配置会强制终止旧 worker 的 `worker_shutdown_timeout`。复核 Certbot、运维脚本、SSR 和其他同机调用者的代理入口，外部发布编排继续服从共享锁。

## 事务及恢复

- `8383` 保留原 unit，`18384` 由 `tsz-rust-slot.service` 管理。两个 slot 使用各自的制品路径和相同业务配置，`18383` 留给受控停机发布的 smoke。只向非活动 slot 安装候选。启动后核对系统服务、端口、可执行文件、配置和 ready，先走候选鉴权与清理。
- 增量变更只写共享的 nginx include。执行配置校验和平滑 reload，使用 TLS 校验证书，并通过来自 nginx 实际 upstream 的 `X-TSZ-API-Slot` 校验 Web、Admin 和 Web loopback 的请求。继续正式 HTTPS 鉴权、业务持久化冒烟和专属 fixture 清理。
- 记录 reload 前 Nginx worker PID 与进程启动时刻。旧代退出、无仍在优雅退出的 worker、旧 API 没有活动连接后，才停旧 unit。收到终止信号时 Axum 排空 HTTP，后台循环停止接新一轮，串行生成、回收及清理循环完成正在处理的单项后退出，已有的提交及重试规则继续适用。systemd 停止无强杀时限。旧进程退出后更新 worker owner 文件，新实例取得共享 flock 后开始领任务。异常进程退出时已持久化任务仍由各 worker 的事务、租约和重试机制负责。
- 发布清单记录实际活动制品的路径与摘要。只读基线、GitHub 自动发布、前端发布门禁和双 unit 日志一起识别活动实例。旧清单路径仍代表 `8383`。
- 断连时先观察原事务、实际路由和进程。相同 UUID 下跳过已确认步骤，未确认的 reload 由现网探测和已保存的 worker 代际判定。在退役边界前，确定失败时确认旧实例可用与账本一致，恢复上游并排空候选后停候选。配置校验拒绝且未发 reload 时，可直接恢复磁盘 include。发出退役意图后继续完成同一事务。排空超时保留进程和发布锁，由 `resume` 继续观察，允许长请求或任务完成。状态未知或失败后无法证明原实例可用时保留锁和现场。
- 新增迁移继续使用原受控策略，并在当前活动 slot 上执行。受控停服和回退会等待正在处理的后台任务退出。后续开放在线迁移须先证明扩展迁移允许新旧进程并行、验证并完成切流，再证明旧版本和旧格式写者全部退出后才安排收缩。收缩后的回退限制及数据恢复需要单独确认。

## 隔离验收

运行 `python3 ops/test_cutover_live.py --bridge <本机架构的过渡版> --candidate <本机架构的候选版> --nginx <nginx> --sshd <sshd> --template <tsz/deploy/nginx/tshb-test-domains.conf>`。测试创建一次性的 PostgreSQL、Redis、证书和本机端口，浏览器外用真实 HTTPS 请求覆盖两个域名。Admin 会话持续轮换 refresh cookie，词条创建在旧 API 内等待数据库锁，切流后才释放锁，随后由新 API 独立回读并验证数据库唯一持久化结果。还检查候选未就绪、配置校验失败、reload 失败、路由应答丢失后的重新观测、回切和后台所有权交接。脚本退出时关闭其进程并清除一次性目录。macOS 测试以真实信号触发 nginx reload，以本地进程替代 systemd 及 Linux `/proc`、`ss` 观测适配。实际 Linux systemd、部署 SSH 路径和现场证书/容量仍须在对应环境验收。

本地验收使用 Nginx 1.28.0、PostgreSQL 16、独立 Redis 和两份不同摘要的 Rust 构建。持续探测共 237 个 HTTPS 请求，其中同一 Admin 会话续期 79 次，切换引起的 5xx 和客户端断连均为 0。一次在途词条创建由旧实例完成，新实例独立回读，数据库各保留一份词条和初始版本。测试在真实 loopback SSH 已发出 Nginx reload 信号、应答尚未返回时断开连接，随后从同一事务的已记录状态确认新路由。测试覆盖了失败配置、reload 拒绝、候选未就绪、回切和工作进程所有权交接。验收程序退出后清除其数据目录和进程。
