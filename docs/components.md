# 从使用场景选择工程

先按[快速开始](../README.md#快速开始)启动所需宿主。要接入一项功能，可先看下表中的调用方式，再沿专题中的配置或代码示例进入具体实现。同一层中的提供商可以按部署需求替换。

## API 与后台入口

| 工程 | 场景与用法 | 接入示例 |
| --- | --- | --- |
| [`admin_webapi`](../presentation/admin_webapi) | 新增管理页面依赖的接口时，在 Feature 注册端点。角色页面通过 `/Role/GetRoleList` 取得编辑用的 `rowVersion`。 | [宿主扩展](host-extensions.md) |
| [`client_webapi`](../presentation/client_webapi) | 对外提供业务接口时，从 `handlers/demo` 的处理器看请求如何交给应用服务。支付回调由同一宿主接收。 | [支付接口](payments.md) |
| [`task_service`](../presentation/task_service) | 发送短信、邮件或执行调度时，从 `tasks.rs` 查看注册名称与处理器，启动后启用所需任务。 | [任务服务](task-service.md) |
| [`webapi_core`](../project_core/webapi_core) | 声明接口时使用 `#[webapi_core::webapi_endpoint]` 登记方法、路由和鉴权策略，使用共享提取器绑定参数。 | [WebAPI 请求绑定](request-binding.md) |
| [`task_service_core`](../project_core/task_service_core) | 扩展后台宿主时，用 `QueueTaskDefinition::new` 定义任务，并在注册表中关联处理器工厂。 | [任务服务](task-service.md) |
| [`webapi_support`](../presentation/webapi_support) | 将一个业务能力加入 HTTP 宿主时，在资源工厂注册服务，在处理器通过 `WebApiApplicationExt` 取得用例。 | [业务模块与服务装配](database-modules.md) |
| [`file_storage_support`](../presentation/file_storage_support) | 搭建宿主时，从 `FileStorageConfiguration` 读取配置并构造存储资源，业务侧继续使用文件接口。 | [组件配置](component-configuration.md) |

## 模型、业务服务与数据库

| 工程 | 场景与用法 | 接入示例 |
| --- | --- | --- |
| [`application_model`](../application/application_model) | 在 HTTP 和任务间传递数据时使用 DTO。例如将 `SendSmsDto` 转为队列参数可调用 `to_queue_json()`。 | [任务服务](task-service.md) |
| [`application_interface`](../application/application_interface) | 为另一个宿主提供相同业务功能时，依赖 `services` 中的 trait。例如消息处理器通过 `SmsService::send_sms` 调用发送用例。 | [业务模块与服务装配](database-modules.md) |
| [`application_runtime`](../application/application_runtime) | 组装服务所需资源时，从 `context` 选择对应上下文。例如短信服务接收 `SmsContext`，只需提供已配置的发送器。 | [业务模块与服务装配](database-modules.md) |
| [`application_service`](../application/application_service) | 修改业务规则时进入用例目录。例如角色编辑的占码检查、版本校验与保存顺序位于 `role/service.rs`。 | [PostgreSQL 行版本与并发保存](optimistic-concurrency.md) |
| [`application_service_llm`](../application/application_service_llm) | 通过应用编码发起对话时复用已保存的模型、提示词和会话配置，普通调用与流式调用见示例。 | [LLM 模型与应用调用](llm.md) |
| [`application_service_payment`](../application/application_service_payment) | 按订单生成支付请求、处理支付宝或微信通知时，由此层检查订单与金额并协调持久化。 | [支付接口](payments.md) |
| [`application_service_sms`](../application/application_service_sms) | 处理 `MessageTask.SendSMS` 时由 `SendSmsService` 将 DTO 转交发送器。平台确认受理后任务才成功。 | [任务服务](task-service.md) |
| [`repository`](../repository) | 查找用户、角色、文章等业务表时，从实体模块及关系开始；新查询可通过 `find_active()` 排除软删除记录。 | [软删除查询](soft-delete.md) |
| [`repository_core`](../infrastructure/repository_core) | 编写可并发编辑的实体时，通过 `VersionedActiveModel` 在事务中保存，并把冲突返回给业务层。 | [PostgreSQL 行版本与并发保存](optimistic-concurrency.md) |
| [`repository_tool`](../repository_tool) | 准备空库或升级现有模型时，先选择连接，再用 `migrate --target business` 执行业务迁移。 | [数据库工具](repository-tool.md) |
| [`queue_task_database`](../infrastructure/queue_task_database) | 要让业务修改和入队一起提交时，将同一事务传给队列生产器；Worker 通过 store 领取并完成记录。 | [任务服务](task-service.md) |

## 缓存、锁与进程协调

| 工程 | 场景与用法 | 接入示例 |
| --- | --- | --- |
| [`distributed_cache`](../infrastructure/distributed_cache) | 缓存字节时依赖 `DistributedCache`，用 `CacheEntryOptions::relative` 设置寿命，读取未命中返回 `None`。 | [缓存读写](cache.md) |
| [`distributed_cache_memory`](../infrastructure/distributed_cache_memory) | 单进程开发可直接创建 `InMemoryCache::new()`，或在宿主配置选择内存缓存。 | [缓存读写](cache.md) |
| [`distributed_cache_redis`](../infrastructure/distributed_cache_redis) | Rust 实例共享缓存可创建 `RedisCache`。与 NetEngine 交换验证码或令牌时，使用 `RedisHashCache` 并匹配 .NET 实例前缀。 | [缓存读写](cache.md) |
| [`hybrid_cache`](../infrastructure/hybrid_cache) | 热点数据先查本机再查共享后端时，用 `HybridCache::new` 传入 L2、L1 容量与寿命，再调用 `get_json`。 | [缓存读写](cache.md) |
| [`distributed_lock`](../infrastructure/distributed_lock) | 需要保护唯一编码或限制并发时，通过 `DistributedLock` 取得句柄，在业务完成后等待释放。 | [分布式锁](../infrastructure/distributed_lock/README.md) |
| [`distributed_lock_memory`](../infrastructure/distributed_lock_memory) | 只需协调同一进程中的竞争时使用 `InMemoryLock`。对同一资源的调用应复用同一实例和锁名。 | [分布式锁](../infrastructure/distributed_lock/README.md) |
| [`distributed_lock_redis`](../infrastructure/distributed_lock_redis) | 多个 Worker 竞争同一资源时使用 `RedisLock`，共享连接与前缀，并为较长工作续租。 | [分布式锁](../infrastructure/distributed_lock/README.md) |
| [`identifier_generator`](../infrastructure/identifier_generator) | 创建数据库实体前，从宿主共享的生成器调用 `get_id().await`。独立部署可选择租约分配节点或显式固定节点。 | [ID 生成器](identifier-generator.md) |
| [`cancellation`](../infrastructure/cancellation) | 处理耗时操作时向下传入 `CancellationToken`；进入可中止阶段时用 `cancellation::check(&token)?` 检查。 | [宿主扩展](host-extensions.md) |
| [`event_bus`](../infrastructure/event_bus) | 需要让每个宿主获知配置变更时，用 `publisher.notify("TaskSetting.Changed")` 发布具名通知并注册监听器。 | [跨进程事件广播](event-bus.md) |
| [`event_bus_redis`](../infrastructure/event_bus_redis) | 用 Redis 广播时配置 `event_bus.provider = "redis"`，所有收发实例指向同一 Redis 库与 scope。 | [跨进程事件广播](event-bus.md) |
| [`event_bus_database`](../infrastructure/event_bus_database) | 已有 PostgreSQL 且需要数据库广播时，先迁移 `event-bus` 模型，再配置 `provider = "database"`。 | [跨进程事件广播](event-bus.md) |

## 文件、外部调用与消息

| 工程 | 场景与用法 | 接入示例 |
| --- | --- | --- |
| [`http_client`](../infrastructure/http_client) | 给第三方发送请求时复用宿主的 `HttpClientFactory`，一般请求取 `client()`，流式读取使用对应流式客户端。 | [对外 HTTP 调用](http-client.md) |
| [`jwt_auth`](../infrastructure/jwt_auth) | 配置登录签发与鉴权时，在宿主提供匹配的 ES256 密钥、受众和颁发者，由 `EcJwtCodec` 处理签名与验证所需密钥。 | [认证、权限与管理员初始化](authorization-initialization.md) |
| [`file_storage`](../infrastructure/file_storage) | 处理上传和下载时使用 `AppFileStorage`。公开访问、临时地址和业务文件记录分别由提供商与应用服务负责。 | [文件上传与下载](webapi-files.md) |
| [`file_storage_ali_cloud`](../infrastructure/file_storage_ali_cloud) | 将文件保存在 OSS 时，填写区域、Bucket 与访问凭据，宿主创建 `AliyunOssFileStorage`。 | [组件配置](component-configuration.md) |
| [`file_storage_tencent_cloud`](../infrastructure/file_storage_tencent_cloud) | 将文件保存在 COS 时，填写区域、Bucket 与应用信息，宿主创建 `TencentCosFileStorage`。 | [组件配置](component-configuration.md) |
| [`email`](../infrastructure/email) | 组装邮件时用 `SendEmailRequest` 表达收件人和附件，通过 `AppEmailSender::send_email` 提交。 | [任务服务](task-service.md) |
| [`email_smtp`](../infrastructure/email_smtp) | 任务服务通过 SMTP 投递邮件时配置 `[message.smtp]` 的主机、端口和凭据，由 `SmtpEmailSender` 执行发送。 | [组件配置](component-configuration.md) |
| [`sms`](../infrastructure/sms) | 接入自定义短信网关时实现 `AppSmsSender`。使用 `SendSmsRequest` 传递模板编号、手机号和有序模板参数。 | [任务服务](task-service.md) |
| [`sms_ali_cloud`](../infrastructure/sms_ali_cloud) | 阿里云模板采用原始手机号与命名参数；在 `[sms.aliyun]` 提供凭据，并在 `[sms]` 选择 `aliyun`。 | [组件配置](component-configuration.md) |
| [`sms_tencent_cloud`](../infrastructure/sms_tencent_cloud) | 腾讯云模板按字典顺序取值，号码由组件加上 `+86`；在 `[sms]` 中选择 `tencent`。 | [组件配置](component-configuration.md) |
| [`llm`](../infrastructure/llm) | 直接集成模型协议时，从 `factory` 选择客户端；需要按业务应用编码读取配置或保存会话时使用应用层 LLM 服务。 | [LLM 模型与应用调用](llm.md) |

## 日志、公共工具与发布

| 工程 | 场景与用法 | 接入示例 |
| --- | --- | --- |
| [`logger`](../infrastructure/logger) | 在宿主装配日志时使用 `LoggerRuntime` 管理过滤和关闭，业务事件通过结构化日志传入配置的提供商。 | [本地文件日志](local-file-logger.md) |
| [`logger_local_file`](../infrastructure/logger_local_file) | 单机运行、需要离线查阅时选择 `logger.component = "local_file"`，按 UTC 小时读取工作目录的日志。 | [本地文件日志](local-file-logger.md) |
| [`logger_database`](../infrastructure/logger_database) | 集中查询时选择数据库提供商，先迁移 `log` 模型，再配置缓冲区和故障暂存目录。 | [数据库日志](database-logger.md) |
| [`common`](../infrastructure/common) | 导入表格、格式化摘要或解析 JSON 时，按输入类型选择 helper。例如按用户可见字符缩短标题使用 `substring_text`。 | [公共字符串工具](common-string.md) |
| [`source_generator_core`](../source_generator/source_generator_core) | 实现框架扩展时，在此查看过程宏如何生成端点描述、协议模型和服务行为。使用方可从公开的重导出入口派生 `ProtocolModel`。 | [WebAPI 请求绑定](request-binding.md) |
| [`source_generator_runtime`](../source_generator/source_generator_runtime) | 为指定服务方法启用重试、缓存或并发保护时，从运行时 crate 导入属性宏，并提供相应调用上下文。 | [日志、重试、缓存与调用行为](invocation-macros.md) |
| [`deployment`](../deployment) | 生成部署文件时先填写部署配置，再按发布指南生成 Nginx、systemd 或流水线文件。 | [部署配置与发布包](deployment.md) |

## 建议的阅读顺序

- **管理端编辑**。角色页面保存时提交读取到的版本。顺着[角色处理器](../presentation/admin_webapi/src/handlers/role/mod.rs)、[角色用例](../application/application_service/src/role/service.rs)到[版本化保存](../infrastructure/repository_core/src/versioned.rs)，即可看到 HTTP 绑定、业务校验和数据库条件写入分别在哪里发生。
- **客户端请求**。从[客户端处理器](../presentation/client_webapi/src/handlers)找到公开入口，经[服务装配](../presentation/webapi_support/src/services.rs)进入对应的应用服务。通用鉴权、输入绑定和错误响应在共享 WebAPI 宿主中。
- **后台消息**。从[内置任务](../presentation/task_service/src/tasks.rs)找到任务名，沿[短信应用服务](../application/application_service_sms/src/sms/send_service.rs)进入具体提供商；执行次数和完成状态由[数据库队列](../infrastructure/queue_task_database/src/store.rs)维护。
