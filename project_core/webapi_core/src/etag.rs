use crate::routes::MethodRouter;
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use base64::{Engine as _, engine::general_purpose};
use sha2::{Digest, Sha256};

/// 为单个路由挂载 ETag 中间件
pub fn etag_method_router<TState>(route: MethodRouter<TState>) -> MethodRouter<TState>
where
    TState: Clone + Send + Sync + 'static,
{
    route.map_action(|route| route.route_layer(axum::middleware::from_fn(etag_middleware)))
}

/// ETag 仅处理 GET 的非空对象结果，不读取文件或流式响应。
pub async fn etag_middleware(request: Request, next: Next) -> Response {
    if request.method() != axum::http::Method::GET {
        return next.run(request).await;
    }
    let incoming: Vec<_> = request
        .headers()
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .cloned()
        .collect();
    let mut response = next.run(request).await;
    if response.status() == StatusCode::OK
        && response
            .extensions()
            .get::<crate::object_response::ObjectResponse>()
            .is_some_and(|obj| !obj.is_null())
    {
        response.extensions_mut().insert(ConditionalGet(incoming));
    }
    response
}

/// 媒体类型和字符集协商完成后，按实际返回字节计算弱验证标记。
#[derive(Clone)]
struct ConditionalGet(Vec<HeaderValue>);

pub(crate) async fn apply(mut response: Response) -> Response {
    let Some(ConditionalGet(incoming)) = response.extensions_mut().remove::<ConditionalGet>()
    else {
        return response;
    };
    let (parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return crate::error::internal_error_response("ETag 正文读取失败");
    };
    let tag = format!(
        "\"{}\"",
        general_purpose::STANDARD.encode(Sha256::digest(&bytes))
    );
    let matched = incoming
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|candidate| {
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == tag
        });
    let mut response = Response::from_parts(parts, Body::from(bytes));
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&format!("W/{tag}")).expect("base64 ETag"),
    );
    if matched {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        *response.body_mut() = Body::empty();
        response.headers_mut().remove(header::CONTENT_LENGTH);
    }
    response
}
