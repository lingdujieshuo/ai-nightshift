//! 推送通知：Telegram / Bark / Server酱(微信) / ntfy / 企业微信 / 飞书 / 钉钉 / 通用 Webhook

use crate::models::{NotifyConfig, WebhookKind};
use serde_json::json;
use std::time::Duration;

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default()
}

pub fn any_configured(c: &NotifyConfig) -> bool {
    (!c.telegram_token.trim().is_empty() && !c.telegram_chat_id.trim().is_empty())
        || !c.bark_url.trim().is_empty()
        || !c.serverchan_key.trim().is_empty()
        || !c.ntfy_url.trim().is_empty()
        || !c.webhook_url.trim().is_empty()
}

/// 发送到所有已配置的渠道，返回每个渠道的结果
pub async fn send(c: &NotifyConfig, title: &str, body: &str) -> Vec<(String, Result<(), String>)> {
    let http = client();
    let mut results = Vec::new();

    if !c.telegram_token.trim().is_empty() && !c.telegram_chat_id.trim().is_empty() {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", c.telegram_token.trim());
        let text = format!("{}\n\n{}", title, body);
        let r = http
            .post(url)
            .json(&json!({ "chat_id": c.telegram_chat_id.trim(), "text": text, "disable_web_page_preview": true }))
            .send()
            .await;
        results.push(("Telegram".into(), check(r).await));
    }
    if !c.bark_url.trim().is_empty() {
        let url = c.bark_url.trim().trim_end_matches('/').to_string();
        let r = http.post(url).json(&json!({ "title": title, "body": body, "group": "AI夜班" })).send().await;
        results.push(("Bark".into(), check(r).await));
    }
    if !c.serverchan_key.trim().is_empty() {
        let key = c.serverchan_key.trim();
        let url = if key.starts_with("sctp") {
            // Server酱³
            let num: String = key.trim_start_matches("sctp").chars().take_while(|c| c.is_ascii_digit()).collect();
            format!("https://{}.push.ft07.com/send/{}.send", num, key)
        } else {
            format!("https://sctapi.ftqq.com/{}.send", key)
        };
        let r = http.post(url).form(&[("title", title), ("desp", body)]).send().await;
        results.push(("Server酱".into(), check(r).await));
    }
    if !c.ntfy_url.trim().is_empty() {
        let r = http
            .post(c.ntfy_url.trim())
            .header("Title", encode_header(title))
            .header("Tags", "crescent_moon")
            .body(body.to_string())
            .send()
            .await;
        results.push(("ntfy".into(), check(r).await));
    }
    if !c.webhook_url.trim().is_empty() {
        let text = format!("{}\n\n{}", title, body);
        let payload = match c.webhook_kind {
            WebhookKind::Wecom => json!({ "msgtype": "text", "text": { "content": text } }),
            WebhookKind::Feishu => json!({ "msg_type": "text", "content": { "text": text } }),
            WebhookKind::Dingtalk => json!({ "msgtype": "text", "text": { "content": text } }),
            WebhookKind::Generic => json!({ "title": title, "text": body, "source": "ai-nightshift" }),
        };
        let r = http.post(c.webhook_url.trim()).json(&payload).send().await;
        results.push(("Webhook".into(), check(r).await));
    }
    results
}

async fn check(r: Result<reqwest::Response, reqwest::Error>) -> Result<(), String> {
    match r {
        Ok(resp) if resp.status().is_success() => Ok(()),
        Ok(resp) => {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(format!("HTTP {} {}", code, crate::agents::truncate(&body, 200)))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// HTTP 头只能是 ASCII，中文标题用 RFC 2047 编码（ntfy 支持）
fn encode_header(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    format!("=?UTF-8?B?{}?=", base64(s.as_bytes()))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn b64() {
        assert_eq!(super::base64(b"hello"), "aGVsbG8=");
        assert_eq!(super::base64("夜".as_bytes()), "5aSc");
    }
}
