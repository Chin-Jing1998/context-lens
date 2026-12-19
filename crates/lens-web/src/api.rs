use gloo_timers::callback::Timeout;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, Headers, RequestCache, RequestInit, Response, UrlSearchParams};

pub fn encode_query(pairs: &[(&str, &str)]) -> String {
    let Ok(params) = UrlSearchParams::new() else {
        return String::new();
    };
    for &(key, value) in pairs {
        params.set(key, value);
    }
    params.to_string().as_string().unwrap_or_default()
}

pub async fn fetch_json<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    request_json(url, None, None).await
}

pub async fn put_json<T: DeserializeOwned>(url: &str, body: &str) -> Result<T, String> {
    request_json(url, Some("PUT"), Some(body)).await
}

pub async fn post_json<T: DeserializeOwned>(url: &str, body: &str) -> Result<T, String> {
    request_json(url, Some("POST"), Some(body)).await
}

async fn request_json<T: DeserializeOwned>(
    url: &str,
    method: Option<&str>,
    body: Option<&str>,
) -> Result<T, String> {
    let window = web_sys::window().ok_or_else(|| "window unavailable".to_owned())?;
    let controller = AbortController::new().map_err(|_| "abort controller failed".to_owned())?;
    let signal = controller.signal();

    let abort_ctrl = controller.clone();
    let timeout = Timeout::new(8_000, move || {
        abort_ctrl.abort();
    });

    let init = RequestInit::new();
    init.set_cache(RequestCache::NoStore);
    init.set_signal(Some(&signal));
    if let Some(m) = method {
        init.set_method(m);
    }
    if let Some(b) = body {
        init.set_body(&JsValue::from_str(b));
        if let Ok(headers) = Headers::new() {
            let _ = headers.set("Content-Type", "application/json");
            init.set_headers(&headers);
        }
    }

    let result = async {
        let resp_val = JsFuture::from(window.fetch_with_str_and_init(url, &init))
            .await
            .map_err(|_| "网络请求失败".to_owned())?;
        let resp: Response = resp_val
            .dyn_into()
            .map_err(|_| "无效的响应对象".to_owned())?;
        let text_promise = resp.text().map_err(|_| "读取响应失败".to_owned())?;
        let text_val = JsFuture::from(text_promise)
            .await
            .map_err(|_| "读取响应文本失败".to_owned())?;
        let text = text_val.as_string().unwrap_or_default();

        if !resp.ok() {
            if let Ok(err_json) = serde_json::from_str::<serde_json::Value>(&text)
                && let Some(msg) = err_json.get("error").and_then(|v| v.as_str())
                && !msg.is_empty()
            {
                return Err(msg.to_owned());
            }
            return Err(format!("HTTP {}", resp.status()));
        }

        serde_json::from_str::<T>(&text).map_err(|e| format!("解析 JSON 失败: {e}"))
    }
    .await;

    drop(timeout);
    result
}
