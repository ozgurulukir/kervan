# ⛵ Kervan（中文文档）

[English](../README.md)

> 中文文档由英文文档翻译而来，可能落后于最新版本；以英文文档为准。

## ⛵ Kervan — 具备持久记忆、多客户端访问与舰队网格的 AI 编程 Agent

Kervan 是一个开源 AI 编程 Agent，基于 Rust 核心引擎，具备持久记忆、本地多客户端会话共享、定时任务和实验性自我改进功能。它以守护进程方式运行，同时连接终端、Telegram、WhatsApp、飞书和 Web。

和那些关掉窗口就失忆的 Agent 不同，Kervan 会随着使用不断积累对你和你项目的了解。用得越多，越好用。

> Rust 工作区（#1229）：根目录 `Cargo.toml` 统一管理 `kervan-core` 与 `kervan-web` 两个成员，共享 `Cargo.lock`、发布配置与
> lint 策略。`kervan-web` 是基于 Axum 的 Web 网关运行时（#1235 起取代已退役的 Node/TS `server.ts`），支持 `--host` /
> `--port`（默认 `127.0.0.1:8080`）、启动时输出横幅与构建标识，并在 SIGINT/SIGTERM 时有限时优雅停机：HTTP 安全边界、
> `/ws` 升级路由与静态文件（#1239 切换后提供构建好的 `ui/dist` SolidJS 捆绑包）均已接入，WS 关闭码 1012 表示可重连。
> SmartUI 实时数据通道与表单通道已移植为 Rust 模块（#1232）：白名单默认拒绝、符号链接拒绝、2 MiB 上限、`tail`
> 限制在 1..=1000、每连接最多 64 个监听，并在断开时清理；状态根目录只经 `brand_home` 解析。黑盒 HTTP/WS 一致性测试
> 直接启动编译后的二进制进行验证；详见 [INTERNALS.md](INTERNALS.md) "Rust workspace and the web gateway"。
> 共享前端包位于 `ui/`（`kervan-ui`，SolidJS + Vite + 严格 TypeScript + Vitest，#1236）：线协议类型由
> `kervan-web` 经 `ts-rs` 生成到 `ui/src/protocol/generated.ts`，并由 `kervan-web` 的集成测试在
> `cargo test --workspace` 中检查漂移；`WebSocketTransport` 处理重连与 `/quit`（`CLOSE_QUIT`）停靠语义；
> 内置资源加载器保持 `script-src 'self'` CSP 与 SHA-256 清单校验；主题令牌由 `style.css` 迁移并拆分到
> `ui/src/styles/`，`npm run build:ui` 会校验构建产物不含内联脚本。

## 核心特性

### 🧠 持久记忆

- 项目级记忆 — 每个项目目录独立的 `memory.jsonl`
- 全局记忆 — 跨项目的个人偏好和决策
- 自动注入 — 记忆自动加载到系统提示词中
- 手动管理 — `/memory add`、`/memory list`、`/memory delete`

### 📱 全局守护进程，多客户端

- 一个守护进程管所有项目 — 单个 daemon 进程管理所有项目目录的会话
- 项目级会话 — 每个工作目录有独立的会话历史和记忆
- 多设备访问 — 在配置好的 gateway 可访问 daemon 时，可从其他设备继续任务
- 实时流式输出 — 所有客户端同步看到工具调用和响应
- 无冲突 — 两个终端在不同目录工作，使用不同会话，互不干扰
- 会话持久化 — 对话在守护进程重启后自动恢复，按项目目录绑定
- 工作区信任门 — 可信工作区注册表 + 启动门控，全新安装默认启用（`trust_gate.enabled: true`），既有配置升级保持原值（影子模式不拦截，仅留审计记录）；`kervan trust add|list|revoke` 管理（详见 [USAGE.md](USAGE.md) "Workspace Trust" 一节）。守护进程的 `config.set`/`config.reload`、`trust add|revoke` 与遥测开关始终读写其启动配置路径（`--config` > `KERVAN_CONFIG_PATH` > 状态根，#942），`kervan doctor` 报告的是**所读配置文件**的信任门状态并在与守护进程路径不同时告警（`health.config_path`）。Web 网关即使以用户主目录作为允许根，也会拒绝其中的点目录（`~/.ssh`、`~/.aws`）与 Kervan 状态根（#941）。4403 拒绝帧现在列出网关**实际生效**的允许根，表内没有的 `workspace-not-allowed*` 原因（半升级网关发出的裸旧版原因，#952）一律归入"放宽允许根"提示——只有 `:missing` 才提示重建目录；网关启动时在允许根日志旁输出构建标识，并在磁盘上存在晚于进程启动的 `src/` 模块时响亮告警，且此后每 60 秒复查一次——运行中途落盘的更新会在一个周期内被点名，且仅在新文件集合变化时告警一次（仅启动时检查永远看不到启动之后落盘的半升级），两个安装器也会打印对应的重启提示（尽力探测进程，探测不可靠时无条件打印）。`projects new --trust` 在信任门通过后还会对账网关允许根（`KERVAN_WEB_ALLOWED_ROOTS` > 全局 `web.allowed_roots` > Rust 网关默认值）：项目落在每个根之外时在守护进程日志告警并给出确切修复（把路径加入全局配置的 `web.allowed_roots` 或设置该环境变量后重启网关）。两点如实说明：网关的最高优先级 `--allowed-roots` 命令行参数**不**在对账范围内——守护进程无法读取另一个进程的 argv，此时告警可能双向出错；解析成功但规整后为零条目的来源（如 `web.allowed_roots: [""]` 这类笔误）镜像网关的"全部拒绝"行为，以 `(allowed: (none set))` 告警而非保持沉默。仅当没有任何可镜像的来源能解析（无环境变量、无配置列表、无主目录）时才静默跳过——此时网关走的是守护进程无从得知的 cwd 兜底。

### 🔄 自我进化引擎（实验性）

一个闭环学习循环：

- 轨迹记录 — 每次交互自动记录工具调用、结果和耗时
- Skill 自动生成 — 复杂的成功任务自动提取为可复用的 skill 候选
- 自我评估 — 每 15 个任务触发反思，创建或改进 skill
- 用户评价 — 对交互评分（good/bad），构建偏好数据
- 训练数据导出 — 导出可进一步整理为 DPO/RLHF 数据集的轨迹 JSONL
- 个人级进化 — skill 和轨迹跨项目积累（`~/.kervan/evolution/`）
- Evolve 工具 — Agent 可自主创建、改进和提升 skill

### ⏰ 定时任务

- 周期执行 — 在守护进程内自动运行预设的提示词
- 灵活调度 — `every 30m`、`every 2h`、`daily 09:00`、`weekly mon 09:00`
- 结果推送 — 定时任务结果推送到所有连接的客户端（终端 + Telegram）
- 持久化 — 任务保存在 `~/.kervan/cron.json`，守护进程重启后自动恢复
- 完整能力 — 每个任务都拥有完整的 Agent 工具访问权限

### 📄 文档问答

- 上传文件 — 通过 Telegram 或终端（`@file.pdf`）上传 PDF、DOCX、图片
- 文本提取 — 客户端侧 DOCX 用 mammoth，PDF 用 pdf-parse
- 守护进程侧 DOCX — 网关附件解析使用内置硬化提取器（单一固定部件、32 MiB 解压上限、损坏归档即失败）；详见 [INTERNALS](INTERNALS.md)
- 原生文档 — PDF 可直接发送给 Claude API
- 图片理解 — 支持 Anthropic 和 OpenAI 兼容 API 的多模态
- Tab 补全 — 终端中输入 `@` 后按 Tab 自动补全文件路径

### 🗂️ 项目级隔离

- `/cd` 命令 — 运行时切换工作目录，相当于切换项目
- 自动初始化 — 新目录自动创建 `.kervan/` 配置骨架
- 项目绑定会话 — 每个目录对应独立的持久化会话文件
- 自动恢复 — 重连时自动恢复项目的对话历史
- 项目指令 — `KERVAN.md` 按项目加载到系统提示词
- 记忆隔离 — 每个项目有独立的记忆存储

### 🗂️ 事件溯源资产目录（Event-Sourced Catalog）

- 事件溯源存储 — 以 SQLite WAL 事件日志（`.kervan/catalog-events.db`）为单一可信源，具备完整的 ACID 保证和崩溃恢复能力。
- 派生导出 — 保持原子写入派生的 `.kervan/catalog.jsonl`，兼顾可读性与外部工具兼容。
- 乐观并发与原子交付物 — 基于 `append_if` 与 `Compare` 前置条件控制交付物流（`deliverable/<project>/<pointer>`），严格执行 4 步原子顺序（原子写入、条件追加、符号链接原子替换、冲突策略处理），彻底消除丢失更新与中间态空指针。内容哈希相同的 `Unchanged` 快路径只回指事件记录的 `versioned_path`（先校验树内与文件存在），并核对 `base_version`；指针替换失败会作为错误上报，绝不谎报成功。
- 冲突策略与崩溃恢复 — 支持 `keep_both`（默认保留双方产物）、`reject` 与 `supersede` 冲突策略；守护进程启动时自动执行 `reconcile_pointers` 修复指针并清理未提交孤儿文件。
- 级联依赖与精准失效 — 通过 `InputRef` 索引实现下游依赖的精准级联失效，杜绝字符串模糊匹配导致的误失效。
- 可恢复事件监听与游标（Resumable Watch）— 提供无间隙、保序的事件流游标（`EventWatcher`），连接时先缓冲实时广播并回放历史日志，频道滞后（`Lagged`）自动回退至 SQLite 范围读取；结合 `PRAGMA data_version` 轮询实现跨进程实时通知，并通过 `consumer_checkpoints` 持久化表保障重启后无损续订。轮询器现在把外部事件折叠进守护进程的内存目录状态与新鲜度投影（逐条短锁），外部写入无需重启即可见；数据版本轮询器通过 `CatalogStore::fold_records` 原地折叠（`refresh` 复用同一辅助方法），不再整块替换状态，避免并发本地写入被丢弃。游标在连接与滞后补读时拒绝从已被保留策略裁剪掉的序列**显式续订**，不再静默跳过缺口，且报错中的续订点是「最后已投递序列号」（下一条待投递序列号减一）；未指定起始序列的首次连接始终从日志头部接入，不受保留策略影响。由于通知总线同样承载本地写入，投影按 URN 记录已应用的最高序列号，迟到的旧事件不会把较新的判定覆盖成 Green，其他 URN 的事件照常应用；外部折叠进来的 `EntryRecorded` 若哈希变化，也会像按需复核一样把下游依赖标为 Yellow。
- 响应式新鲜度投影（Reactive Freshness Projection）— 采用 Salsa 风格红绿判定（Red-Green）与早期截止（Early Cutoff）算法；内存中维护 `petgraph` 有向依赖图，上游变更若内容哈希未变则自动终止向下级联失效；内置文件监视器（`notify` 静态前缀监听 + 300 ms 防抖 + `.gitignore` 过滤 + `.git` 元数据感知）、单飞（Single-Flight）并发合并、代际计数器（Generation Counter）、时间轮 TTL 与定期对账扫描，常驻暖态查询实现 $\mathcal{O}(1)$ 零 I/O 亚毫秒级判定（p99 < 1 ms）。缓存的判定结果同时记录所依据的内容哈希、工作区根目录与 `FreshnessPolicy`，三者任一变化即失效重算；哈希变化时即便本次复核仍为 Fresh，也会把下游依赖标为 Yellow，杜绝沿用旧字节的 Green 结论。
- 因果图谱与根因分析（Causality Graph & Root-Cause Why）— 基于 W3C PROV 与 OpenLineage 语义构建有向无环因果图谱（`CausalityGraph`），严格通过 `has_path_connecting` 防御环路；支持 `kervan-team catalog why <urn> [--at <spec>] [--json]` 沿失效链反向深度遍历，精准定位陈旧资产的原始根因。
- 确定性时间旅行（Deterministic Time-Travel Replay）— 纯函数复用 `fold::apply` 事件折叠状态转移，精准重建任意历史序列号或 RFC 3339 时间戳的目录状态（`state_at`）；配合 `open_read_only` 只读连接保证时间旅行查询对数据库零修改（`PRAGMA data_version` 恒定）；支持在 `list`、`inspect`、`history` 和 `why` 命令中使用 `--at <spec>`。保留策略裁剪过的历史不再被静默重放：`ReplayInfo.notice` 明确告知更早事件已被裁剪，重建状态可能不完整。
- 交互式终端时间旅行与因果导航器（TUI Time-Travel & Why Navigator）— `kervan-team explore <urn|path>` 与 `kervan-team catalog explore <urn|path>`：基于 `crossterm` 构建响应式三栏终端驾驶舱（左侧事件时间线、中间因果依赖树、右侧实体/来源检视器），支持键盘方向键（`←`/`→`/`h`/`l`）亚毫秒级快照记忆时间旅行洗刷、`↑`/`↓` 光标移动、`Tab` 切换焦点、`Enter` 下钻上游依赖、`Backspace` 返回历史，具备守护进程在线与 SQLite 只读离线双模韧性，以及 RAII `TerminalGuard` 异常与退出恢复保障。
- 完整 IPC 与远程界面支持 — 提供 `catalogWatch`、`catalogCheckpoint`、`catalogHistory` 与 `catalogWhy` IPC 接口、Gateway SDK `/catalog [history|why]` 斜杠命令与只读卡片展示，以及子 Agent 自主诊断工具 `CatalogTool`。
- Web 界面交互式因果图谱与任务 DAG 可视化（Web Visualizer）— `gateways/web` 提供停靠式“📊 Graph & DAG”交互面板与顶栏/侧边栏切换；基于 Mermaid 10 客户端引擎将 `catalogWhy`/`catalogHistory` 渲染为 W3C PROV 因果图谱，支持时间旅行洗刷滑块（`1..head`）与 150 ms 防抖回放；订阅 `team/*` 事件实时动画更新多 Agent DAG 节点执行波次与状态；集成零依赖 SVG 平移缩放、节点详情抽屉检视、一键 SVG 导出与 Mermaid Markdown 复制。
- Web 外壳界面（#1083）— `gateways/web`：composer 高度上限现在在 JS 与 CSS 两个孪生定义中统一命名（`app.js` 中的 `COMPOSER_MAX_HEIGHT_PX` 与 `style.css` 中的 `--composer-max-height`），使胶囊上限与 JS 自适应高度不会漂移；发送门控由 composer 的全部内容（文本加每个已暂存附件）驱动，纯图片提示也能启用发送（回合结束时中止控件立即换回发送）。Enter 仅在非 IME 组合输入时提交（`e.isComposing` 或 `keyCode === 229` 永不提交），Shift+Enter 插入换行，↑/↓ 遍历提示历史并保留草稿。斜杠菜单仅当整个 composer 是单个无空白、以 `/` 开头的 token 时打开；它列出共享注册表（`slashCommands.js` 中的静态投影，由 `slashMenuParity.test.ts` 对 `CANONICAL_COMMAND_REGISTRY` 钉住，菜单不会谎报服务端可接受的命令），为特权命令标注锁形图标但不隐藏，指针选择时焦点保持在 composer；接受后写入 `/cmd ` 且不发送。粘贴与拖放经附件管线暂存（被拒文件会点名，绝不静默吞掉），窄屏 rail 回退把每个隐藏目标委托给其 rail 按钮。`shell1083.test.ts` 在真实页面上启动并断言每项行为（#736 风格），而非断言源文本。
- Web Diff 面板文本提取与按文件分组（#1160）— `gateways/web`：Shell 结果是对象（`{stdout, stderr, exit_code, output}`），工具卡片在 diff 闸门运行前先通过共享的 `toolOutputText` 提取纯文本，避免 `JSON.stringify` 把换行压成字面 `\n`；非字符串字段永不进入闸门（数组内容块/嵌套对象返回空串）。面板从 `toolCards.js` 拆为 `diffPanel.js`，由同一套解析器（`diffFileSections`）读取 `@@ -a,b +c,d @@` 的 hunk 行数，因此活动 hunk 内相邻的删除行 `--- ` 与新增行 `+++ ` 保持为内容而不是拆出虚假的文件头，`+++` 标记与 `++` 前缀内容也不会被误计；每个 `diff --git` 块渲染为可折叠的按文件区段（标题为文件名与 `+N −M · K hunks`，首个文件区段默认展开，复制仍输出原始 unified diff）。自 #1164 起面板不再自动打开，`app.js` 的 `tool_result` 处理器既不再为 diff 提取文本也不再嗅探 diff：由卡片自身的闸门（`public/diffPanel.js` 的 `looksLikeDiff`，作为依赖传入）负责判定，成功的 diff 结果收为一行 `Diff: +N −M · K files · K hunks` 摘要（`diffSummary` 从 `diffFileSections` 聚合，缺少面板依赖时安全降级为原文输出）加一个 `View diff` 按钮，只有点击该按钮才会打开面板——同一份 diff 不会再同时以原文出现在记录中又自动占据 45% 宽度的侧栏；后台标签页也会在各自的记录中渲染同样的摘要卡片。
- Web 网关优雅关停与可测连接接缝（#786、#787）— Web 是唯一没有 SIGTERM/SIGINT 处理器的网关：systemd 主动停止时套接字以 1006 断开，单元被记为 `Failed with result 'exit-code'`。现在收到信号后停止接受新连接、以 1012（"服务重启"，客户端 `closeCodes.js` 判为瞬态，标签会重连而非驻留）关闭所有实时套接字、关闭 HTTP 服务，待套接字排空后以 0 退出；5 秒硬定时器强制退出 0，避免单个卡死套接字拖过 systemd 超时。关停不主动拆除每连接 IPC：回合可能仍在飞行，断开其写入端会与守护进程的提交锁竞态；拆除由套接字自身的 close 处理器（含脱离观察上限）负责，重连从 `init` 与 `session.info` 重新推导忙碌/结果。`wss.on("connection")` 主体已提取为导出的 `createConnectionHandler(deps)` 接缝（注入日志、拒绝日志、允许根、守护套接字、会话回合注册表、IPC 工厂与控制通道），`main()` 只做装配；`connectionHandler.test.ts` 用真实 `ws` 连接与真实升级门禁、假 IPC 客户端覆盖每条握手拒绝（不存在的 cwd、越界 cwd、外来 session、无 `client_id` 的守护进程、信任卡 Deny）与放行路径的 `init` 帧，`gracefulShutdown.test.ts` 覆盖两种信号与强制退出路径，并以行为断言验证客户端把 1012 判为瞬态。（#1235 起该运行时已由 Rust `kervan-web` 取代：Node/TS 的 `server.ts` 与服务端模块已退役，`wss.on("connection")`/`createConnectionHandler` 的接缝由 `ws_gateway.rs` 的升级门禁与 `shutdown.rs` 承接；1012 关闭由黑盒一致性测试钉住，systemd 验证步骤见 `deploy/systemd/README.md`。）
- 跨项目资产与依赖联邦追踪（FederatedCatalog）— 规范跨项目全局 URN（`urn:kervan:<category>:<project>:<id>`）；基于 `~/.kervan/projects.json` 提供多工作区联邦协调器（`FederatedCatalog`）；跨项目只读隔离保障（`CatalogStore::open_read_only` / `SQLITE_OPEN_READ_ONLY`）杜绝异地修改风险；支持跨项目因果图谱缝合（`stitch_cross_project_why`）追踪上游依赖与失效根因；支持跨项目新鲜度校验与输入内容哈希比对（`check_freshness`）；团队与子 Agent 预检门禁（`TeamTool` 支持 `required_deliverables: ["urn:..."]`）在依赖缺失或陈旧时快速失败；提供 CLI `kervan-team catalog fleet [--json]` 与守护进程 IPC 接口 `catalogFleetStatus` 汇总全舰队工作区交付物新鲜度大盘。
- 来源联邦与舰队分级门禁（Provenance Federation, #208）— CAS 传输双侧登记：发布节点 worker 为清单声明的发布登记 `perspective: "publisher"` 源侧条目（sha 本地计算、origin 为自身 URN），落地节点条目带 `perspective: "landing"`，双方携带 `attested` 状态；`FleetArtifactFold` 按消费 FleetEventBus 上的登记事件、按 `content_sha256` 去重折叠为单一逻辑资产（双视角、节点+视角幂等去重、上限 4096 逐出最陈旧者），折算总数经 `catalogFleetStatus` 的 `total_logical_artifacts` 上报。舰队分级门禁复用 mesh `TrustTier`（无平行 ACL）：条目元数据 `min_viewer_tier` 戳（如 `"director"`）使低级别查看者的联邦检索不可见；`FederatedSearchHandler::answer_request` 对每个条目无条件过闸 —— 格式错误（含非字符串值，提取时字符串化而非丢弃）一律闭门（fail closed），隔离 `Untrusted` 级别无差别不可见；`context_handoff` / `decision_request` 邮件引用本地资产被接收时自动按消息类别投递级别（director）打戳（仅收紧可见性，只读/异地存储跳过）。可见性开关 `catalog.fleet_visibility`（默认 `origin-tagged`）：`local-only` 工作区不向 FleetEventBus 发布、被舰队查询/聚合计数/omni-search 跨项目联邦（含服务远程对端交付物扫描）跳过；项目本地覆盖仅接受 `local-only`（不可放宽），并对守护进程活动工作区与所有外来工作区（只读打开时解析 `config::workspace_fleet_visibility_override`）一律生效。
- 全舰队混合语义交付物检索（Hybrid Semantic Deliverable Search）— 结合 Okapi BM25 词法倒排索引（`bm25.rs`，支持 camelCase/snake_case/kebab-case 切分与词干归一化）与稠密向量语义检索（`vector.rs`，128维零网络确定性局部启发式特征哈希），通过互易排名融合（RRF，$k=60$）合并排序结果；应用 15% 新鲜度乘子加权（`🟢 Fresh` vs `🔴 Stale` 标识）；严格通过 `fs_atomic::validate_in_tree_rel` 防范路径穿越并限制 64KB 内容摘要；无缝接入 `CatalogTool`（`hybrid: true` 或 `catalog.search.enabled`），在禁用或未配置时自动平滑回退至关键词子串检索；携带 `content_sha256` 的查询（CAS 交付物清单中的 sha）始终走精确匹配的 find-by-sha 路径，不经混合引擎加宽。
- 统一认知与交付物检索工具（Unified Cognitive & Deliverable Search Tool）— 内置 `UnifiedSearchTool`（别名：`unified_search`、`omni_search`），将长期记忆（事实、偏好、ADR 架构决策、历史偶发事故）与资产目录交付物（代码资产、API 规范、RFC）桥接为统一检索界面；基于 `tokio::join!` 并行检索与分数融合，支持多维度过滤（`all`、`memory`、`deliverable`、`decision`、`incident`）；匹配的本地记忆自动记录回想衰减提升（`record_recall`），异地项目记忆保持严格只读；支持跨项目工作区发现；通过守护进程 `unifiedSearch` IPC RPC 接口与终端/网关 `/find` 斜杠命令向所有表面开放。
- 飞书/Telegram 网关残余问题加固（#1202）— 飞书格式化不再把长回复硬切到 15000 字符，发送端按段落拆分并发送续消息；`feishu.allowedUserIds` 为空时默认拒绝所有发送者，只有在配置中显式设置 `feishu.allowAnySender: true` 才恢复“允许任意发送者”（详见 [CONFIGURATION](CONFIGURATION.md)）；飞书改用共享的 `installGatewayErrorHandlers`；Telegram 命令结果按 HTML 标签/实体边界拆分并在必要时回退纯文本，语音笔记不再静默丢弃，而是给出明确的“不支持”提示。
- 统一斜杠命令桥接（#598）— Telegram、WhatsApp、飞书与 Web 网关共用 `GatewayCommandBridge` 与各信道的 `ChannelFormatter`（Telegram 使用 HTML 格式器）。Telegram 的命令表由 `CANONICAL_COMMAND_REGISTRY` 派生，因此同样支持 `/wake`、`/project`、`/home`、`/back`、`/tasks`、`/task_stop`、`/find`、`/mesh`、`/team`、`/catalog`、`/session`、`/sessions`、`/config`、`/trust`；仅聊天传输相关命令（`/start`、`/status`、`/export`、`/quit`、`/help`）保留在本地。
- WhatsApp 连接连续性与引用媒体（#1201）— `SocketBindingRegistry` 在 Baileys 更换 socket 时替换唯一的 `messages.upsert` 监听；带代际校验的替换会释放旧 emitter 监听并将外发轮次指向新 socket，而不重置进行中的轮次会话。守护进程重连时为新的 IPC 客户端重新订阅 `stream/event`（并释放旧订阅），绝不用旧 disconnect 回调里捕获的过期 socket 覆盖当前连接。引用图片/文件的回复经 `MediaHandler` 下载并随附件入队；不支持、媒体关闭、下载/上传失败和守护进程未连接仍会提交用户原文并明确提示，绝不静默丢弃消息。`/gateway logs` 改为异步读取有界尾部（UTF-8 安全、保留最新请求行），大日志不再阻塞 Baileys 事件循环。
- 多 Agent DAG 调度引擎（petgraph 调度重构）— 团队编排调度器（`DagScheduler`）底层迁移至 `petgraph::stable_graph::StableDiGraph`；通过 `petgraph::algo::is_cyclic_directed` 与 `has_path_connecting` 实现严格环路拦截，通过 `BinaryHeap` 实现优先级确定性 Kahn 拓扑排序（$\mathcal{O}((V + E) \log V)$），通过增量入度分层队列生成并行执行波次（$\mathcal{O}(V + E)$，千节点 < 1 ms），支持传递依赖子图提取（`subgraph`）与标准 Graphviz DOT 导出。
- 团队运行的共享可见性（#1086）— TeamTool 内联团队与 IPC 团队统一发布到守护进程的共享 `TeamManager`（`TeamExecutor::with_shared_manager`：启动时写入 Running 快照、携带真实事件/检查点/中止句柄的活跃句柄、结束时写入终态快照），Graph & DAG 面板不再对内联团队显示空态；未来被中途取消的运行由 drop guard 清理（活跃句柄移除、未终态快照标记为 Failed）；固定 id 的重复运行由代次（generation）隔离，旧运行的终态写入/清理绝不覆盖新运行；`teamList` 派生实时 `running` 并按最新优先排序，面板优先选择运行中的团队；`teamExecute` 重跑会把终态快照重置为全新运行。详见 [INTERNALS](INTERNALS.md)「Shared team visibility」。
- 多工作区与项目自主发现（ProjectTool）— 内置 `ProjectTool`（别名：`projects`、`workspace`、`ProjectListTool`），支持 `list`、`get`、`register`、`update`、`remove` 操作，为 Agent 提供跨项目工作区发现能力；注册表条目是「指针」而非「保证」：`projectsList` 为每个条目回报 `exists`（由挂在 `SharedState` 上、供所有 IPC 客户端共享的 `utils::fs::CwdExistsCache` 单次批量 `stat` 得出：单批独占且有预算上限，同一 cwd 向量的并发调用会加入在途批次并等待其答案，而不是被一律告知「未知」——这正是多个恢复的标签页不会除一个外都渲染出旧版侧栏的原因；完整答案按 cwd 向量缓存 `CACHE_TTL`，命中即不再重复 `stat`，新注册的项目不会被旧向量答案误答，部分答案（挂死的挂载点）绝不作为真相缓存；挂死的挂载点不会拖住共享客户端消息循环），因此 Web 侧栏会把无法打开的条目标注为 `not openable`、给出 `aria-disabled` 与路径提示、且不提供点击（刻意不做置灰：四种淡化方式实测均不可用（默认主题下整行或标签 `opacity: .55` 把文字从 12.04:1 压到 4.60:1，而在 catppuccin-latte 与 tokyo-night-day 两个浅色主题里同一手法落到 2.47:1 与 2.05:1；`.proj-path` 行在默认主题下从 6.03:1 跌到 2.80:1、latte 下仅 1.63:1；按颜色淡化只是把问题搬走——latte 的 `--text-dim` 本身仅 2.63:1），状态改由徽标文案本身承载；徽标用正文色 `--text` 配红框，而非红字，因为红字在 latte 主题下只有 4.46:1）、`/project list` 与各聊天入口在行内标注并汇总「N of M … cannot be opened from this host」；字段缺省（`undefined`）表示守护进程未能作答，一律按「可打开」处理，绝不臆造否定结论 (#788)；在派发跨项目团队（`TeamTool(project: ...)`）前自主检索注册的工作区与路径，`list` 和 `get` 均为只读并发安全（`is_read_only = true`），避免后台与无头会话触发交互式权限阻塞。；`remove` 操作（`/project remove <id|索引>`、`projectsRemove` RPC）可注销条目，但只改注册表、绝不删除目录，且当该项目存在运行中的团队时一律拒绝，防止孤立正在运行的任务。
- 定时任务与提醒工具（CronTool）— 内置 `CronTool`（别名：`cron`、`schedule`、`reminder`、`ScheduleTool`），向 Agent 开放守护进程持久化调度器（`~/.kervan/cron.json`）；支持自主安排周期检查、定时维护和未来提醒（`every <周期>`、`daily <HH:MM>`、`weekly <day> <HH:MM>`），`list` 操作具备只读并发安全（`is_read_only = true`），支持 `list`、`add`、`remove`、`toggle` 操作。
- 后台任务管理工具（TaskTool）— 内置 `TaskTool`（别名：`task`、`bg_task`、`background_task`、`BackgroundTaskTool`），向 Agent 开放守护进程异步任务管理器（`TaskManager`）；支持自主在后台启动耗时编译、测试或基准评测（`operation: "start"`），查询进度与输出结果（`operation: "status"`），列出所有任务（`operation: "list"`）以及中止任务（`operation: "stop"`）。`list` 与 `status` 具备只读并发安全（`is_read_only = true`），并通过防 Fork 炸弹保障（`resolve_without(&["TaskTool"])`）防止子引擎递归调用。
- Fixture 调度与模板隔离（#1186）— 固定装置定时调度只在派发结果 `ok: true` 时推进 `last_run`；门禁拒绝、`ok: false` 与派发器 panic 仍发出事件但保留重试槽位。`file:` 模板对基础目录与目标路径双向规范化并复查包含关系，树内符号链接无法越界读取；演化评分改写走原子临时文件 + rename。
- DAG 异常终态账本（#1186）— 长寿命 fixture 执行器保留终态团队快照供状态查询，但超过 `MAX_RETAINED_TERMINAL_TEAMS` 时通过 `remove_team` 淘汰最旧条目；DAG 任务 panic 返回的 `JoinError` 会按任务 id 映射回 agent，将节点与 agent 标记为 `Failed`、跳过依赖节点、释放并行槽并发布终态事件，避免停滞巡检把失败运行误判为仍在运行。
- 分布式安全网格传输、全舰队事件总线桥接与跨主机协同（Mesh Transport, Event Bus Bridge & Remote Team Dispatch）— 基于 Ed25519 主权节点身份与 Noise XX 相互认证加密通道（具备 10s 单步与 30s 全局握手超时及生命周期追踪，杜绝半开僵尸连接），实现跨物理主机的零信任安全互联；内置零配置局域网发现（mDNS 与 UDP 组播回退）与首次交互审批门禁（SAS PIN）；在 Stream 0x03 复用全舰队事件总线桥接（FleetEventBus Bridge），具备 Origin 标记、防回环跳数限制（MAX_HOPS=3）与 4096 槽 LRU 去重环形缓冲；支持断网分区恢复高水位线回放（EventCatchupSync）与远端事件零磁盘写入隔离（Zero-Disk-Write）；在 Stream 0x05 开放原生联邦元工具（RemoteToolProxy），向模型注入认知教学并在 ToolContext 传递执行位置与调用方 URN，通过 Ed25519 ToolAttestationEnvelope 实现调用防伪签章与私钥物理隔离；在 Stream 0x05 支持远端团队子任务派发的完整收发链路（多路复用路由器 + MeshWorker 沙箱中的 subagent_task 工具：远端执行永不复用调用方路径，默认隔离于全局 `~/.kervan/mesh/worktrees` 目录且具备 0700 权限，隔离团队在执行节点以 git worktree 物化，租户边界先验校验），并经 Stream 0x07 传播跨节点任务中止（DistributedAbortHandler），经 Stream 0x08 打通联邦全域检索（FederatedSearchScatter 收发链路：显式 mesh 作用域在网格停用或无对端时响亮报错，绝不静默降级为仅本地结果）；在 Stream 0x04 提供跨主机存发式代理邮箱（AgentMailbox，信封传输而非聊天会话：对端离线期间信封有界暂存、重连即冲刷投递并以签收帧去重退休，TTL 与认知 TTL（制品哈希变更即弃投）双重保鲜，投递落地触发 `mailbox.message_received` 唤醒会话且载荷显式标注为不可信数据，信封携带 Ed25519 送达签收并对钉扎公钥验签，双向经 ExtractionGuard 凭据擦除，仅接收寻址至本节点的信封以防开放中继；另有只读邮箱监管面（issue #136）：每次生命周期变迁（入队、丢弃、投递、过期、陈旧、签收、拒收）均向有界生命周期日志（`MAILBOX_JOURNAL_CAPACITY=1024`，仅观测、绝不参与投递决策）追加完整信封快照，四个严格只读的 IPC 方法（`mailboxList` / `mailboxDetail` / `mailboxThread` / `mailboxHealth`，别名 `mailbox.*`）暴露实时队列、日志历史、按 `correlation_id` 双向还原的对话线索与逐对端深度/容量健康视图，由 Web 网关在严格方法白名单与逐键参数净化后渲染为三栏邮件客户端式监管面板（收件箱/发件箱/队列/过期四个文件夹与健康页签），每条消息按置顶注册表核验出处并给出 verified / invalid / missing / unknown_peer 签章徽章（本节点自寄的回环邮件显示为 self 出处，且仅当信封签名对本节点自身公钥验证通过时才标记 self 签章，未签名记 missing、伪造记 invalid），全程零变更操作）在 Stream 0x06 提供网格内 CAS 交付物传输（内容寻址缓存 + 分块流式拉取：按 URN 与预期 SHA-256 请求制品，逐块滚动哈希校验且要求分块连续落盘，任何篡改即清除暂存并拒绝传输，校验通过才原子晋升至 `~/.kervan/cache/cas/<sha256>`；服务端先验校验 `MeshPeer::allows_project` 租户边界，未获授权或未钉扎的对端失败关闭，256 MiB 硬顶与续传（`fetch_artifact_resume`）齐备，分块 44 KiB 以适配 Noise XX 单消息 ~64 KiB 上限；可恢复重发布零浪费（issue #180：发布端以 `<store>/memo.json` 哈希备忘录按项目 slug+规范路径+大小+mtime 记忆 sha，命中且 blob 仍在库即免重哈希/重写，全部命中时记录 `resumable: N/N cache-hit`，`KERVAN_CAS_FORCE_REHASH=1` 可强制全量重哈希，备忘录仅记录本地计算的哈希、绝不采信对端输入；拉取端 sha 已在本地缓存时于拨号前短路，不再触发 0x06 远端传输））；结合分布式审批门禁（DistributedConsentGate，120s 超时与会话白名单缓存）、防外泄沙箱（ExtractionGuard 凭据擦除与工作区路径隔离）以及团队 DAG 硬件亲和性调度（RemoteNodeSelector），实现全舰队安全无缝的分布式多 Agent 协作。旧版网格状态仅从守护进程自有的 `<state_dir>/workspace/.kervan/` 自动迁移（要求普通文件、非符号链接、属主为守护进程用户、非组/其他可写且通过模式校验）；`<cwd>/.kervan/mesh_identity.json` 绝不导入，仅输出警告，需检查后手动复制到状态目录并重启。 网格加固（#567/#568/#569）：每条连接携带单调递增的连接纪元，旧套接字的退出仅在纪元匹配时才拆除会话，避免重连时误伤新会话；入站执行必须显式携带 `project_slug`（仅获 `["*"]` 授权的对端可省略），缺失时以结构化错误拒绝，防止借用宿主项目上下文绕过租户边界；握手前帧上限收紧至 64 KiB（完整 16 MiB 仅在加密会话建立后启用），去重环按有效期先于容量逐出，审批门禁在放行时复查 TTL 拒绝过期条目。
- #1197 安全加固：舰队事件 feed 的结构化 extras 在写入 JSONL 前递归脱敏（对象/数组中的字符串均走 `WireScrubber`），失效 feed 句柄不再重开可预测的 `/tmp` 文件；技能/MCP/插件元数据读取统一经 `discovery::read_bounded_text`（仅普通文件、256 KiB 上限、拒绝 FIFO 与超限文件）；Consent Gate、`PairingState` 与 `kervan mesh pair` 共用拒绝歧义的对等节点标识符解析器；相对路径的 `mesh.remote_worktree_base` 被拒绝，避免沙箱根随 daemon 工作目录漂移。

### 🛠️ 内置工具

Shell（别名 Bash/sh/pwsh）、文件读写编辑、Grep、Glob、Web 搜索、Web 抓取、记忆管理、统一检索（UnifiedSearchTool）、定时任务（CronTool）、后台任务（TaskTool）、工作区发现（ProjectTool）、资产目录诊断（CatalogTool）、子 Agent、自我进化、Todo、Notebook 编辑、项目笔记、工具搜索等。

### 🔌 可扩展

- MCP 协议 — 连接外部 MCP 服务器获取更多工具
- Skills — Markdown 格式的技能文件（个人级 + 项目级）
- 插件系统 — 目录式插件，包含工具、技能和 MCP 配置
- 200+ 模型 — Anthropic 原生 + 任意 OpenAI 兼容 API

### 🔁 模型降级

- 自动重试 — 限流时指数退避重试
- 降级链 — 配置多个模型，限流时自动切换
- 透明提示 — 终端实时显示模型切换

### ⌨️ 快捷键

- `Ctrl+C`（任务中）→ 中止当前任务
- `Ctrl+C`（空闲时）→ 提示再按一次退出
- `Ctrl+C × 2` → 断开连接
- `Tab` → 自动补全命令和文件路径

### 🚀 v2.0 — 智能引擎层（全新）

Phase 2–4 新增特性，让 Kervan 更聪明、更安全、更快速：

#### 🔍 跨会话搜索（#5）

- **SQLite + FTS5** 全文检索所有历史会话
- 关键词搜索，返回带上下文片段的排序结果
- 3 周前看到的解决方案，秒级找到

#### ❄️ 冻结快照缓存（#6）

- 系统提示词和工具列表只在会话开始时构建一次，然后**冻结**
- 最大化 Anthropic prompt cache 命中率——每 turn 只有动态提醒变化
- 每次调用都省成本、降延迟

#### 👤 用户画像（#7）— 已移除

> `~/.kervan/USER.md` 已作为死面板移除（#1092）：其对提示词的实际贡献为零、
> mutator 无生产调用方，且其会话统计早已由 `telemetry.db`（更准确地）记录。
> 用户级自由文本通道仍然存在：`~/.kervan/AGENTS.md` 会在项目指令文件**之前**
> 注入系统提示词（纯 Markdown，无分节白名单）。已存在的 `USER.md` 原样留在
> 磁盘上，不再读取或写入。

#### 🔄 Skill 自改进闭环（#8）

- **5 阶段循环**：采集 → 评估 → 改进 → 验证 → 退役
- 基于相关率、成功率、用户评分和时效性综合评分
- 自动退役持续低效的 skill，对平庸 skill 生成改进建议
- 定期运行，保持 skill 集健康

#### 📐 自适应 Compact（#9）

- `AdaptiveCompactTracker` 根据压缩历史学习最优 `keep_recent` 参数
- 用户重复问压缩前内容 → 增大 `keep_recent`（保留更多）
- 压缩率差且无信息丢失 → 减小 `keep_recent`（压缩更激进）
- 范围 6–30 条消息，每会话自动调整

#### 🏥 工具健康监控（#10）

- 实时追踪每个工具的成功/失败/超时率
- **三级状态**：健康 → 降级（连续 3 次失败）→ 禁用（连续 6 次）
- 降级工具在系统提示词中显示警告信息
- 连续 5 次成功后自动恢复
- 只有真实的工具结果才会更新计数器：轮次中断或被健康机制禁用的工具拒绝，既不会降低工具健康度，也不会推迟其恢复时间

#### 🎯 意图预测（#11）

- 根据消息关键词预测用户意图（编码、调试、测试、重构、Git、研究…）
- 转移矩阵学习意图→意图的先后关系（如 编码→测试）
- 高置信度预测触发工具预加载提示

#### 🧮 上下文窗口智能分配（#12）

- 注意力评分 = 0.5×相关度 + 0.3×时效性 + 0.2×频率
- 必选块（系统提示词、工具）始终包含
- 可选块（记忆、skill、搜索结果）按评分贪心填充
- 预算超限时优先裁剪低分块

#### 🏖️ 沙箱执行（#13）

- 三种后端：**Bubblewrap**（Linux 命名空间）→ **Docker**（容器）→ 无沙箱（直接执行）
- 启动时自动检测最佳可用后端
- 可配置：读写挂载、网络隔离、内存/CPU 限制、超时

#### 🛡️ Prompt 注入检测（#14）

- **20 种模式**覆盖 6 大类：指令覆写、角色劫持、数据外泄、编码技巧、隐藏载荷、越狱
- 启发式评分，多匹配递减收益 + 跨类别加成
- 四级严重度：干净 → 可疑 → 危险 → 致命
- `sanitize()` 方法用 `[REDACTED]` 替换检测到的模式

#### 🔐 子代理深度策略（#15）

- 最大嵌套深度：3 层
- **逐层工具收紧**：Depth 0=全部工具，Depth 1=安全工具，Depth 2=只读，Depth 3=最小权限（仅 FileRead+Shell）
- 每层预算：轮次上限（100→30→15→5）、费用上限（$10→$2→$0.50→$0.10）
- 预算耗尽 → 自动终止子代理

#### 📡 流式工具执行器（#16）

- 实时分块输出：启动 → 进度 → 标准输出 → 标准错误 → 完成 → 错误 → 心跳
- `StreamWriter` / `StreamReader` 对，基于 `tokio::sync::mpsc`
- 可配置超时（默认 5 分钟）、缓冲区大小、最大输出（默认 1MB）
- 通过 `tokio::select!` 并发读取 stdout 和 stderr

### 🚀 v2.1 — 进化引擎（全新）

#### 📋 工作流模板引擎（#17）

- **5 个内置模板**：`code_review`、`bug_fix`、`feature`、`docs`、`refactor`
- 触发器匹配（`/review` → code_review 模板）
- 变量替换：`${variable}` 语法 + 步骤输出引用 `${stepN.output}`
- 条件工作流步骤（`condition` 字段）
- JSON 导入/导出模板，方便分享
- 支持创建自定义模板，定义专属工作流和变量
- URL 导入与 `WebFetchTool` 的所有出站抓取都经过 SSRF 防护（`net_guard`）：仅允许 http/https 且不带内嵌凭据，禁止环回、私网、链路本地（含云元数据端点）及保留地址段，DNS 名称的所有解析地址逐一校验，重定向逐跳重新验证，连接固定到已验证地址集

#### 🌿 Git 集成（#18）

- **分支管理**：创建、列出、切换、合并，支持名称验证和保护分支检测
- **提交管理**：暂存文件、使用约定式提交格式（`feat:`、`fix:`、`chore:`）、修改、撤销
- **冲突解决**：从合并标记检测冲突，以 ours/theirs 方式解决
- **PR 管理**：创建、按状态列出、审查、合并
- SSH 和 HTTPS 凭证管理，支持按主机查找

#### 🧭 模型路由（#19）

- **智能路由**：按任务类型选择模型（编码/补全/创意/分析）
- **成本感知**：简单任务优先便宜模型，复杂任务路由到高级模型
- **预算追踪**：设置消费上限，追踪 token 用量，超阈值告警
- **用量学习**：记录路由历史，基于使用模式生成优化建议
- **降级链**：主模型不可用时自动切换备选模型

#### 📊 遥测与监控（#20）

- **事件采集**：记录工具调用、模型请求、错误、会话事件
- **趋势分析**：检测时间窗口内上升/下降/稳定模式
- **多格式导出**：JSON 用于程序化处理，CSV 用于电子表格分析
- **聚合统计**：每工具使用次数、模型分布、错误率

#### 🔐 权限门禁（#21）

- **工具级访问控制**：按会话对每个工具进行授予/撤销权限
- **交互式提示**：在执行敏感操作前请求用户审批
- **权限缓存**：带 TTL 的决策缓存，避免频繁提示
- **默认拒绝模式**：初始全部工具拒绝，按需显式授权
- **无头工具带种子（#164）**：固定装置（fixture）循环启用时，无头运行所声明的工具带名称会在启动时播种为仅运行时的允许规则（仅限无头安全清单中的工具，如 `mailbox`）；交互式会话仍照常提示，拒绝规则始终优先，且种子绝不写入配置文件（详见 [PERMISSIONS.md](PERMISSIONS.md)）
- **状态根写入保护（#1097）**：Agent 对状态根下 `AGENTS.md` 与 `config.json` 的写入被无条件拒绝（在锁定的管理器第 0 步评估，根目录由守护进程启动时布防并由无头子会话继承）；任何规则、授权或 BypassPermissions 模式都不能放宽，状态根下其他文件与项目自己的 `AGENTS.md`/`config.json` 仍可写（详见 [PERMISSIONS.md](PERMISSIONS.md)）

### 🖥️ CLI

- **18 个新 CLI 命令**，覆盖 5 个模块（`/template`、`/git`、`/model`、`/telemetry`、`/permission`）
- **Unix socket IPC**：基于 Unix 域套接字的 JSON-RPC 2.0 + NDJSON 流
- 自动发现 daemon socket：优先使用固定 socket（Linux 为 `$XDG_RUNTIME_DIR/kervan.sock`，macOS 为 `/tmp/kervan-sockets/kervan.sock`），再回退到 cwd-hash socket

### 运行时可观测性

- `kervan telemetry [status|stats|trends|events|export|on|off]`（#799、#800、#814）：通过预握手 `RecoveryRpc` 直接查询或导出 `telemetry.db`，无需打开会话或手写 `sqlite3`；`turns` 表记录 `outcome`、`error_code`、`model` 与工具明细（含中断/预算/超时终止路径），`tool_health_state` 跨重启持久化工具健康状态，并由 `telemetry_max_rows`（默认 `50000`，限幅 `100..=1000000`，`0` 回退默认值）与 `telemetry_retention_days`（默认 `90`，限幅 `1..=3650`，`0` 回退默认值）在启动及每 100 条写入时裁剪，`telemetryEvents` 返回经 `WireScrubber` 脱敏的游标分页事件流。`stats` 额外显示累计 Shell 用法（#886）：`shell_usage` 表仅存计数器（程序名 + 形态位掩码 + 调用次数，无命令文本或参数），按 Shell 调用尝试统计（含被拒/失败），程序名经 DLP 收敛为 `^[a-z0-9._+-]{1,32}$` 否则记为 `other`，`programs[]` 上限 50；该聚合不受 `since` 过滤。`tool_calls[]` 每条记录带 `kind`（`normal`/`aborted`/`blocked`）：中断的工具调用与被健康机制拒绝的调用不计入单工具用量统计，中断的轮次记为 `TurnOutcome::Aborted`，计入 `aborted_turns` 而非 `failed_turns`。每轮还记录 `origin`（`cron`/`wake`/`team`/`task`/`fixture`，普通交互轮次为 NULL；cron/wake 由 `session_kind` 分类，#1106），`telemetryStats` 与 `telemetryEvents` 分别聚合 `turns_by_origin` 与 `tokens_by_origin`（`origin` 同样经 `WireScrubber` 脱敏），因此可以按生成路径回答“夜间 cron 本周花费多少”。轮次延迟与重试遥测（#1167）沿用同一套幂等迁移：`turns.first_token_ms`（从该逻辑轮次首次 API 请求开始——含响应头延迟与重试退避——到首个助手 token 的毫秒数；未收到 token 为 NULL）与 `turns.attempts`（`INTEGER NOT NULL DEFAULT 1`，统计重试/回退，小于 1 记为 1，历史行默认 1）。`query_loop` 按逻辑轮次累计尝试次数，并在完成的工具/文本轮次以及终止的 abort/timeout/error 行上写入这两个字段（流主体超时记录 `stream_timeout`，操作员中止记录 `aborted`）；`telemetryEvents` 的 turn 行同时携带 `first_token_ms` 与 `attempts`。`telemetryStats` 按 `since` 窗口内非空 `first_token_ms` 行计算最近秩 TTFT 分位数 `ttft_ms_p50`/`ttft_ms_p90`/`ttft_ms_p99`（始终存在，无样本时为 `null`）及 `ttft_sample_count`，`kervan telemetry stats` 渲染为 `TTFT: p50 …ms · p90 …ms · p99 …ms (n=…)`（无样本显示 `n/a`）。此外，流主体仍受 `api_timeout_secs`（默认 300s）硬上限保护（由 ingest 内的 `StreamIngest::Timeout` 执行，响应头获取在 `failover.rs` 中共享同一预算），并在到达上限前按阶段记录一次看门狗告警：`no_bytes`（尚无 SSE 事件）、`events_without_token`（事件在流动但尚无助手 token）与 `slow_body`（已输出 token 但流变慢），超时日志会标明终止时所处阶段。
- `kervan sessions [--json]` / `kervan model <list|set <session> <model>>`（#925）：只读查看当前守护进程的活跃会话（类型、工作目录、模型、连接客户端数、是否正在执行/是否停滞、在途工具及其耗时、Token/花费、最后活跃时间），并合并数量受限的持久化会话；`kervan model` 支持直接从命令行按会话 ID 切换空闲会话模型（繁忙会话返回 `-32002` 与 `current_model`）；`session.info`、`session.cost`、`session.tokens` 与 `turns.model` 均以引擎自身或实际退回执行模型为单一真值（`config reload` 只更新新建会话默认模型，不会改写运行中的会话模型）；Web 网关新增只读 **Live** 面板实时展示同一快照。按会话切换的模型现在会随守护进程重启恢复（持久化选择优先于客户端/配置默认值，`initialize` 显式指定模型仍优先；任务/团队模型读取仍跟随配置，#944）。
- `kervan diag [--json] [--timeout <ms>]` 与 `SIGUSR1` 任务转储（#802、#803、#806、#844、#845、#850、#925）：通过预握手 `health` 检测守护进程响应并在超时时明确报错，汇报 `/proc/self` 进程资源指标（RSS/CPU/FD/线程、窗口化 `cpu_pct`、事件循环 `loop_lag_ms`/`loop_lag_p99_ms`、`runtime_starved`，仅 Linux）、健康载荷中的 `daemon pid`（并与探测进程自己的 `cli pid` 分开展示）、非阻塞采集的 `session_models` 与有界停滞环（`turn_stall_threshold_secs`，默认 300s，含停滞 `model`）；在途工具会抑制轮次停滞计时，工具超过 300s 预算（加 30s 宽限）则置位独立的 `tool_overdue`；systemd 单元启用 `Type=notify` 与 `WatchdogSec=60s`/`CPUQuota=200%`/`TasksMax=512`（仅在全部活跃轮次均停滞或工具超预算时暂停 `WATCHDOG=1` 心跳）；Unix 收到 `SIGUSR1`/`SIGQUIT` 时原子覆盖写入脱敏的 `<状态根>/diag/task-dump.json`。
- 守护进程日志归属（#813）：在 systemd 托管环境下（检测到 `JOURNAL_STREAM` 或 `INVOCATION_ID`），`kervan-core --daemon` 保留 stderr 直连 journald（`log_sink: "journal"`）；独立启动或 Windows 服务模式写入状态根目录下的 `<state root>/logs/daemon.log`（8 MiB 上限与最多 3 代 `.1`..`.3` 轮转，并在 `health`/`sessionsList` 探测时按需懒轮转，不再写入易失 tmpfs），`health`、`sessionsList` 与 `kervan doctor` 均直接报告 `log_sink`/`log_path`/`log_bytes`/`log_rotated_at`。
- `health` RPC：无需握手即可调用，返回运行时间、版本、活跃会话数、客户端数、保留期计数（`pruned_total`、`last_prune_at`）、非阻塞采集的 `session_models`（id/类型/模型/busy 状态）与最新崩溃摘要（`last_crash`、`crash_artifacts`、`scan_truncated`，见下文）。它不包含工作区路径或会话消息详情；崩溃摘要是同一用户状态根里已经脱敏并截断的单行文本，因此会话路径卡住时仍能诊断。
- `schedulers` 块（#1105）：`health` 与 `sessionsList` 两个载荷都携带该块，
  在守护进程路径上从有状态工具包的句柄采样——cron 任务总数/启用数、
  在途运行数与最近一次启用任务触发的年龄（`last_fire_age_secs`，
  触发前为 `null`）、wake 生命周期内 fired/skipped 累计、运行中后台任务数与最长已运行年龄、
  存活的团队运行数与运行中的代理数。每个探针只读取已有计数器（至多两次依次获取的
  短锁——cron 依次取两把 Mutex、团队分两趟读锁读取而非一次原子快照，后台任务为一趟
  读锁；wake 为无锁原子量），不新增存储；句柄未接线时报零，因此该块始终存在；
  它与 `sessionsList` 同属本地 IPC 信任类别——仅聚合计数器，不含任务提示词或任务结果。
- 会话注册表保留期（`session_retention_days`，默认 7 天；`session_prune_interval_hours`，默认 6 小时；`session_archive_max_days`，默认 30 天）：守护进程启动时执行一次、之后按周期执行，把长期不活跃的行连同其全部文件（快照、转录、记忆、基线、工具结果目录）移入 `sessions/archive/` 并从 `registry.json` 中移除；归档代（generation）进入归档时会刷新 mtime，同一次保留期内按 `session_archive_max_days` 从进入归档的时间起裁剪（每次最多 64 代，跳过符号链接，永不触碰活跃会话）；归档会话不会被恢复，`initialize` 对归档 id 返回 `archived: true` 并跳过转录回退，避免借用同一工作目录的其它转录；本进程内存中的会话（空闲、已连接、正在执行）永不归档。计数同时出现在 `kervan sessions` 输出中，归档动作因此可见而非静默。
- 转录压缩持久化与尺寸上限（#1171）：任何成功压缩历史（预查询压缩、`/compact`、循环中压缩、上下文溢出/应急压缩、会话记忆压缩、反应式压缩）都会重写 `<id>.jsonl`（压缩边界以 `SystemEvent` 标记保存，恢复时可还原），并在快照存在时同步更新 `<id>.json`，避免重启或转录回退复活已压缩历史；两者各自用临时文件 + rename 原子写入，但属于两个独立的持久化锁临界区（先转录后快照）。改写前会从旧转录按 uuid/tool_use_id 恢复内存 micro-compact 清理掉的助手文本与工具结果（工具结果同时从 `ToolResult` 条目和 `UserMessage` 条目的 `tool_result` 块恢复，首次改写后的用户工具结果消息以 `UserMessage` 保存），避免把占位符固化进转录。同一保留期巡检还会把超过 `session_transcript_max_bytes`（默认 16 MiB，限幅 1 MiB..=1 GiB，`0` 回退默认，仅全局/`config.set`）的活跃转录与快照裁剪为有界尾部：先按工具调用配对保留整组工具消息并清理孤立 `tool_result`，保留窗口不过半上限，被省略/截断内容写入明确的 `CompactBoundary` 标记；对所有待改写候选登记会话级保留（空闲活跃候选另占用提交槽），保留期间恢复/新建、切换与最后客户端清理会等待保留释放，非候选会话继续接收消息，执行中的候选会话推迟到下一轮；保留由移入阻塞改写闭包的 RAII 守卫释放，取消或 panic 也会在改写结束后清理；有效快照与转录按新旧取源（较新的转录优先，损坏快照从转录重建或删除），较新的已压缩快照会补写崩溃遗留的过期超限转录，目标条目与现有转录相同则不重写，只有序列化内容实际变化的单条消息才计入截断数；每次带状态根的巡检（含无操作与被其他守护进程跳过）都会输出包含 `prune pass complete` 的 `lifecycle` 日志行，记录归档/压缩/归档删除的数量与字节数（无状态根时记录 `prune pass skipped: no state root`），使“未运行”与“无可清理”可区分。尺寸上限只改磁盘工件：仍驻留内存的空闲会话在下一次回合持久化时可能重新增大快照，直到下一轮巡检或压缩。
- 全局配置损坏时的失败关闭与配置写入一致性（#1182）：已存在但损坏/不可读的全局配置不再静默回退到信任关闭的默认值——不可变加载器记录错误并回退到信任开启的新鲜默认，读-改-写路径直接报错且不覆写原文件，缺文件时全新安装行为不变；上下文持久化改在同一配置锁内完成加载-修改-保存，不再丢失并发更新；`config.set` 键名在准入与应用两侧统一规范化（大小写不敏感），混合大小写键真实生效而非静默空操作。
- 路径拒绝的规范化与沙箱挂载收窄（#1181）：拒绝判定同时作用于符号链接解析后的规范目标，授权前缀内的符号链接指向 `.env`/`.git`/`.ssh` 或状态根文件时仍被拒绝（不存在的尾部按最近存在的祖先解析）；凭证文件匹配覆盖 `.envrc`、备份后缀（`.bak` 等）与 Windows 式尾随点/空格；沙箱不再整根读写挂载状态根，仅只读挂载 `skills/` 子目录且不挂载宿主 `/tmp`；带凭据的代理 URL（完整 URL 与用户信息密码）进入线路擦除秘密集，共享凭据模式新增 URL userinfo 形态。
- 流摄入上限与丢弃工具调用显性化（#1183）：文本/思考/工具输入缓冲每块上限 1 MiB、每回合总计 16 MiB、同时打开的块至多 64，溢出为致命的 `stream_too_large` 错误而非静默截断；畸形/幻影工具调用以及无任何声明输入的空缓冲调用以致命的 `dropped_tool_call` 错误显性失败（可见错误事件），不再以伪造的 `{}` 执行或静默完成；但启动块明确声明 `input: {}` 的无参调用（OpenAI 适配器 `arguments: ""` 形态）仍按提供方输入执行；块发送进入中止/超时选择，停滞消费者不再楔住回合，终止 `Result{Aborted}` 由主循环 await 发送。
- 资源宽限强制执行与预算重置修复（#1198）：宽限响应中的工具调用不再执行，宽限文本直接交付；宽限/硬停止按回合数而非尝试次数判定，宽限调用上的 429 重试不再消耗宽限；预算每日计数器在同日号跨月（如 1 月 15 日 → 2 月 15 日）时也会重置；预算测试改用注入的临时路径接缝，不再触碰真实状态文件；反应式压缩使用新鲜的规则快照（只切片最近 10 条消息），不再克隆全部历史。
- 守护进程运行期的全部生命周期与告警日志统一通过 `log_lifecycle!` 经由 `tracing` 输出 ISO-8601 时间戳及 `kind="lifecycle"`、`session_id`、`client_id`、`run_id`、`cwd` 等结构化字段（支持文本与 `KERVAN_LOG_FORMAT=json`）；面向操作者的 CLI 命令错误/帮助路径（`main.rs` 预启动校验退出及 CLI 子命令模块）保留 `eprintln!`，`kervan-core/tests/daemon_logging_guard_test.rs` 负责守卫该边界及时间戳/重连关联格式。
- 工具别名注册与冲突告警（#1168）：`ToolMap` 以大小写不敏感方式索引工具名与别名；解析到注册工具本身的别名（自身名称的大小写变体或重复的自身别名）视为冗余并静默跳过，只有不同工具争用同一别名时才在每次 `ToolMap` 构建中按别名记录一条 `WARN` 级 `WARNING: Tool alias collision`。内置工具上自身名称大小写变体的别名已移除（小写拼写已由大小写不敏感的主名称覆盖），语义别名仍然保留，例如 `Skill` → `LoadSkill`、`Evolve` → `self_improve`、`mailbox` → `MailboxTool`。
- 发生 panic 时，`logging.rs` 会在状态根目录的 `crash/` 下写入 JSON 崩溃记录（`version`、`pid`、`timestamp`、`message`、`role` 在前、`backtrace` 在后，确保超大回溯截断时仍可保留摘要），状态根在安装钩子时经 `brand_home::home_opt()` 固定解析；生产写入 `role: "bin"`，注入的测试钩子写入 `crash/test/` 下的 `role: "test"` 工件，浅层扫描不会递归进入该目录，因此测试 panic 不会被当作操作者崩溃；消息与回溯先经凭证脱敏，文件仅操作者可读。
- 下一次守护进程启动时 `engine/crash_report.rs`（#807、#817–#823）读取该目录：启动时 `scan()` 让 `start_background_tasks` 在日志里播报最新一条未播报过的崩溃（一行 `WARN`，只含首行消息），把本次播报过的文件名写入 `<crash 目录>/.reported.json`（临时文件 + rename，写入失败时会记录警告而非静默重复播报），并将超出最新 32 条的已播报崩溃归档至 `crash/archive.jsonl`（未播报的崩溃文件永不删除）；当前测试工件位于 `crash/test/`，浅扫描不会读取其正文；旧版留在 `crash/` 根、正文带 `role: "test"` 的工件仍会被跳过，而没有 `role` 的旧工件仍然可见；`health` 与 `kervan status` 在请求时按需重扫 `crash/`，因此长运行期间同状态根的一次性进程崩溃无需重启即可见。四条规则：**只认自己的文件名**（严格匹配 `YYYYMMDDTHHMMSS.mmmZ-<pid>.json`）、**内存有界且不递归**（单次 `read_dir` 最多访问 4096 项，超限时在 payload 设 `scan_truncated: true`；`symlink_metadata` 跳过符号链接；标记最多保留 64 个名字；正文最多读 256 KiB 且支持截断前缀恢复）、**非破坏性轮转**（仅归档名字仍在标记中且超出保留上限的旧文件；未播报的文件即使更早也不删除，因标记上限 64 而被移出的名字同样保留，因为无法与未播报文件区分）、**小而脱敏**（先剥离 Unicode `Cf` 双向/零宽格式控制符再经 `WireScrubber` 脱敏、压成单行并截断至 240 字符含省略号）。目录缺失、为空或不可读即为静默，`last_crash` 会显式返回 `null`。
- 压缩摘要失败闭锁（#1184）：所有摘要流路径（预查询、反应式、溢出、会话记忆）共用收集器，中止、流错误、`Error` 事件、未收到 `MessageStop` 的 EOF 与空摘要一律失败且不改动历史与持久化转录，不再把部分/占位摘要提交为唯一记录；摘要调用带墙钟超时；溢出压缩中止时按原顺序恢复被弹出的用户与助手消息且不重试；单个超大工具交换的载荷可被截断为带字节计数的标记，使转录尺寸上限可达且不再每轮重复处理。

## 内部机制：引擎工作原理

本节描述 Kervan 的五个核心机制：**记忆**、**上下文**、**进化**、**系统提示词**和**模型退回**。全部在 Rust 核心引擎（`kervan-core/src/engine/`）中实现。

---

### 1. 🧠 记忆机制

Kervan 有两个互补的记忆层：**长期记忆**（跨会话的事实/偏好）和**会话记忆**（对话内的滚动摘要）。

#### 长期记忆 (`memory.jsonl`)

| 方面         | 细节                                                                            |
| ------------ | ------------------------------------------------------------------------------- |
| **作用域**   | 两级：全局（`~/.kervan/memory.jsonl`）和项目级（`<项目>/.kervan/memory.jsonl`） |
| **分类**     | `fact`（用户告知的事实）、`preference`（用户偏好）、`decision`（决策记录）      |
| **存储**     | 追加写入 JSONL，每行一个 JSON 对象，文件权限收紧为仅属主（0600）                |
| **注入方式** | 守护进程启动时加载 → `build_prompt_fragment()` → 追加到系统提示词               |
| **召回**     | `MemorySearch` 工具 — 对记忆库的只读关键词搜索，命中不会改变召回状态            |
| **管理命令** | `/memory add`、`/memory list`、`/memory delete`、`/memory clear`                |

守护进程启动时，`MemoryStore::load()` 读取全局 `~/.kervan/memory.jsonl`，`build_prompt_fragment()` 生成格式化文本块，成为每次对话（per query）都重新渲染并注入的 `append_system_prompt` 的一部分 —— 因此会话中途的 `MemoryTool` 保存无需重启即可生效。

**有界的提示词片段：** 片段不再全量倾倒记忆库 —— 条目按衰减后的重要度排序（`importance × decay_rate^天数`），在字符预算（`memory.prompt_char_budget`，默认 6000）内渲染；表头带有用量仪表（`[3/21 memories · 480/6000 chars]`），装不下的条目通过尾注指向 `MemorySearch` 工具。加载时会丢弃内容完全重复的条目。

**共享的常驻存储：** `MemoryTool` 与 `UnifiedSearch` 的本地召回加权写入守护进程的常驻 `MemoryStore` 实例，`MemorySearchTool` 只读取 —— 保存前经过内容校验（`validate_memory_content`，凭据/注入文本无法进入记忆库）、去重（完全相同的重复保存是幂等的），并且无需重启即可反映到提示词片段中。守护进程运行期间手工编辑 `memory.jsonl` 需重启才能生效。

**实时召回：** `MemorySearch` 让模型可以用关键词检索所有未进入常驻片段（或不值得常驻）的记忆；命中按关键词覆盖率 + 重要度评分。搜索是纯读取操作，不会更新 `recall_count`、`last_recalled_at` 或重要度（#1194）—— 因此并行搜索与调用顺序无关；召回状态的写入只发生在显式写入路径（如 `UnifiedSearch` 的本地记忆召回加权）；该写入会重写 `memory.jsonl`，因此 `UnifiedSearch` 声明为非只读、非并发安全（#1222 review）。

**归档写入与衰减幂等（#1189）：** `memory_archive.jsonl` 读取时除“文件不存在”外，任何读错误或格式错误行都会显式报错并使归档进入降级状态，后续重写一律拒绝，绝不把空/部分快照写回磁盘；归档的新增、恢复、删除、清空和清理均先写盘再改内存，写失败会返回错误并回滚到写前状态。手动归档（`archive_by_id`）先写入归档再移出活跃记忆，任一侧写失败都会双向回滚；事故条目写入（`upsert_incident`）与从归档恢复同样在写失败时回滚，不再假报成功。重写使用带进程号、时间戳与计数的唯一临时文件（原子 rename，失败即清理临时文件），并发写入不会互相覆盖。维护衰减会把衰减后的重要度与 recency 锚点一同持久化，因此连续两次衰减等于一次（未回忆过的条目亦如此），提示词排序也不会对已衰减的值重复衰减；`days_since_anchor` 返回分数天（已过秒数 / 86400），因此小于一天的维护间隔（如 7 小时）在维护与排序中都按 `decay_rate^(已过小时/24)` 连续衰减，不再跳过 24 小时内的每次运行（#1246）；若没有条目需要归档，`archive_low_importance` 会撤销内存中的衰减。活跃与归档两文件之间的移动（`archive_low_importance`、`archive_by_id`、干净状态下的 `restore_from_archive`）先写双边前状态的写前日志（#1245）：任一侧写失败都按完整前快照双向回滚（已持久化的保留淘汰也会恢复）；回滚再失败时日志留盘标记待恢复，错误信息指名其路径，下次加载任一存储时先重放；日志本身写失败则在任何文件移动前中止。降级存储上的恢复仍走旧的追加加补偿撤销路径。

**写入规范（MemoryTool）：** `content`（一条陈述句）、`category`，以及可选的 `importance`（0.0–1.0，默认 0.5）—— 重要度决定条目在片段中的排序，并减缓其衰减。

#### 会话记忆 (`session_memory.rs`)

每个会话的滚动摘要，在会话生命周期内持续精炼 —— 就像不断完善的会议纪要。

| 方面         | 细节                                                                           |
| ------------ | ------------------------------------------------------------------------------ |
| **存储位置** | `~/.kervan/sessions/{session_id}.memory.md`                                    |
| **首次更新** | **6 条消息**时触发（如果摘要是空的）                                           |
| **刷新间隔** | 每隔 **10 条消息**更新一次                                                     |
| **停滞保护** | 历史长度缩短时（压缩后）重新锚定间隔基线 —— 否则摘要会在会话剩余时间内永久停更 |
| **触发位置** | 工具调用轮次之后，以及纯文本的最终轮次                                         |
| **线程安全** | `std::sync::Mutex` — 可通过 `Arc<SessionMemory>` 安全共享                      |
| **持久化**   | 每次 `update()` 调用都立即写入磁盘                                             |

**时效标注：** 当摘要落后当前历史超过 **10 条消息**时，动态提醒会附加一条
`# Summary Freshness` 注记（"摘要上次更新于 N 条消息之前，之后的工作可能未收录"），
让模型把它当作快照而非当前事实。会话刚恢复时更新时间未知，此时不显示注记
（宁缺毋滥）。

**用途：**

1. **免费压缩** — `session_memory_compact()` 用已有摘要替换旧消息，无需 API 调用（通过共用的 token 感知切分最多保留最近 10 条，要求估算 token 确实下降，并与 API 压缩路径共用 tool_use/tool_result 配对保护：保留窗口不会切在助手的 tool_use 消息与其 tool_result 轮次之间，#638）
2. **动态提醒** — 注入到用户消息的 `<system-reminder>` 中，与 git 状态并列；仅在**用户轮次开始时注入一次**，任务执行中的工具结果轮次不会重复注入
3. **会话恢复** — 按**表面（surface）隔离**：会话只恢复自己的转录（`{cwd_hash}-{surface}` 精确匹配优先，其次同表面的最新记录），绝不继承其他表面的历史；从快照恢复时，仅当会话自身的 `.memory.md` 为空才种入摘要，避免陈旧快照覆盖较新的文件

**摘要新鲜度：** 摘要器的输入保留对话的**最近 ~40K 字符**（因此摘要追踪当前工作，而不是冻结在会话开始的几分钟），并且其中每个工具结果块都被裁剪为 400 字符的逐字头部（`[...N chars elided]`）—— 过去原始工具 JSON 会把真正的对话挤出 40K 窗口。摘要本身遵循固定的章节布局（**任务概览 / 当前状态 / 关键发现 / 下一步 / 需保留的上下文**），并附带"逐字复制字面量"规则，确保精确的标识符、路径和错误信息在压缩后依然保留。

---

### 2. 📐 上下文机制

Kervan 以 200K token 上下文窗口为目标，采用多层压缩策略和校准后的 token 计数。

#### Token 计数 (`token_counter.rs`)

| 方面             | 细节                                                               |
| ---------------- | ------------------------------------------------------------------ |
| **上下文窗口**   | 200,000 tokens（默认）                                             |
| **自动压缩阈值** | 70% = **140,000 tokens**                                           |
| **分词器**       | `cl100k_base`（GPT-4 分词器，对 Claude 约多算 5-10%）              |
| **计数策略**     | 从 API 响应的 `usage.input_tokens` 校准 → 锚定基线 + tiktoken 增量 |
| **基线持久化**   | `~/.kervan/sessions/{id}.baseline.json` — 重启后恢复校准值         |

**预算等级（200K 窗口）：**

| 等级         | 阈值         | 行为                        |
| ------------ | ------------ | --------------------------- |
| **Normal**   | < 140K       | 正常运行                    |
| **Compact**  | ≥ 140K (70%) | 触发预防性压缩              |
| **Warning**  | ≥ 147K       | 记录警告日志                |
| **Blocking** | ≥ 164K       | 必须在下一次 API 调用前压缩 |

#### 5 级压缩层次

从代价最低到最高依次尝试。每一级共用同一套切分边界策略
（`token_aware_compact_split` → `adjust_compact_split`）：保留有限的最近消息窗口；
当历史超出预算时，把保留窗口限制在估算 token 总量的一半以内，使少量超大消息也能被摘要。
API 驱动的压缩路径（`compact_messages` 与 `QueryEngine::compact`）只有在估算 token 数
严格下降时才会提交；否则历史保持不变并返回 `compact_no_progress`。
`session_memory_compact` 使用相同的 token 下降门槛，但以布尔值报告未生效；
内联的上下文溢出路径（`context_overflow_compact`）在无进展时保持历史不变并记录日志，
同时循环继续重试。

```
┌─────────────────────────────────────────────────────────────────┐
│ 第 1 级: micro_compact  (免费，每轮执行)                         │
│   • 清除 > 8192 字符的 tool_result、助手 Text 及过大的          │
│     tool_use 输入（配置项: micro_compact_min_chars /            │
│     _min_age_secs）                                             │
│   • min_age_secs 默认为 0；最近 4 条消息窗口充当轮次保护         │
│     （显式配置时该阈值仍然生效）                                 │
│   • 跳过最近 4 条消息（当前轮次）；Skill 负载豁免（#324）        │
│   • 实际清理时记录清理数量与释放字符数                           │
├─────────────────────────────────────────────────────────────────┤
│ 第 2 级: session_memory_compact  (免费，无需 API)                │
│   • 使用已有的 SessionMemory 滚动摘要                           │
│   • 共用 token 感知切分（最多保留最近 10 条），前置             │
│     CompactBoundary，要求估算 token 确实下降                    │
│   • 预算状态为 Compact/Blocking 时触发                          │
├─────────────────────────────────────────────────────────────────┤
│ 第 3 级: compact_messages  (1 次 API 调用，缓存安全)             │
│   • 保留最近 8-30 条消息（自适应，初始 10；由压缩后 token 比例  │
│     调整），并受 token 感知切分上限约束，通过 API 摘要旧消息     │
│   • 缓存安全分叉: 复用系统提示词 + 旧消息作为 API 消息           │
│     → 在提供商侧复用缓存前缀                                    │
│   • 摘要输入截断到 60,000 字符（约 15K tokens）                  │
│   • 成功必须使估算 token 下降，否则返回 compact_no_progress     │
│     且不改动历史                                                │
│   • 熔断器: 连续失败 3 次后跳过                                  │
├─────────────────────────────────────────────────────────────────┤
│ 第 4 级: reactive_compact  (免费，最后手段)                      │
│   • 从最旧轮次开始按累计 token 大小丢弃，直到达到目标减少量      │
│     （默认目标为总量的 20%；显式目标原样生效）；单个超大最旧轮次 │
│     可被单独丢弃                                                │
│   • 保护: 最多丢弃一半轮次、保留最新 2 轮；≤ 4 条消息或 ≤ 2 轮  │
│     时不丢弃                                                    │
├─────────────────────────────────────────────────────────────────┤
│ 第 5 级: inline compact  (上下文溢出错误时触发)                   │
│   • API 返回 "model_context_window_exceeded" 时触发             │
│   • 共用 token 感知切分与配对保护，通过内联 API 调用摘要旧消息  │
│   • 用压缩后的上下文重试查询                                     │
└─────────────────────────────────────────────────────────────────┘
```

当 token 预算进入 `Blocking` 时，循环依次尝试 session-memory 压缩、API 压缩和
reactive 兜底；若都无法降低估算 token，则以操作者可见的 `compact_no_progress`
错误和 Error 终态结果终止，而不是继续发送超预算请求。Pre-query TailTrim 使用相同的
`adjust_compact_split` 边界，保证保留窗口不会以孤立的 `tool_result` 开头。

#### 会话恢复流程 —— 摘要优先三层策略

```
1. find_latest_session_for_cwd(cwd, session_id)
     → 对 cwd 做 FNV-1a 哈希 → 扫描 ~/.kervan/sessions/ 匹配的 .jsonl，
       仅限调用者自己的表面（先精确 id，其次同表面最新）
2. TranscriptWriter::load(session_id) → 读取所有条目
3. SessionMemory::load(session_id) → 检查 .memory.md 是否有预写摘要
4. 三层加载策略（10 分钟 → < 5 秒）:
   Tier 1（最佳）: 有摘要 → 只加载摘要 + 最近 200 条 entries
   Tier 2（小会话）: entries ≤ 400，无摘要 → 安全 rebuild 全部
   Tier 3（兜底）: 大会话无摘要 → 只取最后 200 条 + 警告消息
5. engine.set_messages(messages)
6. engine.load_token_baseline(session_id)   // 恢复校准计数
7. engine.seed_session_memory(&old_summary) // 继承摘要到新 session
```

**后台摘要生成**确保 Tier 1 始终可用：

- 首次在 6 条消息后更新，之后每 10 条消息更新一次（`tokio::spawn`，非阻塞）
- Session 关闭时 heuristic 兜底（如果后台更新从未触发）
- Pre-query compact 安全策略：>500 条消息 → `session_memory_compact`（免费）或对齐后的 tail-trim（无 API 调用；使用共用切分边界，保证保留窗口不以孤立 `tool_result` 开头）

---

### 3. 🔄 进化机制

实验性自我进化引擎记录交互数据，并可创建或改进可复用的技能候选。

#### 文件布局

```
~/.kervan/evolution/
├── trajectories.jsonl          # 每次交互记录（追加写入）
├── session_summaries.jsonl     # 每次会话关闭的结构化摘要
├── skill_stats.json            # 每个技能的使用追踪
├── pending_review.json         # 跨会话审查 → 下次会话的提示词
├── pending_eval.json           # 自我评估提醒（一次性消费）
└── candidates/
    └── {skill-name}.json       # 自动提取的技能候选
```

#### 关键阈值

| 常量                       | 值           | 用途                                          |
| -------------------------- | ------------ | --------------------------------------------- |
| `SKILL_CREATION_THRESHOLD` | 3 次工具调用 | 自动提取技能候选的最低复杂度                  |
| `SELF_EVAL_INTERVAL`       | 15 个任务    | 触发自我评估提醒                              |
| 审查触发条件               | ≥ 2 轮       | 只有 ≥ 2 轮的会话才生成 `pending_review.json` |
| 候选名称最大长度           | 60 字符      | 从用户提示词 slug 化                          |
| 话题截断                   | 200 字符     | 会话摘要中每个话题                            |

`/rate <good|bad|neutral>`（`evolution.rateTrajectory`，#1052）把评分盖在**调用方会话**最近的轨迹上——显式 `session_id` 参数优先，否则守护进程按连接会话确定范围——并返回被评轨迹的 id 与时间戳，使每个界面都能指出评了什么。范围未命中（该会话尚未完成任何内容）、商店为空或商店读写失败都是类型化 RPC 错误，绝不是成功回复：操作者的反馈不会被静默丢弃，也不会被贴到另一个界面的轮次上。回复还会指出该被评轨迹产生的待定候选（候选在提取时记录 `source_trajectory_id`）及待定数量。`/evolution candidates [--limit N]`（`evolution.candidates`，#1053）按最新优先列出待定候选，每项都关联其源轨迹的评分——候选商店的操作员界面（上限 200，最旧的被清扫）；网关通过规范的 `/evolution` 命令暴露同一列表。技能评分（`evaluate_skill`）不含用户评分因子：轨迹不记录逐技能的归属可供计算，因此从未被赋值的 `avg_rating` 字段已被移除（#1053）——评分的真正消费者是训练导出（chosen/rejected）。降级注意（#1071）：旧于 #1053 的二进制读取新版守护进程写出的 `skill_stats.json`（无 `avg_rating` 字段）时解析失败，技能统计会被重置为空——不要降级越过守护进程写出的统计文件，应升级守护进程。

#### 进化生命周期

**交互期间** (`record_trajectory`)：

```
每次用户交互
    ├── 追加轨迹到 trajectories.jsonl
    ├── 递增 task_count
    ├── 如果 tool_count ≥ 3 且结果 = Completed:
    │     → 自动提取 SkillCandidate → 保存到 candidates/{name}.json
    └── 每 15 个任务 → 写入 pending_eval.json（一次性提醒）
```

**会话关闭** (`on_session_close`) — 纯 Rust，无 LLM 调用：

```
最后一个客户端断开
    ├── 从消息历史提取:
    │     用户话题、工具使用频率、错误、已加载技能
    ├── 写入 session_summaries.jsonl
    └── 如果 turn_count ≥ 2:
          写入 pending_review.json（给下次会话的提示词）
```

**系统提示词注入** (`build_prompt_fragment`)：

```
新会话开始
    ├── 检查上次会话的 pending_review.json
    │     → 生成 "Last Session Review" 及自我改进建议
    ├── 检查 pending_eval.json
    │     → 生成 "Self-Evaluation Nudge"
    ├── 列出待处理的技能候选
    └── 全部注入到 append_system_prompt → 系统提示词第 5 层
```

**技能提升** (`promote_skill`)：

```
候选被批准 → 从 candidates/ 移到 ~/.kervan/skills/{name}.md
              删除候选文件
              技能在所有后续会话中加载
```

**训练数据导出** (`export_training_data`)：

```
读取所有轨迹 → 创建偏好对
    每对: { prompt, response, rating: chosen/rejected/neutral }
    输出: ~/.kervan/evolution/training_export.jsonl
    适用于 DPO/RLHF 微调
```

---

### 4. 📋 系统提示词构建

系统提示词由 5 个有序层组装。顺序对 API 提示词缓存至关重要 —— 稳定的层排在前面：

```
┌──────────────────────────────────────────────────────────┐
│ 第 1 层: 核心系统提示词                                    │
│   • 默认: "You are a helpful AI coding assistant."       │
│   • 可覆盖: config 中的 custom_system_prompt              │
│   • 包含: "显示完整内容"指令                               │
│   • 缓存: cache_control = ephemeral                      │
├──────────────────────────────────────────────────────────┤
│ 第 2 层: 工作目录                                         │
│   • 当前 cwd 路径                                        │
│   • 指示 Agent 输出完整文件内容                            │
├──────────────────────────────────────────────────────────┤
│ 第 3 层: 项目指令                                         │
│   • 来自 KERVAN.md（项目根目录或 .kervan/）              │
│   • 加载一次，跨轮次缓存                                   │
│   • 同时加载 .kervan/rules/*.md（按路径过滤）             │
├──────────────────────────────────────────────────────────┤
│ 第 4 层: 追加系统提示词                                    │
│   • 技能（个人级 ~/.kervan/skills/ + 项目级）             │
│   • 长期记忆（事实、偏好、决策）                            │
│   • 进化提示词（待处理审查、技能候选）                       │
├──────────────────────────────────────────────────────────┤
│ 动态 <system-reminder>（在最后一条用户消息中）              │
│   • 不在系统提示词内 — 保持缓存稳定性                      │
│   • Git 状态（分支、修改文件）                              │
│   • 会话记忆（滚动摘要）                                   │
└──────────────────────────────────────────────────────────┘
```

**为什么这样拆分？** 静态层（1-4）标记了 `cache_control: ephemeral`，API 提供商可以缓存前缀。只有动态的 `<system-reminder>` 每轮变化 —— 它被注入到用户消息而非系统提示词中，因此系统提示词缓存保持有效。例外：项目说明文件（`AGENTS.md`/`KERVAN.md` 等）每轮按 `(大小, 修改时间)` 签名做变更检测（#1143），变化时才重新读取 —— 这会让静态前缀失效一次，供应商缓存重读一次，但这正是该功能的目的：会话中途的编辑从下一轮起生效。规则与 git 状态不走此路径，仍保持构造时/手动刷新的语义。

**技能和记忆的加载流程：**

1. 守护进程启动时: `load_skills_for_prompt(cwd)` → 发现所有技能 `.md` 文件
2. 守护进程启动时: `MemoryStore::load()` → 读取全局 `~/.kervan/memory.jsonl`（项目级存储 API 存在，但目前不加载进提示词）
3. 通过 `build_append_prompt()` 合并 → 成为第 4 层
4. 进化引擎的 `build_prompt_fragment()` 添加待处理审查和技能候选
5. 所有这些在启动时计算一次，跨轮次复用

**团队子代理的精简提示词（#141）：** 团队子代理是叶子执行器（不能委派），默认（`teams.lean_subagent_context: true`）不再逐字继承主代理的完整追加提示词，而是改用精简变体：仅技能名列表（`load_skills_for_prompt_lean`，每技能一行 `- 名称 (来源)`，完整说明随时可用 Skill 工具加载），省去完整技能注册表与 ~6.4k 字符的团队编排指引块。设为 `false` 恢复完整继承。选择逻辑在 `executor.rs::select_subagent_append_prompt`，守护进程启动时读取，修改需重启。

---

### 5. 🔁 模型退回机制

当主要模型不可用或被限流时，Kervan 自动退回到可配置的模型链中的下一个模型。

#### 退回链

```
使用主要模型发请求
    │
    ▼
┌─ 被限流 (429)? ─────── Yes ──→ retry_count < max_retries?
│                                   │              │
│                                  Yes             No
│                                   │              │
│                                   ▼              ▼
│                              指数退避重试     链中有下一个模型?
│                                               │           │
│                                              Yes          No
│                                               │           │
│                                               ▼           ▼
│                                          退回到         已耗尽
│                                          下一个模型     (全部试过)
│                                          (重置计数器)
│
├─ 服务器错误 (5xx)? ──── Yes ──→ server_error_count < 3?
│                                   │              │
│                                  Yes             No
│                                   │              │
│                                   ▼              ▼
│                              退避重试         走退回链
│                              (1s, 2s, 4s)    (同上)
│
├─ 上下文溢出? ──────────── Yes ──→ 先尝试压缩
│                                   │
│                                   ▼
│                              compact_messages() 或 reactive_compact()
│                                   │
│                              用压缩后的上下文重试
│
└─ 成功 ◀──────────────── 返回响应
```

一次成功响应会清空针对当前模型的重试计数器，因此上述限制统计的是*连续*失败：
分散在长查询中的三次 5xx（每次之后都恢复了正常）不会触发降级/耗尽分支。
已发生的模型降级在整个查询期间保持不变（不会回弹到刚刚还在报错的主模型）。

#### 配置

```json
{
  "model": "claude-sonnet-4-20250514",
  "fallback_models": ["claude-3-5-haiku-20241022"],
  "max_retries_per_model": 2
}
```

| 参数                    | 默认值                     | 说明                     |
| ----------------------- | -------------------------- | ------------------------ |
| `model`                 | `claude-sonnet-4-20250514` | 主要模型（每次优先尝试） |
| `fallback_models`       | `[]`                       | 有序的退回模型列表       |
| `max_retries_per_model` | `2`                        | 每个模型退回前的重试次数 |
| 服务器错误最大重试      | `3`                        | 5xx 错误的内置限制       |

#### 错误恢复策略

| 错误类型                   | 策略     | 参数                          |
| -------------------------- | -------- | ----------------------------- |
| IPC 断连                   | 重启进程 | 完整守护进程重启              |
| 状态同步失败               | 全量同步 | 从头重新同步                  |
| API 限流 (429)             | 退避重试 | 3 次尝试，初始延迟 1s         |
| API 服务器错误 (5xx)       | 退避重试 | 3 次尝试，指数退避 (1s→2s→4s) |
| API 认证错误               | 致命     | 无法自动恢复                  |
| API 请求错误（上下文溢出） | 自动压缩 | 压缩 → 重试                   |
| 工具超时                   | 致命     | 报告给用户                    |

**关键行为：**

- 退回控制器对每个新查询**重置**到主要模型（跨轮次无状态）
- **指数退避**防止持续冲击限流端点
- **熔断器**：连续 3 次压缩失败后，禁用自动压缩以避免浪费 API 调用
- 每次 API 调用 **5 分钟超时** — 超时时移除用户消息以保持历史记录干净

---

### 数据流总览

```
用户输入
    │
    ▼
main.rs (加载技能 + 记忆 + 进化 → append_system_prompt)
    │
    ▼
QueryEngine.submit_message_with_attachments()
    ├── Token 预算检查 → 需要时自动压缩
    │     ├── session_memory_compact()  (免费)
    │     └── compact_messages()        (1 次 API 调用，缓存安全)
    │
    └── tokio::spawn(run_query_loop)
          │
          ▼  每轮:
          ├── micro_compact()              (每轮，免费)
          ├── 预算状态检查                  → 可能触发压缩
          ├── build_system_prompt()        → 静态缓存前缀（5 层）
          ├── build_dynamic_reminder()     → 注入到最后一条用户消息
          ├── FallbackController           → 模型选择
          │     ├── 429 → 重试 / 退回
          │     ├── 5xx → 重试 / 退回
          │     └── 上下文溢出 → 压缩 + 重试
          ├── UnifiedClient.stream()       → Anthropic 或 OpenAI
          ├── 工具执行                      → 发出事件
          ├── SessionMemory.should_update() → 间隔到达时更新摘要
          └── TranscriptWriter.append()    → 持久化到 JSONL
                │
                ▼  会话关闭:
          EvolutionEngine.on_session_close()
                ├── 写入 session_summaries.jsonl
                ├── 写入 pending_review.json  (→ 下次会话)
                └── 适当时提取技能
```

**网关路由：** 当解析后的 base URL 主机为 `opencode.ai`（或其子域）时，`UnifiedClient` 会以查询的会话 ID 盖上 `x-opencode-session` 头，使网关能将对话固定到单个上游并保持其提示缓存预热。无对话的辅助调用（例如连接预热）复用客户端稳定的 UUID。该 ID 仅出现在请求头中，绝不序列化进请求体；其他提供商永远不会收到它。

**提供商方言（`api/protocol.rs` + 各提供商适配器）：** 共享协议类型位于 `api/protocol.rs`；`api/anthropic_client.rs` 原样发送，`api/openai_client.rs` 则转换为 OpenAI 兼容的线上格式，并按端点与模型门控方言细节：推理模型（o 系列、GPT-5）使用 `max_completion_tokens` 与 `developer` 角色，DeepSeek 模型在直连端点上回放 `reasoning_content`（即使为空也要出现），OpenRouter 回放纯文本 `reasoning`——端点检查优先于模型检查，因此经 OpenRouter 服务的 DeepSeek 模型使用 `reasoning`——OpenRouter 的 `reasoning_details` 条目（text/summary/encrypted + signature）原样保留在内部 thinking 块（`ContentBlock::Thinking.reasoning_details`，#1055）上，并在 OpenRouter 上原样回放以代替纯文本 `reasoning` 字段；Anthropic 适配器在发送前剥离该字段，其他端点仍保持纯文本回放。Anthropic 形状的 `thinking` 预算映射为 `reasoning.max_tokens`（OpenRouter）或按预算分档的 `reasoning_effort`（OpenAI 推理模型）。仅含工具调用的助手轮次为严格提供商携带单个空格的 `content`，工具结果失败以带内标记（`[Tool execution failed]`）呈现，因为 OpenAI 的 `tool` 角色没有 `is_error` 标志。流中顶层的提供商 `error` 块作为流错误浮现；当尚未流出任何内容时，摄取层将 5xx/429 流错误归类为可重试（#560 截断流路径），而不是直接终止查询。摄取层将已启动的块堆叠累积，并按索引再按类型路由，因为 OpenAI 兼容网关会在一轮内交错块类型（opencode-go 在工具调用块启动后发送加密的 `reasoning_details` 增量）：单个当前块槽位曾丢弃交错 thinking 块下方的工具调用，使该轮以 `tool_use` 结束却没有可执行的工具块（#1078）。仅含加密内容的 thinking 增量没有可读文本，因此只累积其细节以供回放，不发出空的 thinking 分片（Web 界面会将其渲染为 "Thinking... (0 tok)"），也不计入截断流重试的已发出输出。消息停止时仍未关闭的块按启动顺序补齐，而不是丢弃，因此省略块停止事件的网关不会以同样方式丢失工具调用。空文本增量不会将该轮标记为已发出输出，也不会发送空的助手分片；没有已启动工具块的 `input_json_delta` 会作为幻影块丢弃，而不是凭空生成工具调用（#1080）。每个 thinking 块最多保留 64 条 `reasoning_details`，并捕获 Anthropic 的 `signature_delta` 到 thinking 块（`ContentBlock::Thinking.signature`，#1055）——在 Anthropic 线上原样回放，在 OpenAI 适配器中剥离（其线上形态没有签名槽）；token 估算计入序列化后的 details 而非与之重复的 `thinking` 文本，避免可读推理被重复计算（#1075、#1080）。内部实现（#1055 第 2、3 片）中，适配器通过逐轮的 `OpenAiTurn` 构建器组装每个请求（方言标志每请求预计算一次），并将 SSE 分片先规范化为提供商原生事件、再在流边界发出 `ApiStreamEvent`；上述线上形态保持不变。（`protocol.rs` 本身不再进一步缩小（#1055 第 4 片，经决策放弃）：`ApiClientConfig`、`CreateMessageRequest` 与 `ApiStreamEvent` 仍是两个适配器共同服务的单一面向引擎的接口，因为摄取层对每个后端都消费同一种事件形态——按提供商拆分事件类型只会分叉摄取逻辑而无任何线上可见收益，且两个适配器已在内部各自拥有其线上方言。）

**SSE 边界与缓存计费（#1196）：** Anthropic SSE 解析器同时接受 LF（`\n\n`）与 CRLF（`\r\n\r\n`）帧分隔，并在字节流结束时冲刷缺少尾部分隔符的最后一条完整事件；数据行若截在 JSON 中途则丢弃而不报解析错误，`[DONE]` 与事件类型行仍被吞掉；完整的提供商错误对象在 EOF 会作为流错误浮现，不会静默结束回合。OpenAI SSE 解析器在 EOF 以相同方式冲刷缺少尾部分隔符的最后一条完整事件（#1253）：完整的最终块（用量、`finish_reason`、`[DONE]` 或提供商错误对象）按带分隔符的块同样翻译，截在 JSON 中途的数据行丢弃；裸 EOF 仍不作为终止信号，除非已见 `finish_reason`，因此截断的回答仍会提示摄取层重试（#560）。OpenAI 用量块中的 `prompt_tokens_details.cached_tokens`（或 `input_tokens_details` 写法——仓库内没有捕获的样本能确定网关采用哪种）作为 `cache_read_input_tokens` 进入 `message_delta` 用量，再由摄取层交给成本跟踪器；OpenAI 的 `prompt_tokens` 已包含缓存 token，因此发出的 `input_tokens` 只计未缓存部分；两个用量桶互不重叠，缓存 token 只按缓存读取费率计费一次，不会同时按输入费率重复计费。

**承诺守护：** 纯文本轮次若未执行任何操作，以前会直接完成查询，让用户困在“继续”上。现在当情形表明仍有待办工作时，循环每查询最多提醒一次——上一工具轮次失败、非问题提示的简短首轮回复（问题检测读取字符串与文本块两种用户轮次形态，并跳过 meta/工具延续消息），或工作区 todo 商店（`<cwd>/.kervan/todo.json`，与 `TodoWriteTool` 写入的同一商店；无 todo 来源的界面 fail-closed 到前两种触发）中仍有未完成项时的简短中途回复——系统提示词也携带对应的自检。两条精度边界避免启发式触发器把一次性提醒浪费在合法回复上（#1056、#1061）：首轮触发器对琐碎开场保持沉默（超短用户提示，或短提示被以问题回问——`hi` → “Hello! How can I help you today?” 一轮即完成），中途触发器只统计当前查询期间写入的 todo 商店中的未完成项（mtime 不早于查询开始），因此同一 cwd 中更早查询的残留永远不会触发它。注入的纠正按触发器区分：error 触发器断言失败的调用，启发式触发器使用更柔和的措辞并给出最终答案的退出路径。压缩摘要保留未完成承诺，使提醒上下文在压缩后存活。每次触发都被度量（#1058）：重试轮次的 `turns` 行携带 `nudge_trigger`（`error`/`first_turn`/`mid_task_pending`）、`nudge_text_chars`、`nudge_user_is_question` 与 `retry_had_tool_call`，查询终止时仍待定的触发会刷新到终止行并记 `retry_had_tool_call = false`——因此 `telemetryStats` 按触发器与重试工具调用数聚合，在 `kervan telemetry` 与 `/evolution stats` 中展示。`stats` 载荷始终携带 `turns_by_origin`/`tokens_by_origin`（全交互窗口为空映射而非缺失字段，#1106、#1119）以及 `promise_nudges_by_trigger`/`promise_nudge_retry_tool_calls`（无触发时为空映射/`0`，#1058、#1127）。

**Telegram 回合收尾（#1076）：** Telegram 网关为 `onSettled` 钩子设置了 30 秒上限（`settleHookTimeoutMs`），挂起的发送不会无限期占用回合槽位；超时后被放弃的钩子在新回合取代它时会在发送间隙协作退出；当回退（backstop）答案已送达时，队列捕获不再追加矛盾的 ❌ 提示（决策集中在 `turnErrorDecision.ts`，每个失败回合恰好一条终局通知）。

## 安装

### 前置条件

- Rust —— 版本由 [`rust-toolchain.toml`](https://github.com/ozgurulukir/kervan/blob/master/rust-toolchain.toml) 固定，rustup 会在第一次调用 `cargo` 时自动安装（CI 使用同一版本，本地与 CI 的门禁一致）— [rustup.rs](https://rustup.rs)
- Node.js (22.19+) — [nodejs.org](https://nodejs.org)
- LLM API Key（Anthropic、OpenRouter 或任意 OpenAI 兼容服务）

### Linux / macOS

```bash
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
```

### Windows（原生）

Windows 原生支持：守护进程以 `KervanDaemon` 服务运行，CLI 通过命名管道 IPC 连接，双方在固定的会合目录（`KERVAN_SOCKET_DIR`）上相遇，因此不需要 WSL2。

前置条件：Windows 10/11（或 Server 2016+）、PowerShell 5.1+（仅 `-Mode MachineService` 安装需要管理员权限；默认的每用户 ScheduledTask 无需提升）、Rust（版本见 [`rust-toolchain.toml`](../rust-toolchain.toml)）、Node.js 22.19+ 与 git。

```powershell
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
PowerShell -ExecutionPolicy Bypass -File .\install.ps1 -InstallService
```

`install.ps1` 会构建 Rust 核心（`kervan-core.exe`、`kervan-team.exe`）、安装 npm 工作区依赖、打包 `ts-ipc\dist\kervan.mjs`、把 TS 表面及其依赖树部署成**自包含目的地**（#930）、安装内置技能、在 `%USERPROFILE%\.kervan\bin\` 生成全局 `.cmd` 启动器（`kervan`、`kervan-telegram` 等）并安装 Rust `kervan-web.exe`（#1235 起 Web 运行时不再是 tsx 启动器）并加入用户 `PATH`，传入 `-InstallService` 时还会调用 `deploy\windows\install.ps1` 注册并启动 `KervanDaemon` 服务/计划任务（支持 `-Mode Auto|ScheduledTask|MachineService`、`-SkipBuild`、`-ForceDeps`、`-NoPath`、`-RunAs LocalSystem|CurrentUser`、`-NonInteractive`；交互桌面默认 `-Mode Auto` 注册**无需管理员权限**的每用户 `ScheduledTask`，与 CLI 共享 `%USERPROFILE%\.kervan` 及 Windows Credential Manager，#940；`MachineService` 适合无头/开机常驻）。工作区依赖在 `package-lock.json` 相比上次安装发生变化时会自动重装（其哈希记录于 `node_modules\.kervan-deps-stamp`），因此 `git pull` 后重跑同一条命令通常即是完整升级（daemon 从构建输出运行时的镜像锁注意事项见下文）；非管理员交互 shell 遇到运行中的服务锁住二进制时，会得到一次自提权重跑确认（`[Y/n]`，一次 UAC 提示），`-NonInteractive` 保持手动路径。已注册 `KervanDaemon` 服务时 `-Mode Auto` 保持 `MachineService`（自提权重跑升级同样如此，#943）；要改用每用户计划任务，先以管理员权限运行 `deploy\windows\uninstall.ps1` 移除服务。安装/更新结束时，若（尽力）探测到仍在运行的 kervan-web 网关会给出重启提示——运行中的网关只保留其启动时加载的模块，半升级的进程会一边从磁盘提供新 `public/*.js` 一边沿用旧 `src/` 模块的准入规则（#952）；探测不可靠时无条件打印提示（`install.sh` 与 `install.ps1` 行为一致）。

安装脚本会注册开机自启 + 崩溃自动重启的服务，并钉住 `KERVAN_SOCKET_DIR`，使服务与用户会话解析到同一个管道与发现元数据，随后打印管道名、配置位置与后续步骤。Rust CLI（`kervan mesh …`、`kervan-team`）现在直接尝试命名管道连接（命名管道无法 stat，不再因为缺少 socket 文件而短路）；因此运行中的 `KervanDaemon` 可被正确访问，而不会误报 “daemon 未运行”，连接失败时会报出 `\\.\pipe\kervan-kervan.sock`（#892）。TS 侧（交互式 CLI、各网关）的元数据扫描发现用零信号 `process.kill(pid, 0)` 探测注册存活：格式良好的探测只回答 `ESRCH`（进程已不存在）或 `EPERM`（存活但无权发信号）两种 —— `EPERM` 视为存活（非提升客户端探测 SYSTEM 服务进程正得此码），其余失败一律视为死亡（#915），因此服务的注册会被采纳，而不是触发一个注定失败的第二个守护进程。spawn 的引擎在打印 socket 行之前退出时，CLI 立即以捕获的 stderr 报错，而不再挂在 60 秒启动计时器的转轮上。本段及下文的播种/ACL 说明仅适用于**提升的 `-Mode MachineService -RunAs LocalSystem` 安装** —— 默认的 ScheduledTask 与 `-RunAs CurrentUser` 共享用户 profile，均无需播种。`LocalSystem` 账户下安装器还会把 `HOME` 钉到 `C:\ProgramData\kervan\home`、把 `KERVAN_HOME` 钉到其下的 `.kervan` 子目录 —— 服务拥有独立的状态根，用户 CLI 看不到它，因此首次使用前需要播种配置：

```powershell
# 1. 以你自己的身份、在仓库根目录配置 provider，写入 %USERPROFILE%\.kervan\config.json
node ts-ipc\dist\kervan.mjs init

# 2. 管理员（仅 MachineService -RunAs LocalSystem 需要；默认 ScheduledTask 与 -RunAs CurrentUser 直接共享用户配置）
$svcHome = 'C:\ProgramData\kervan\home\.kervan'
New-Item -ItemType Directory -Force $svcHome | Out-Null
Copy-Item "$env:USERPROFILE\.kervan\config.json" "$svcHome\config.json"
#    只收紧 config.json 本身的 ACL（勿对整个 .kervan 目录 /inheritance:r 以免锁死 workspace，#939）
icacls "$svcHome\config.json" /inheritance:r /grant:r 'SYSTEM:F' 'Administrators:F' | Out-Null

# 3. 守护进程只在启动时读取配置、不监听文件变更，所以要重启服务
Restart-Service KervanDaemon

# 4. 开一个新的普通终端即可（钉住的环境变量与 PATH 只对新 shell 生效；
#    新装的 LocalSystem 服务会把安装用户 SID 钉进管道 DACL —— #906；
#    未钉 SID 的旧安装则需要**管理员**终端）
kervan health
```

命名管道以 daemon token 的内核 DACL 创建：默认 `LocalSystem` 服务下只有 `SYSTEM` 与 `Administrators` token 能连接，标准（非提升）会话里的客户端会得到 `connect EPERM`（#906）。新装的服务会把安装用户的 SID 钉进管道 DACL（服务级环境变量 `KERVAN_PIPE_CLIENT_SID`，#906），因此操作员的普通终端能直连、其他本地账户仍被内核拒绝；未钉 SID 的安装请用提升终端，或用 `-RunAs CurrentUser` 服务普通会话。

`install.ps1` 现在会自动加固 `%ProgramData%\kervan` 根目录：属主为 `Administrators`，受保护的 DACL 授予 SYSTEM + Administrators 完全控制、`Users` 只读（`(OI)(CI)RX`，发现元数据仍可被用户会话扫描——#831 威胁的是写入而非读取）并关闭继承，且拒绝 reparse point（junction/符号链接）、外来属主的未加固根目录以及已信任根目录下的 junction 子目录，因此父根可信（#831）。#831 之前安装的根目录（属主 SYSTEM/Administrators、继承式 DACL）升级时会被**原位加固**，不删除任何数据。手动 `icacls $svcHome` 仍然重要，但只针对复制进去的 `config.json`（`Copy-Item` 不携带源 ACL）。

服务侧配置是一份快照：在 `%USERPROFILE%\.kervan\config.json` 里更换 provider 或轮换密钥后，需要重新执行上面的复制并 `Restart-Service KervanDaemon`，只改用户文件不会更新守护进程。

服务管理：`Get-Service / Start-Service / Stop-Service / Restart-Service KervanDaemon`；重跑 `install.ps1` 即升级路径——但镜像锁在安装器之前就生效：运行中的服务以内核镜像锁持有 `kervan-core.exe`，若 daemon 正从构建输出运行（`kervan-core\target\release\kervan-core.exe`，直接运行 `deploy\windows\install.ps1` 时的默认 `DaemonPath`——`-InstallService` 安装会把 exe 复制到 `%USERPROFILE%\.kervan\bin`），`cargo build --release` 的链接步骤同样会被锁挡住，先报 `error: failed to remove file ... (os error 5)`——先 `Stop-Service KervanDaemon`，重新构建，再重跑同一条 `install.ps1 -InstallService`（最后一步会重新启动服务）。安装器的复制步骤仍保持锁感知，覆盖服务从非构建位置运行（解压 asset 升级）的路径：管理员 shell 下先停止服务再复制、结束时恢复运行；非管理员交互 shell 会得到一次自提权重跑确认（`[Y/n]`，一次 UAC 提示——提升后的运行停下服务复制、结束后重启并做 `health` 往返验证，超时仅警告不失败），`-NonInteractive` 保持手动 `Stop-Service KervanDaemon` 路径，不会弹出 UAC，而不是复制中途崩掉。`.cmd` 启动器只指向自包含的目的地（#930）：TS 源码、依赖树与 bundle 都部署在 `%USERPROFILE%\.kervan` 中，克隆移动或删除后所有已安装命令照常工作——仓库只在构建与重新安装时才需要；卸载用 `uninstall.ps1`（默认保留数据，加 `-Purge` 一并删除）。所有参数（`-RunAs CurrentUser`、`-DaemonPath`、`-NonInteractive`）、服务账户取舍、日志与排错见 [`deploy/windows/README.md`](../deploy/windows/README.md) 与 [`USAGE.md`](USAGE.md#windows-native)。

> **CI 不覆盖服务安装**：平台 smoke 矩阵已有 `macos-latest` 与 `windows-latest`（Linux 由 `ubuntu-latest` 上的 `check` 与 `test` 任务覆盖）——Windows 任务会编译 `cfg(windows)` 的服务代码并运行 Windows IPC 与安装加固测试，但服务的实际安装与端到端验证仍是手动事项：`deploy\windows\verify-install.ps1`（管理员运行：构建 → 安装 → 用户会话往返 → 重启 → 幂等重装 → 最后**卸载**；数据保留）。只想探活一个已装好的服务则用 `node ts-ipc\dist\kervan.mjs health`。

**WSL2 备选方案** —— 在 WSL2 里按 Linux 方式安装：

```powershell
wsl --install        # 仅在尚未安装 WSL2 时需要
```

```bash
# 在 WSL2 的 shell 中
git clone https://github.com/ozgurulukir/kervan.git
cd kervan
./install.sh
```

该守护进程是独立的 Linux 进程、有独立状态根：二选一，不要用原生 Windows CLI 去连 WSL2 的守护进程，反之亦然。

### 使用

```bash
kervan init   # 交互式配置 LLM 提供商（向导）
kervan
```

环境变量方式（免配置文件）：

```bash
export ANTHROPIC_API_KEY=sk-ant-...
kervan
```

OpenAI 兼容模式：

```bash
export ANTHROPIC_API_KEY=your-key
export ANTHROPIC_BASE_URL=https://your-provider.com/v1
kervan
```

## 配置文件参考

详细的配置文件说明请参考英文版 [Configuration Reference](CONFIGURATION.md#configuration-reference) 部分。

配置键的分类（普通 / 特权 / 密钥）、各层级（全局文件、项目文件、环境变量、`config.set`）的写入权限以及期望的值类型统一定义在 `kervan-core/src/config_keys.rs` 的一张声明表中；`is_secret_config_key`、`is_privileged_config_key`、`is_allowed_config_key` 与 `PROJECT_OVERRIDABLE_KEYS` 均由该表派生。因此新增配置键只需一行，不再需要四处同步修改。若某键存在但不属于当前层级（例如仅全局可写的 `mcp_allow_project_scope`），`config.set` 会返回指明所属层级的精确错误，而不再笼统报为未知键。

简要概览：

| 文件             | 位置              | 说明                                                                                                                                   |
| ---------------- | ----------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `config.json`    | `~/.kervan/`      | 主配置（模型、API、Telegram token）                                                                                                    |
| `config.json`    | `<项目>/.kervan/` | 项目局部配置覆盖（白名单安全隔离：模型、profile、预算与轮数上限）                                                                      |
| `KERVAN.md`      | `<项目>/.kervan/` | 项目指令，注入系统提示词；`AGENTS.md` → `.kervan/KERVAN.md` → `KERVAN.md` 依次加载，受总字节预算限制，被截断或省略的文件会留下可见标记 |
| `mcp.json`       | 两级都有          | MCP 服务器配置                                                                                                                         |
| `mcp.local.json` | `<项目>/.kervan/` | 本地 MCP 覆盖（gitignore）                                                                                                             |
| `memory.jsonl`   | 两级都有          | 记忆存储                                                                                                                               |
| `cron.json`      | `~/.kervan/`      | 定时任务                                                                                                                               |
| `skills/*.md`    | 两级都有          | 技能文件                                                                                                                               |
| `todo.json`      | `<项目>/.kervan/` | 项目待办                                                                                                                               |
| `evolution/`     | `~/.kervan/`      | 进化数据（轨迹、候选 skill）                                                                                                           |
| `sessions/`      | `~/.kervan/`      | 会话记录（按项目）                                                                                                                     |

环境变量：

- `KERVAN_MODEL` — 覆盖活动模型名称（回退至 `ANTHROPIC_MODEL`）
- `KERVAN_API_TYPE` — 覆盖主要 API 协议类型（`anthropic`、`openai`、`gemini`）
- `KERVAN_MAX_TURNS` — 每轮查询的硬性对话轮数上限
- `KERVAN_MAX_BUDGET_USD` — 单次查询的成本上限（美元）
- `KERVAN_PROFILE` — 指定生效的主模型 Profile 名称
- `ANTHROPIC_API_KEY` — API 密钥
- `ANTHROPIC_MODEL` — 覆盖配置中的模型（当 `KERVAN_MODEL` 未设置时回退）
- `ANTHROPIC_BASE_URL` — OpenAI 兼容 API 地址
- `BRAVE_SEARCH_API_KEY` — Web 搜索 API 密钥
- `CUDA_PATH` — 网格能力探测：已设置（或存在 `/dev/nvidia0`、`/usr/local/cuda`）时，守护进程在配对期间向集群节点通告 `cuda` 硬件能力
- `KERVAN_WAKE_WEBHOOK_TOKEN` — 可选的唤醒 webhook 监听器（`wake.webhook_bind`）的 bearer 令牌，请求头不匹配则拒绝；配置见 EVENT-WAKEUPS 文档
- `WATCHDOG_PID` / `WATCHDOG_USEC` — 由 systemd 在 unit 配置 `WatchdogSec=` 时自行设置；守护进程在存在时遵循 sd_watchdog 协议（无需运维配置）
- `KERVAN_LOG_FORMAT` — 设置为 `json` 时，TS 端（CLI/网关）与 Rust 核心守护进程均输出结构化 JSON 日志行；默认输出文本格式。随附的 systemd unit 与 launchd plist 已设为 `json`；Rust 核心的两种格式都会为每行加上 ISO-8601 时间戳（`YYYY-MM-DDTHH:MM:SS.ssssssZ`）。守护进程生命周期日志（客户端连接/断开、会话关闭、关停、accept 错误）改由 `tracing` 输出，携带 `kind="lifecycle"` 以及可得时的 `session_id`、`client_id`、`cwd`；人类可读文案保持不变，原有 grep 仍然有效
- `RUST_LOG` — Rust 核心日志的追踪过滤指令（例如 `debug` 或 `kervan_core=trace,warn`）；未设置或为空时默认 `info`。与 `KERVAN_LOG_FORMAT=json` 配合可输出结构化日志；CLI 在 stdout 上的程序输出不受影响。宽泛的 `debug` 等指令也会开启依赖库的详细日志，建议用 `kervan_core=debug` 限定范围
- `KERVAN_DEBUG` — 设置为任意非空且非 `0` 的值以启用 Rust API 客户端的诊断性 stderr 日志（端点 URL 构造与请求形态）；默认不设置，请求内部信息不会进入日志

## 完整命令列表

| 命令                      | 说明                                                                                                                                                |
| ------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `/projects`               | 项目管理：list, <id>, new <路径> [描述] [--trust --scope], desc, remove, prune；`--trust` 目标须为绝对路径                                          |
| `/home`                   | 切回 Home HQ（记住上一个项目会话）                                                                                                                  |
| `/back`                   | 返回上一个项目会话（在 /projects 或 /home 之后使用）                                                                                                |
| `/tools`                  | 列出已注册的工具                                                                                                                                    |
| `/mcp [refresh [服务器]]` | 列出 MCP 服务器（实时状态）· 刷新/重连                                                                                                              |
| `/skills`                 | 列出已加载的技能                                                                                                                                    |
| `/plugins`                | 列出已安装的插件                                                                                                                                    |
| `/model [名称]`           | 查看或切换模型                                                                                                                                      |
| `/think`                  | 切换扩展思考模式                                                                                                                                    |
| `/compact`                | 压缩对话上下文                                                                                                                                      |
| `/memory`                 | 长期记忆：list, add, delete, clear                                                                                                                  |
| `/cron`                   | 定时任务：add, list, remove, toggle                                                                                                                 |
| `/catalog`                | 集中目录：list, status, inspect, history, why, search, decisions                                                                                    |
| `/find <查询>`            | 全局检索：记忆决策与交付物，支持 `--mesh` 跨节点检索                                                                                                |
| `/mesh`                   | 分布式网格：status, peers, scan, pending, pair, approve, reject, block, unblock, set-tier, set-projects, remove（支持 shell `kervan mesh [<sub>]`） |
| `/diff`                   | 查看 git diff                                                                                                                                       |
| `/commit <消息>`          | 暂存并提交                                                                                                                                          |
| `/git`                    | 查看 git 状态                                                                                                                                       |
| `/task`                   | 后台任务：run, list, status, stop                                                                                                                   |
| `/tasks`                  | `/task` 的完整别名                                                                                                                                  |
| `/spec`                   | 规格工作流：list、new、show、status、run                                                                                                            |
| `/search`                 | 搜索对话历史：/search <查询>                                                                                                                        |
| `/export`                 | 导出会话记录为 Markdown                                                                                                                             |
| `/status`                 | 守护进程连接与会话概览                                                                                                                              |
| `/voice`                  | 语音输入（需要 whisper.cpp）                                                                                                                        |
| `/telegram`               | 管理 Telegram 网关                                                                                                                                  |
| `/telemetry`              | 遥测：status、on/off、stats、trends、export                                                                                                         |
| `@file.pdf`               | 附加文件进行问答                                                                                                                                    |
| `/abort`                  | 取消当前请求（或按 Ctrl+C）                                                                                                                         |
| `/clear`                  | 清屏                                                                                                                                                |
| `/help`                   | 显示所有命令                                                                                                                                        |
| `/quit`                   | 断开连接（守护进程保持运行）                                                                                                                        |
| `/shutdown`               | 停止守护进程                                                                                                                                        |

CLI/IPC 安全边界（#1192）：`/shutdown` 先经 IPC 请求优雅停止；只有在随后验证到常规、属主正确的 rendezvous meta 且其字段匹配当前 socket，并且 `/proc/<pid>/cmdline` 确认是 Kervan 守护进程时，才考虑 SIGKILL 回退——非 Linux 或无 `/proc` 时只走 RPC。`/telegram start` 默认不在当前目录寻找网关脚本，除非设置 `KERVAN_DEV_WORKSPACE_BIN`；选中的脚本仍须通过 `verifyCoreBinary`（常规文件、当前 uid 属主、不可被组/其他用户写）。`evolution.export { path }` 只允许写入解析后的状态根或会话 cwd；符号链接逃逸、越界、空值/NUL 与不可解析路径会被拒绝并记录 `evolution.export.rejected`。
Provider-facing hygiene (#1195): `gh pr list` 使用标量 `author` 字段，`gh pr create` 从输出 URL 解析编号后用 `gh pr view` 获取完整字段（`pr create` 不支持 `--json`）；provider 错误体在进入 IPC 事件之前经过脱敏，`Retry-After` 会被脱敏并截断后记录，非 PDF 文档附件以可见错误拒绝而非静默替换。两个 provider 适配器（#1220）现在都通过守护进程已加载配置中的 `KervanConfig::wire_secret_values()` 构建 `WireScrubber`（由 `UnifiedClient::with_scrubber` 注入），而非使用 `WireScrubber::default()`：仅靠凭证形态正则无法脱敏 provider 在 4xx 响应体中回显的、非固定形态的配置密钥。运行时回归测试从本地 400 端点回显此类密钥，经两个适配器及 `UnifiedClient` 的两个分支断言所得 `ApiError` 中包含 `[REDACTED_SECRET]` 且不含原文。当活动 profile 没有 `api_key` 时，解析出的 `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` 值也会在构建脱敏器前加入同一精确密钥列表，因此环境变量来源的凭证被 provider 回显时同样会被脱敏。HTTP 200 的 SSE 流内 `error` 帧（#1250）同样在进入 `ApiError` 前经同一脱敏器处理（含无分隔符的尾帧），本地 SSE 服务器回归测试断言 `[REDACTED_SECRET]` 存在且原文不存在。
遥测与搜索脱敏（#1187）：遥测写入与 `telemetryEvents` 读取使用已安装的 `WireScrubber`（含配置的精确密钥），共享客户端的后备 collector 从守护进程已加载的配置读取密钥，不再重载（也可能写入）配置；目录索引在读取前规范化路径并复核工作区边界（树内符号链接不能逃逸），搜索片段与内容派生字段（`name`、`description`、`path`）在输出前经过脱敏；结构性路由字段（`urn`、`project`、`category`）保持不变。

## 定时任务示例

```
/cron add "每日git总结" "daily 09:00" 总结昨天的git提交
/cron add "依赖检查" "weekly mon 10:00" 检查项目依赖安全更新
/cron add "进化评估" "every 2h" 检查待处理的skill候选并改进
/cron list
/cron toggle abc123
/cron remove abc123
```

## 自我进化：工作原理

```
使用 Kervan ──→ 记录交互轨迹
                      │
                      ▼
              复杂任务成功完成？
                 │          │
                是           否
                 │          │
                 ▼          ▼
          提取 skill      (跳过)
          候选
                 │
                 ▼
        每 15 个任务 ──→ 触发自我评估
                 │
                 ▼
        Agent 创建/改进 skill
                 │
                 ▼
        下次会话加载新 skill
                 │
                 ▼
        表现更好 ──→ 循环继续
                 │
                 ▼
        导出轨迹数据 ──→ RLHF/DPO 微调小模型
```

## Web 边界加固（#1200）

HTTP 401/404/429 拒绝现在与握手后拒绝共用带键的节流日志；静态文件服务在用
`realpath` 规范化后再次校验包含关系，符号链接逃逸会被拒绝；RPC 字符串参数有
逐字段长度上限；客户端历史计数、压缩 token 标签和已暂停标签页的 `panelRpc`
方法名都会经过 `esc()` 或数值强制转换后再进入 `innerHTML`。

## 桌面外壳（实验性，#1240）

`kervan-desktop` 是 Tauri v2 桌面外壳：加载与 `kervan-web` 相同的 `ui/`
bundle，通过 UDS/命名管道直接与 `kervan-core` IPC 通信（无本地 HTTP/WS
跳转、无浏览器 cookie 流）。外壳自动发现最新的存活守护进程，连接状态显示
在窗口标题、UI 状态行与系统托盘中（禁用状态菜单项 + 显示/退出；点击托盘
图标显示窗口；关闭窗口仍退出应用）。窗口边界与最大化状态持久化在
`<state root>/desktop-window.json`。附件使用原生 OS 文件选择器（Rust 侧
打开、25 MB 读取上限），随后走与 Web 相同的分类与拒绝提示流程。CI 在
Linux/macOS/Windows 上构建并打包（deb/rpm、app/dmg、msi/nsis）。

## 许可证

MIT
