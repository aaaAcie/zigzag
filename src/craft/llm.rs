//! OpenAI-compatible HTTP client for multimodal vision reasoning and optional
//! conditional image purification (`127.0.0.1:8317` or user-configured proxy).

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::Write as _;
use std::process::{Command, Stdio};

/// Runtime LLM / Image proxy configuration (matches Web & Desktop AI settings).
#[derive(Clone, Debug)]
pub struct AiConfig {
    pub base_url: String,
    pub api_key: String,
    pub chat_model: String,
    pub image_model: String,
}

impl Default for AiConfig {
    fn default() -> Self {
        let base_url = std::env::var("ZIGZAG_AI_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("ZIGZAG_AI_CHAT_URL")
                    .ok()
                    .and_then(|u| u.strip_suffix("/v1/chat/completions").map(str::to_string))
            })
            .unwrap_or_else(|| "http://127.0.0.1:8317".to_string());
        let api_key = std::env::var("ZIGZAG_AI_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "local-dev-key".to_string());
        let chat_model = std::env::var("ZIGZAG_AI_CHAT_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "gpt-6.1-sol".to_string());
        let image_model = std::env::var("ZIGZAG_AI_IMAGE_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "gpt-image-2".to_string());
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            chat_model,
            image_model,
        }
    }
}

impl AiConfig {
    pub fn from_json_override(v: Option<&Value>) -> Self {
        let mut cfg = Self::default();
        let Some(obj) = v.and_then(Value::as_object) else {
            return cfg;
        };
        if let Some(s) = obj
            .get("baseUrl")
            .or_else(|| obj.get("base_url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.base_url = s.trim_end_matches('/').to_string();
        }
        if let Some(s) = obj
            .get("apiKey")
            .or_else(|| obj.get("api_key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.api_key = s.to_string();
        }
        if let Some(s) = obj
            .get("chatModel")
            .or_else(|| obj.get("chat_model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.chat_model = s.to_string();
        }
        if let Some(s) = obj
            .get("imageModel")
            .or_else(|| obj.get("image_model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cfg.image_model = s.to_string();
        }
        cfg
    }
}

/// One attached image for a vision chat turn.
pub struct VisionImage<'a> {
    pub mime: &'a str,
    pub bytes: &'a [u8],
}

/// Call `/v1/chat/completions` with a system prompt, user text, and 0..N images,
/// parsing and returning a strict JSON object from the model's reply.
pub fn vision_chat_json(
    cfg: &AiConfig,
    system_prompt: &str,
    user_text: &str,
    images: &[VisionImage<'_>],
    max_tokens: u32,
) -> Result<Value> {
    let mut content = vec![json!({ "type": "text", "text": user_text })];
    for img in images {
        let b64 = STANDARD.encode(img.bytes);
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{};base64,{b64}", img.mime) }
        }));
    }

    let payload = json!({
        "model": cfg.chat_model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": content }
        ],
        "max_tokens": max_tokens,
        "temperature": 0.2,
    });
    let url = format!("{}/v1/chat/completions", cfg.base_url);
    let resp = post_json(&url, &cfg.api_key, &payload, 90)?;
    let raw_text = extract_message_text(&resp)
        .ok_or_else(|| anyhow!("AI 视觉模型未返回有效文本内容"))?;
    extract_json_object(&raw_text)
        .ok_or_else(|| anyhow!("AI 返回内容不是有效 JSON：{}", truncate(&raw_text, 220)))
}

/// Call `/v1/images/edits` to generate a clean matte color-separation plate ONLY
/// when Stage 1 determines purification is genuinely needed.
pub fn purify_image(
    cfg: &AiConfig,
    raw_bytes: &[u8],
    mime: &str,
    width: u32,
    height: u32,
    realistic: bool,
    guidance: &str,
) -> Result<Vec<u8>> {
    let b64 = STANDARD.encode(raw_bytes);
    let size = if (height as f64) > (width as f64) * 1.15 {
        "1024x1536"
    } else if (width as f64) > (height as f64) * 1.15 {
        "1536x1024"
    } else {
        "1024x1024"
    };
    let base_prompt = if realistic {
        "Create a clean, flat, matte silk-screen color-separation plate of Image 1 on a transparent background (alpha=0 outside subject) for machine embroidery digitizing. Preserve the exact silhouette, proportions, natural original hues, and layered tonal shapes 1:1. Use 4-7 strictly flat solid matte thread colors only—ZERO smooth gradients, ZERO 3D shading or specular glare, ZERO fabric/stitch grain, ZERO drop shadows, ZERO tiny confetti dots."
    } else {
        "Create an ultra-clean flat 2D vector-style graphic color plate of Image 1 on a transparent background (alpha=0 outside subject) for machine embroidery digitizing. Preserve the exact silhouette, proportions, crisp borders, and native colors 1:1 using 2-6 strictly flat solid colors only—ZERO shading, ZERO gradients, ZERO lighting/glare, ZERO stitch or fabric texture, ZERO drop shadows."
    };
    let prompt = if guidance.trim().is_empty() {
        base_prompt.to_string()
    } else {
        format!("{base_prompt}\nSpecific embroidery plate guidance: {}", guidance.trim())
    };
    let payload = json!({
        "model": cfg.image_model,
        "prompt": prompt,
        "images": [{ "image_url": format!("data:{mime};base64,{b64}") }],
        "quality": "medium",
        "size": size,
        "background": "transparent",
        "output_format": "png",
    });
    let url = format!("{}/v1/images/edits", cfg.base_url);
    let resp = post_json(&url, &cfg.api_key, &payload, 180)?;
    let b64_out = resp
        .pointer("/data/0/b64_json")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("图像提纯接口未返回 data[0].b64_json"))?;
    STANDARD
        .decode(b64_out)
        .context("解码提纯后的 PNG 图像失败")
}

fn post_json(url: &str, api_key: &str, payload: &Value, timeout_secs: u32) -> Result<Value> {
    let body = serde_json::to_vec(payload).context("序列化 AI 请求失败")?;
    let mut child = Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            &timeout_secs.to_string(),
            "-X",
            "POST",
            url,
            "-H",
            &format!("Authorization: Bearer {api_key}"),
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动 curl 发起 AI 请求")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&body)
            .context("写入 AI 请求体失败")?;
    }
    let output = child.wait_with_output().context("等待 AI 响应失败")?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("AI 代理连接失败（{url}）：{}", err.trim());
    }
    let resp: Value = serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "解析 AI 响应 JSON 失败：{}",
            truncate(&String::from_utf8_lossy(&output.stdout), 240)
        )
    })?;
    if let Some(msg) = resp.pointer("/error/message").and_then(Value::as_str) {
        bail!("AI 接口返回错误：{msg}");
    }
    Ok(resp)
}

fn extract_message_text(resp: &Value) -> Option<String> {
    let content = resp.pointer("/choices/0/message/content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        let mut out = String::new();
        for part in arr {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Extract the outermost JSON object from raw LLM output (tolerant of ```json fences).
pub fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && v.is_object()
    {
        return Some(v);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .ok()
        .filter(Value::is_object)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}
