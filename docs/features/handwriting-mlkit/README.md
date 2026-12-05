# 手写拼写识别

任务从后端 `5a6908da` 和前端 `5b644118` 开始。C 端仍用现有 H5 白板。用户确认识别文本后提交，标准答案只参与原文本判分。公开 API、权限、限流和存储模型沿用现有实现。

## 实施顺序

1. 在独立 Linux VM 验证 Docker、Binder、ReDroid 与 ML Kit 官方 SDK。使用新数据卷下载 `en-US`，回放同一组 60 条笔迹，再验证并发及切断容器外连后的恢复。
2. 保持 MyScript 为默认引擎。Rust 按配置调用 ML Kit 工作进程，要求本地回环地址。跨主机通过私网隧道提供本地监听口。配置可切回 MyScript，也可显式允许仅在 ML Kit 请求失败时转发给 MyScript。识别内容为空时仍由 H5 处理。工作进程只接收坐标和相对时间戳，返回第一候选。
3. 在隔离 PostgreSQL 和 Redis 验证创建、识别、判分和独立回读。测试结束移除任务专用容器和临时数据。共享测试环境保持只读。
4. 用 Google 的公开条款和 SDK 文档单独评估生产适用范围。

## Google 授权

截至 2026-12-05，Google 的 Android 文档明确列出 `com.google.mlkit:digital-ink-recognition:19.0.0`；该发布件的官方 Maven POM 将许可证指向 ML Kit Terms of Service。Digital Ink 官方文档描述 Android/iOS 客户端的设备端识别，产品介绍将笔迹留在书写设备列为能力。Google API 条款第 2(c) 节要求按文档描述的方式访问，第 4(a)(1) 节限制再许可和向第三方提供实质等同的 API。项目通过鉴权后的手写题端点提供识别，Android 工作进程走私网，浏览器既不调用 SDK，也不取得模型。公开资料不足以判断这种接入是否属于约定的使用方式，以及再许可条款如何适用。

Android SDK License Agreement 第 1.3、3.1 和 3.2 节将 SDK 的开发许可限定为兼容 Android 实现。兼容要求包括符合 CDD 并通过 CTS。ReDroid 项目资料介绍了容器运行方式，截至核查日未找到能够证明本次镜像满足兼容要求的公开报告。SDK 可下载模型、镜像能正确识别，均属于技术验证。ML Kit 条款还说明 SDK 会发送性能和使用指标，需按适用法律告知用户。Android 数据披露文档列明设备和 APK 信息、安装标识、延迟、输入输出大小和事件等通用指标，并为 Digital Ink 单列配置语言。

生产授权待确认。向 Google ML Kit 团队询证时，应描述学生在网页上书写，服务端仅把笔迹、坐标和时间戳传给私有 ReDroid 中的 APK，APK 使用原版 SDK 和由 SDK 下载的 `en-US` 模型，识别结果只用于经过鉴权的单词练习。应分别确认这种商业生产拓扑是否属于允许的访问方式，所选 ReDroid 实现需要怎样的 Android 兼容性证据，以及将 APK 放入企业私有制品仓库并在多个自有实例运行所受的限制。当前公开结果未包含 Google 针对该拓扑的书面答复。

- [Digital Ink Recognition](https://developers.google.com/ml-kit/vision/digital-ink-recognition/)
- [Android SDK 集成文档](https://developers.google.com/ml-kit/vision/digital-ink-recognition/android)
- [Digital Ink 19.0.0 官方 Maven POM](https://dl.google.com/dl/android/maven2/com/google/mlkit/digital-ink-recognition/19.0.0/digital-ink-recognition-19.0.0.pom)
- [ML Kit Terms & Privacy](https://developers.google.com/ml-kit/terms)
- [ML Kit Android 数据披露](https://developers.google.com/ml-kit/android-data-disclosure)
- [Google APIs Terms of Service](https://developers.google.com/terms/)
- [Android SDK License Agreement](https://developer.android.com/studio/terms)
- [Android 兼容性项目](https://source.android.com/docs/compatibility/overview)
- [Google 官方 ML Kit 反馈渠道](https://developers.google.com/ml-kit/community)

## 本地运行与回退

在任务专用 Linux VM 使用 Docker，确认当前内核可挂载 binderfs，且能看到 `binder-control`、`binder`、`hwbinder` 和 `vndbinder`。本次用 Ubuntu 24.04.5、Linux 6.8.0-151-generic、Docker 29.1.3 和 Android 14 ARM64。没有 `/dev/kvm`。以下命令只用于专用 VM，镜像摘要为本次验证的 ARM64 版本。

```bash
sudo modprobe binder_linux devices=binder,hwbinder,vndbinder
sudo docker volume create handwriting-data
sudo docker network create handwriting-worker
sudo docker run -d --name handwriting-android --privileged \
  --network handwriting-worker -p 127.0.0.1:15556:5555 \
  -p 127.0.0.1:8765:8765 -v handwriting-data:/data \
  redroid/redroid@sha256:46478a567194aed24cd0877d4434a9e58b534d4aad30931eb21999a52f2ce131 \
  androidboot.use_memfd=true androidboot.redroid_gpu_mode=guest
```

用 JDK 17、Gradle 8.13 和 Android SDK 36 运行以下构建和初始化。只在管理端回环口使用 ADB。Android 冷启动后用同一条 `am start-foreground-service` 命令恢复工作进程。复用 `handwriting-data` 保留由 SDK 下载的模型。首次启动要能访问 Google 模型下载，生产镜像需使用正式签名的 APK。跨主机从 Rust 所在机器建立私网隧道到工作进程回环口。

```bash
gradle -p ops/handwriting-mlkit assembleDebug
adb connect 127.0.0.1:15556
adb -s 127.0.0.1:15556 shell getprop sys.boot_completed
adb -s 127.0.0.1:15556 install -r \
  ops/handwriting-mlkit/build/outputs/apk/debug/tsz-handwriting-worker-debug.apk
adb -s 127.0.0.1:15556 shell am start-foreground-service \
  -n com.tsz.handwriting/.InkService
printf '%s\n' '{"ping":true}' | nc -w 3 127.0.0.1 8765
```

Android 启动完成标志为 `1`，模型就绪后的探针返回 `{"ok":true}`。候选工作进程给 SDK 的模型状态查询最多 240 秒，模型下载上限仍为 150 秒。等待期间识别监听口保持关闭。模型检查、下载或端口暂时不可用时，工作进程按 2 秒到 30 秒的退避间隔重试。在 Python 3.10 或更高版本中回放使用 `python3 ops/handwriting-mlkit/verify.py --samples /path/to/samples.json --reference /path/to/myscript-batch-results.json --concurrency 8`。服务只接受一次一行 JSON，连接内传输限长。工作进程一次处理一笔请求，队列最多等待 8 笔。每笔工作进程请求有 2.75 秒的结果窗口，读入帧有独立的 750 毫秒期限。Rust 在 3 秒内完成连接、发送和读取。回放统计包含失败数和成功请求的 p95，用例失败时退出码为非零。识别为空时返回空文本，前端沿用现有提示。

Rust 设 `HANDWRITING_ENGINE=mlkit`、`HANDWRITING_MLKIT_ADDR=127.0.0.1:8765` 并重启生效。默认禁止自动转 MyScript。设 `HANDWRITING_MLKIT_FALLBACK=myscript` 并配置现有密钥后，仅工作进程失败时尝试一次 MyScript，两个调用共用最多约 10 秒的网络等待预算。切回 MyScript 时设 `HANDWRITING_ENGINE=myscript` 并重启 Rust。配置变更不写入词表、题目或学习记录。

## 本地证据

同一批 60 条中含 24 个错拼。MyScript 的已有对照是原样识别 53/60，1/24 个错拼被读成标准答案。ReDroid 原型为 56/60 和 0/24。仓库版 Android 工作进程在 8 路并发下也为 56/60 和 0/24，含本机 SSH 转发的 p95 约 99 ms。样本只在本机回放，指标只记录汇总。

将 IPv4/IPv6 外连在 ReDroid 容器网络命名空间内阻断后，重启容器并重新启动仓库版工作进程。原模型在同一数据卷内恢复，离线回放仍为 56/60 和 0/24。覆盖了真实 ARM64 环境，目标 x86_64 节点仍需验证。

本地生产构建的 H5 使用隔离 PostgreSQL 和 Redis。通过页面创建手写任务、启动练习、提交白板笔迹、核对返回的第一候选 `pple`、切换键盘并更正为 `apple`。答对 1/1，刷新后显示已完成和已提交答案，数据库独立回读一致。H5 使用服务端识别提示，并保留 MyScript 数据处理提示。Rust 的超时、可选回退和空结果分支使用本地模拟上游验证。

经真实 Next 代理和 Rust 端点使用 8 路并发回放 60 条，原样识别 56/60，24 个错拼中 0 个变成标准答案。未鉴权为 401，额外答案字段为 422，无效坐标为 400。每分钟 30 次的限制返回 429 和 `Retry-After`。按提示等待后完成剩余请求。将识别出的原样错拼提交，判错并成功回读，已作答题再次识别返回 409。

验收后已销毁专用 ReDroid 容器、数据卷、Linux VM 和用于真实答题的隔离 PostgreSQL/Redis。浏览器测试账户已退出，相关本地端口和本轮临时凭据已清理。

## 真实 MyScript 回退

用现有测试环境 MyScript 凭据和专用 PostgreSQL/Redis，在本机启动本分支 Rust 二进制。请求经真实手写题端点，笔迹为同一组内一条合成 `apple`，标准答案及账号标识未发给识别服务。并列核对以下行为。

- 回退打开且主工作进程读响应超过 3 秒时，真实 MyScript Cloud 识别成功。Rust 端点返回 HTTP 200、`apple` 和 `private, no-store`，总耗时 4.37 秒。
- 回退关闭且同样超时时，返回 HTTP 503，总耗时 3.03 秒。
- 回退打开且工作进程成功时，Rust 采用工作进程的候选。工作进程成功返回空文本时，Rust 返回空文本。

本轮只读调用共享测试服配置，MyScript 凭据只在本机测试进程内存中使用。所控故障在本机的工作进程连接上注入。

## x86_64 软件仿真

Apple Silicon 上使用 QEMU 10.0.13 TCG 运行独立的 Ubuntu 24.04.5 x86_64 客体，内核为 `6.8.0-151-generic`，Docker 29.1.3 报告 `linux/amd64`。已加载 Binder、挂载 binderfs 并核验四个设备节点。ReDroid Android 14 固定镜像摘要为 `sha256:68ae34dfbdb1000687d89691f12b9e17daa1b5c3ce528ada7e9d007090daab86`，Android ABI 为 `x86_64`，Google Play 服务未安装。仿真客体的 Docker 默认网络初始化曾失去响应，本轮使用独立容器网络命名空间及 `slirp4netns`，ADB 和工作进程的转发只绑定回环地址。

修改前的 APK 在 SDK 模型状态查询处达到 10 秒上限。预热后重新安装同一 APK 也能复现。用同一应用 ID 的临时诊断 APK 仅延长这一步等待，模型状态查询约 43 秒后完成，SDK 随后下载并就绪。此时 Android 尚未设置显式代理。诊断 APK 回放 60 条，原样识别 56/60，错拼变成标准答案 0/24，经真实 Rust 端点另验证一条返回 HTTP 200 和 `apple`。这验证了该 x86_64 镜像上的功能路径。该结果的启动耗时和推理耗时仅用于描述本次软件仿真，原生 x86_64 主机仍待检查冷启动、重启和并发。

显式代理对照把 Mac 的 `127.0.0.1:7897` 经 SSH 和 ADB 反向转发到 Android。使用全新应用数据的临时诊断 APK 直接调用官方 `RemoteModelManager.download`。Android 的 HTTPS CONNECT 探针收到 200，下载期间观测到 SDK 到 `dl.google.com` 的代理连接，约 124 秒后 SDK 报告下载完成。代理冷下载后的回放结果仍为 56/60 和 0/24。该轮仿真同时复现了修改前 APK 的 10 秒模型查询超时。

本轮追加的 x86_64 离线重启探针在撤掉 Android 代理和客体默认路由后失去 SSH 转发，因此未得到独立离线识别结果。ARM64 的断网重启结果见上文。

本轮已清理专用 VM、Android 数据卷和模型、代理转发、隔离 PostgreSQL/Redis、临时凭据和监听端口。本机原有 `7897` 代理继续由原进程提供。

## ML Kit 自托管上线安排

正式上线时由 Rust 调用公司私网的 ML Kit 工作进程。生产配置为 `HANDWRITING_ENGINE=mlkit` 和 `HANDWRITING_MLKIT_FALLBACK=none`。识别暂时不可用时，学生可切换到键盘，已提交的拼写按现有文本模型回读。准备阶段保留已验证的旧版本、现有服务配置和数据库账本。

### 现场基线

| 环境 | Rust API | C 端 Web | 本次核实 |
| --- | --- | --- | --- |
| 生产 | `daf4e2be911d2fc297ef26f118db19eb600339fa` | `ad70ea2c2be8ba4ed30d3ee38adb62da51e6b91b` | 活动镜像均包含手写拼写。API 容器未注入 MyScript 密钥。生产数据库与活动后端的 195 项迁移一致。 |
| tshb-test | `5a6908da4401e9fffa5d1f5d0207069d0a644e05` | `5b644118778aa8050b84c602ff9a297e1cd1da88` | 两端验收回执与各仓此次读取的 main 一致。共享 x86_64 主机的 Binder 未启用。 |
| ML Kit 候选 | 后端 `codex/mlkit-redroid` 工作树 | 前端 `codex/mlkit-redroid` 工作树 | 后端功能差异未改公开 API 或数据库结构。两仓候选尚待提交、CI 和上线验收。 |

生产后端升级至本轮读取的 main 会带入 `20261204120000_form_audio_preparation`。在隔离的同版本数据和迁移账本验证升级与真实回读，由生产发布流程确认旧镜像能否读取升级后的 schema。测试服仓库控制器仅面向 `tshb-test`。前端生产制品沿用 [Web 生产发布和回退流程](https://github.com/Nyaapet/tsz/blob/main/deploy/production-frontend.md)。

### 并行准备

- [ ] 产品负责人向 Google ML Kit 团队询证，取得覆盖私有 Android 服务端工作进程、ReDroid CDD/CTS、内部 APK 分发和 SDK 管理模型缓存的书面依据。核对学生笔迹及 Google SDK 诊断指标的披露方式。
- [ ] 运维提供一台可清理的专用原生 Linux x86_64 节点，支持 Docker 和 Binder。以本任务已核对的 Ubuntu 24.04 为起点。准备私网入口和从工作进程出发的获准模型下载路径。生产宿主及 API 容器本轮直连多个外部 HTTPS 目标均在 TCP 建连时超时，模型下载在独立工作进程节点验收。
- [ ] 研发用明确的 APK 签名和 SHA、ReDroid 镜像摘要及内核版本固定候选。记录首次模型检查、下载、就绪时间和失败阶段。保持 Rust 单次调用 3 秒的请求预算。原生设备可按实际资源核定运行容量。
- [ ] 从真实 API 容器内探测其回环隧道。API 容器的 `127.0.0.1` 需要自己的私网转发，宿主机回环测试仅用于核实宿主机。核对容器重建后的隧道恢复。ADB 管理端口留在专用设备的管理网络。

### 启动超时修正验证

- 在一次性 Android ARM64 AVD 里给真实 SDK 模型状态查询注入 12 秒延时，旧版触发超时。新版在 15.14 秒后就绪并通过 60 条回放。探针 APK 仅用于验证启动校验。
- 直接构建仓库源码的 APK 在同一环境用空应用数据下载官方模型，6.06 秒就绪。8 路并发回放为 56/60 原样识别、0/24 错拼误读，p95 为 52.4 ms。这些耗时来自本地 ARM64 Android AVD。
- 保留模型缓存，在 AVD 关闭网络并重新启动工作进程，前后均无默认网络。1.01 秒就绪，未重新下载。离线 8 路回放仍为 56/60 和 0/24。
- 现有区域测试凭据未能确认可用的独立 ECS 实例。下一个环境验收需要可隔离的原生 x86_64 节点，复用此前固定的 ReDroid 摘要、合成笔迹和现有回放命令。

### 测试服和上线验收

1. 在原生节点先用新卷验证官方 `en-US` 模型下载，再保留卷重启 Android 工作进程并阻断其公网出站。两个阶段都记录探针状态和实际识别结果。
2. 回放同批 60 条合成笔迹，以 56/60 原样识别、24 条错拼中 0 条读成正确答案作为建议回归线。记录 8 路并发的尾延迟、超时和错误。保留输入和结果的汇总指标，原始笔迹和学生标识均不写入监控日志。
3. 在隔离数据库和缓存下验证 C 端创建任务、手写整词、核对首候选或切换键盘、分别提交正确与错误的文本、刷新回读。用旧版 Web 和候选 API、候选 Web 和旧版 API、候选两端分别核对相关契约。正式启用前核对界面及隐私告知与实际识别路径一致。
4. 经交付授权开 PR，核对精确 main CI、签名、制品摘要和测试服回执。生产配置启用 ML Kit 前做完三个准备项，即 Google 授权、原生 x86_64 验收和 API 容器私网联通。引擎配置以 API 进程为单位，只有确认可隔离用户流量时才做小流量切换。
5. 若服务就绪失败、复现错拼被读成正确答案或持续出现识别超时，恢复启用前的识别配置，并复查已创建任务的键盘入口、判分和提交记录。可按现有配置回到未配置识别的状态。二进制回退以生产已验证的迁移账本与制品兼容性为准。

### Google 生产授权询证稿

**Google ML Kit 服务端生产授权**

> We use Google ML Kit Digital Ink Recognition for Android, version 19.0.0. We are considering a commercial web vocabulary feature in which handwriting is captured in the browser and sent to our API. A private Android worker running on ReDroid in our own infrastructure uses the unmodified SDK and the en-US model downloaded through the SDK. Only strokes, coordinates, and relative timestamps reach the worker. Browsers do not call the SDK, and we do not distribute the model. Can Google confirm in writing whether this production deployment is permitted under the ML Kit, Google APIs, and Android SDK terms? If so, what CDD/CTS evidence is needed for the ReDroid image, and are there restrictions on distributing the signed APK within our private infrastructure or preserving SDK-managed model data between container restarts? Please route us to the team authorized to answer licensing questions if needed.

[Google ML Kit 官方联络渠道](https://developers.google.com/ml-kit/community)

### tshb-test 独立工作进程部署

2026-12-05 在 `tshb-test` 部署独立容器 `tsz-mlkit-redroid`、卷 `tsz-mlkit-model-data` 和网桥 `tsz-mlkit-private`。ReDroid Android 14 amd64 使用固定摘要 `sha256:68ae34dfbdb1000687d89691f12b9e17daa1b5c3ce528ada7e9d007090daab86`。已安装的测试 APK 摘要为 `59a78c3d4def1a8aa8a76b8f816edba5aa8b3e60129d959ba622cd6967c22bca`。识别入口在主机回环 `127.0.0.1:18766`，ADB 在 `127.0.0.1:15556`。按用户指示保留无限额配置。现有 Rust API 与数据库连接均沿用原配置。

- 这台原生节点未安装 Google Play 服务。官方 SDK 冷启动约 34 秒完成模型状态查询，随后约 3 秒完成下载。冷启动后的 8 路回放为 56/60 原样识别，24 条错拼中 0 条变成正确答案。
- 验证发现旧 APK 不会随 Android 启动，新增只接收系统启动广播的接收器后重测。阻断工作进程容器的 IPv4/IPv6 主动出站，重启容器后 APK 自动启动并读缓存，日志中无重新下载。单路和预热后的 8 路回放均为 56/60 和 0/24。修正前的一次离线重启首轮 8 路请求中出现过拒绝。
- 容器内存采样峰值约 1,060 MiB，宿主采样最低可用内存约 1,403 MiB，采样期内容器 OOM kill 数为 0。
- Docker 重启策略为 `unless-stopped`。本次新增 `/etc/modules-load.d/tsz-mlkit-redroid.conf` 和 `/etc/modprobe.d/tsz-mlkit-redroid.conf` 为工作进程加载 Binder，并核对了模块载入参数与容器自动恢复。整台主机因升级重启后的恢复仍待现场复核。
