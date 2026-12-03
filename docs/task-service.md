# 任务服务

任务服务处理不宜放在 HTTP 请求内完成的工作，例如发送邮件、短信、批量处理和定时作业。队列任务竞争领取，定时任务在各实例独立触发；需要每个实例都收到通知时使用[事件广播](event-bus.md)。

## 启动与启用任务

配置 [task_service/appsettings.toml](../presentation/task_service/appsettings.toml)，完成业务数据库迁移后启动：

```powershell
docker compose exec dev cargo run --locked -p task_service
```

Debug 模式通过菜单选择当前进程启用的任务，不更新数据库任务定义。`start` 关闭菜单继续运行，`quit` 停止宿主；无标准输入时继续运行，未选择的任务保持禁用。

生产运行使用 Release：

```powershell
docker compose exec -T dev cargo run --release --locked -p task_service
```

Release 在启动时读取数据库配置，补齐缺少的任务定义。新增定义默认禁用。例如，在管理端启用一个定时任务后，各 Release 任务实例收到变更广播就会重新读取配置。管理端与任务实例需要使用同一[事件总线](event-bus.md)。即使通知发布失败，任务实例仍会每隔 60 秒从数据库刷新配置。

运行环境依次取 APP_ENVIRONMENT、DOTNET_ENVIRONMENT，默认 Production，与 Debug/Release 构建模式独立。

## 默认任务

| 类型 | 名称 | 默认并发 / Cron |
| --- | --- | --- |
| 短信队列 | `MessageTask.SendSMS` | 1 |
| 邮件队列 | `MessageTask.SendEmail` | 1 |
| 演示队列 | `ShowName`、`SendSMS`、`CallPhone`、`ShowNameSuccess` | 各 5 |
| 定时演示 | `ShowTime` | `0/1 * * * * ?` |

演示任务展示入队、子任务和完成回调。实际业务应注册自己的名称和处理器。

## 注册队列任务

在任务 Feature 的注册方法中使用现有 registry：

```rust
use source_generator_runtime::register_task_registry;
use task_service_core::registry::QueueTaskDefinition;

register_task_registry! {
    registry = registry;
    queue {
        definition: QueueTaskDefinition::new("ReturnName").with_semaphore(1),
        factory: || Ok(task_service_core::task_handler::queue_action(|context| async move {
            let name: String = context.deserialize_parameter()?;
            Ok(name)
        })),
    }
}?;
```

每次执行通过 factory 创建独立处理器。连接池等资源可共享，执行中的状态留在本次处理器。异步资源可由处理器的 `close` 释放。完整例子见[内置任务注册](../presentation/task_service/src/tasks.rs)。

## 入队与回调

以下 producer 已绑定当前模块数据库和宿主 ID 生成器：

```rust
let task = queue_task_database::NewQueueTask {
    name: "ReturnName".to_owned(),
    parameter: Some(common::json_helper::object_clone_json(&"小明")?),
    ..Default::default()
};
let task_id = producer.create_single(task).await?;
```

需要随业务提交时使用 `create(&transaction, task)`，见[同模块事务入队](database-modules.md#同模块事务入队)。生产者和事务必须来自同一模块连接池。

`parent_task_id` 指定父任务，`callback_name` 指定完成回调。父任务及全部子树成功后才入队回调，状态和回调在同一事务提交。显式 callback_parameter 优先，否则按需序列化处理器返回值。

参数使用 JSON 文本。字符串必须先编码，数据库 NULL 表示缺少参数，显式 JSON null 才可绑定为 Option。一般参数使用 `object_clone_json`，短信和邮件 DTO 使用各自的 `to_queue_json()`；i64 编码为字符串。

## 短信任务

参数类型为 `SendSmsDto`，字段为 `SignName`、`Phone`、`TemplateCode`、`TemplateParams` 和可选的 `VerifyCodeExpiresAt`，区分大小写。配置选择和号码要求见[组件配置](component-configuration.md#短信与邮件)。

例如通知任务可以按下列结构传递一个模板参数。实际的签名和模板编号需要在所选短信平台开通。

```json
{"SignName":"已开通的签名","Phone":"接收号码","TemplateCode":"已开通的模板编号","TemplateParams":{"code":"模板参数值"}}
```

阿里云返回 `OK`、腾讯云返回恰好一个号码且状态为 `Ok` 时，任务记为成功。该状态表示平台已受理，最终送达由运营商决定。拒绝、响应无效和网络异常由队列统一按失败策略重试。超时可能发生在平台受理之后，重试有重复发送的可能。

Client 与 Worker 的 `[cache]` 须使用同一 Redis 地址、数据库、格式和前缀。模板使用 `redis_hash` 和前缀 `cache`，与 NetEngine 共享验证码。验证码短信在入队时记录与验证码缓存相同的绝对到期时刻。Worker 每次提交前核对期限及缓存中的当前验证码，过期或已替换的任务直接标记为失败。普通通知短信沿用原重试策略。

## 邮件任务

示例参数：

```json
{
  "FromDisplayName": "通知中心",
  "ToAddresses": ["reader@example.com"],
  "Subject": "处理完成",
  "Body": "你的任务已完成。",
  "IsBodyHtml": false,
  "FileIdList": []
}
```

使用 `SendEmailDto::to_queue_json()` 生成队列参数，投递到 `MessageTask.SendEmail`。SMTP 使用 `message.smtp` 配置和 STARTTLS，默认端口 587。

附件由 FileIdList 引用有效文件记录，ID 写为字符串。路径相对于宿主工作目录解析。云附件按请求顺序下载到本次发送独占的临时目录。下载或发送成功、失败、取消后均清理该目录。本地附件不会在发送后删除。

短信和邮件字段逐次解析，较早的非法重复字段不会被后值掩盖。列表支持普通数组及 `$id/$values` 包装，同次参数中的引用编号必须唯一；不提供一般对象图的共享引用或循环引用恢复。

## 重试、并发与管理

- 真正开始执行时增加次数，自动执行最多三次。失败后按最近开始时间加 `5 × count` 分钟决定重试时间。
- 数据库执行租约用于恢复中断任务；分布式锁限制跨实例并发。共同处理队列的实例须共享锁目标和前缀。
- 手动重试拒绝已成功或仍持有有效租约的记录，恢复 Pending 时清除执行次数和执行时间。
- 带参定时实例从对应模板创建；编辑配置不能将定义、模板和实例互相转换。
- 在线启停和 Cron 修改在下一次配置刷新生效，不补跑禁用期间错过的触发。
- 外部业务副作用可能已发生而完成事务失败，处理器仍需按业务标识实现幂等。

## Cron 配置

格式为 `秒 分 时 日 月 星期 [年]`，日与星期必须且只能有一个为 `?`：

| 表达式 | 含义 |
| --- | --- |
| `0 0 0 * * ?` | 每天零点 |
| `0 */5 * * * ?` | 每五分钟 |
| `0 0 9 ? * MON-FRI` | 工作日九点 |
| `0 0 9 L * ?` | 每月最后一天九点 |
| `0 0 9 ? * MON#2` | 每月第二个星期一九点 |

日字段含 `W`、星期字段含 `#`、或星期名称后有跨周间隔（如 `FRI/2`）时，该字段只能写单项。普通列表和范围步长（如 `MON-FRI/2`）仍然有效。

数据库 Cron 留空时使用注册定义的默认值。时间按宿主本地日历计算。夏令时拨快时跳过不存在的时刻，回拨重复的时刻只触发较晚的一次。定时任务由每个实例独立触发，`skip_if_running` 只防止当前进程重入。

## 停机

收到停止信号后，宿主停止新领取，等待执行和续租，再处理事件及日志清理。共用三十秒期限，超时取消剩余工作，未完成队列由租约恢复。默认队列轮询一秒、定时轮询 128 毫秒、队列租约五分钟，可通过 poll 和 lock 配置调整。

定时任务的触发宽限为 256 毫秒。用 `poll.schedule_interval_milliseconds` 配置轮询间隔，例如 128 或 256。若生效值超过 256 毫秒，Worker 会在启动时报告配置错误。使用旧配置 `poll.schedule_interval_seconds` 时，生效的正整数秒数都会超过上限，请改用毫秒配置并移除旧键。
