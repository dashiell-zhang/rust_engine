use crate::{
    CancellationToken, EventBusOptions, EventListenerRegistry, EventRecord, EventResult,
    EventTransport,
};
use chrono::{DateTime, Utc};
use futures_util::FutureExt;
use std::{sync::Arc, time::Duration};
use tokio::{task::JoinHandle, time::sleep};

/// 先固定启动位置，再由宿主完成业务初始化，最后启动监听循环。
pub struct PreparedEventBus {
    transport: Arc<dyn EventTransport>,
    options: EventBusOptions,
    position: String,
}
impl PreparedEventBus {
    pub async fn prepare(
        transport: Arc<dyn EventTransport>,
        options: EventBusOptions,
        stopping: &CancellationToken,
    ) -> EventResult<Self> {
        Self::prepare_for_listeners(transport, options, stopping, true).await
    }

    pub async fn prepare_for_listeners(
        transport: Arc<dyn EventTransport>,
        options: EventBusOptions,
        stopping: &CancellationToken,
        has_listeners: bool,
    ) -> EventResult<Self> {
        options.validate()?;
        if stopping.is_cancelled() {
            return Err("事件总线启动已取消".into());
        }
        if !has_listeners {
            return Ok(Self {
                transport,
                options,
                position: String::new(),
            });
        }
        loop {
            let result = transport.position_with_cancellation(stopping).await;
            if stopping.is_cancelled() {
                return Err("事件总线启动已取消".into());
            }
            match result {
                Ok(position) => {
                    return Ok(Self {
                        transport,
                        options,
                        position,
                    });
                }
                Err(error) => {
                    tracing::error!(target: "event_bus.startup", %error, scope = %options.scope, "等待事件后端恢复")
                }
            }
            tokio::select! { _ = stopping.cancelled() => return Err("事件总线启动已取消".into()),
            _ = sleep(Duration::from_millis(options.poll_interval_milliseconds)) => {} }
        }
    }
    pub fn start(self, registry: EventListenerRegistry) -> EventRuntime {
        let stopping = CancellationToken::new();
        let transport = self.transport.clone();
        let options = self.options.clone();
        let read_token = stopping.clone();
        let clean_token = stopping.clone();
        let read = tokio::spawn(async move { self.run(registry, read_token).await });
        let clean = tokio::spawn(async move { cleanup(transport, options, clean_token).await });
        EventRuntime {
            stopping,
            read: Some(read),
            clean: Some(clean),
        }
    }
    async fn run(mut self, registry: EventListenerRegistry, stopping: CancellationToken) {
        if registry.listeners.is_empty() {
            stopping.cancelled().await;
            return;
        }
        let mut dispatches = tokio::task::JoinSet::new();
        let mut last_read = Utc::now();
        loop {
            let result = self
                .transport
                .read_with_cancellation(&self.position, self.options.batch_size, &stopping)
                .await;
            if stopping.is_cancelled() {
                break;
            }
            while dispatches.try_join_next().is_some() {}
            match result {
                Ok(records) => {
                    let now = Utc::now();
                    if (now - last_read).num_milliseconds()
                        > self.options.retention_milliseconds as i64
                    {
                        tracing::warn!(target: "event_bus.read", scope = %self.options.scope, "断线时间超过事件保留时间，可能有事件已清理");
                    }
                    last_read = now;
                    let full = records.len() == self.options.batch_size;
                    for record in records {
                        if stopping.is_cancelled() {
                            break;
                        }
                        self.position = record.position.clone();
                        dispatch(record, &registry, &self.options, &stopping, &mut dispatches);
                    }
                    if full {
                        continue;
                    }
                }
                Err(error) => {
                    tracing::error!(target: "event_bus.read", %error, position = %self.position, "保留事件游标并重试")
                }
            }
            tokio::select! { _ = stopping.cancelled() => break,
            _ = sleep(Duration::from_millis(self.options.poll_interval_milliseconds)) => {} }
        }
        while dispatches.join_next().await.is_some() {}
    }
}

/// 各监听独立执行；游标在派发后推进，监听失败只记录一次。
fn dispatch(
    record: EventRecord,
    registry: &EventListenerRegistry,
    options: &EventBusOptions,
    stopping: &CancellationToken,
    tasks: &mut tokio::task::JoinSet<()>,
) {
    let Some(message) = record.message else {
        return;
    };
    let Some(listeners) = registry.listeners.get(&message.event_name) else {
        return;
    };
    if (Utc::now() - record.published_at).num_milliseconds()
        >= options.retention_milliseconds as i64
    {
        tracing::warn!(target: "event_bus.dispatch", event_id = %message.event_id, "跳过已到期事件");
        return;
    }
    for listener in listeners {
        let invoke = listener.invoke.clone();
        let identity = listener.identity.clone();
        let payload = message.payload.clone();
        let event_id = message.event_id;
        let token = stopping.child_token();
        tasks.spawn(async move {
            if token.is_cancelled() { return; }
            match std::panic::AssertUnwindSafe(async { invoke(payload, token).await }).catch_unwind().await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::error!(target: "event_bus.dispatch", %error, %event_id, %identity, "事件监听失败"),
                Err(_) => tracing::error!(target: "event_bus.dispatch", %event_id, %identity, "事件监听 panic"),
            }
        });
    }
}
async fn cleanup(
    transport: Arc<dyn EventTransport>,
    options: EventBusOptions,
    stopping: CancellationToken,
) {
    // DateTimeOffset 的最小 UTC 日期；Chrono 的负年份不能作为源协议的清理边界。
    const MINIMUM: DateTime<Utc> =
        DateTime::from_timestamp(-62_135_596_800, 0).expect("0001-01-01 UTC");
    loop {
        let before = Utc::now()
            .checked_sub_signed(chrono::Duration::milliseconds(
                options.retention_milliseconds as i64,
            ))
            .filter(|cutoff| *cutoff >= MINIMUM)
            .unwrap_or(MINIMUM);
        let result = transport.trim_with_cancellation(before, &stopping).await;
        if stopping.is_cancelled() {
            return;
        }
        if let Err(error) = result {
            tracing::error!(target: "event_bus.cleanup", %error, "事件清理失败，将重试");
        }
        tokio::select! { _ = stopping.cancelled() => return,
        _ = sleep(Duration::from_millis(options.cleanup_interval_milliseconds)) => {} }
    }
}

pub struct EventRuntime {
    stopping: CancellationToken,
    read: Option<JoinHandle<()>>,
    clean: Option<JoinHandle<()>>,
}
impl EventRuntime {
    pub fn cancel(&self) {
        self.stopping.cancel();
    }

    /// 后台循环的意外退出报告给宿主，由宿主结束服务。
    pub async fn wait_failure(&mut self) -> EventResult<()> {
        let result = tokio::select! { result = self.read.as_mut().expect("事件读取任务存在") => result,
        result = self.clean.as_mut().expect("事件清理任务存在") => result };
        self.stopping.cancel();
        Err(match result {
            Ok(()) => "事件后台任务意外停止".into(),
            Err(error) => format!("事件后台任务退出: {error}"),
        })
    }
    pub async fn shutdown(&mut self) {
        self.stopping.cancel();
        for handle in [&mut self.read, &mut self.clean] {
            if let Some(task) = handle.as_mut()
                && !task.is_finished()
            {
                let _ = task.await;
            }
            handle.take();
        }
    }
}
impl Drop for EventRuntime {
    fn drop(&mut self) {
        self.stopping.cancel();
        // 正常宿主退出使用 shutdown 等待；异常丢弃时取消，避免脱离宿主继续运行。
        if let Some(handle) = &self.read {
            handle.abort();
        }
        if let Some(handle) = &self.clean {
            handle.abort();
        }
    }
}
