//! 翻译领域规则：输入校验、提示词与输出解析。
//!
//! 本模块保持纯函数：不发请求、不读文件，便于单元测试。

use serde_json::{json, Value};

use super::{error::DomainError, settings::ApiMode};

/// 单次翻译输入的最大字符数。
pub const MAX_INPUT_CHARS: usize = 10_000;

/// Responses 接口单次输出 token 上限：需容纳最长输入对应的译文与 JSON 包装。
pub const MAX_OUTPUT_TOKENS: u32 = 8192;

/// Responses 接口的路径段。
pub const RESPONSES_PATH: &str = "responses";

/// 聊天补全接口的路径段。
pub const CHAT_COMPLETIONS_PATH: &str = "chat/completions";

/// 翻译输出实体。
///
/// `Deserialize` 契约的是模型返回的 JSON 结构（camelCase），
/// 属于翻译协议而非 IPC DTO。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationOutput {
    /// 识别出的源语言。
    pub source_language: String,
    /// 目标语言。
    pub target_language: String,
    /// 译文。
    pub result: String,
}

/// 一次翻译请求传给翻译端口所需的全部参数。
#[derive(Debug, Clone, PartialEq)]
pub struct TranslationQuery {
    /// 已校验的原文。
    pub text: String,
    /// 目标语言。
    pub target_language: String,
    /// OpenAI 兼容接口地址（来自本地设置，不来自前端请求）。
    pub api_base_url: String,
    /// 接口类型。
    pub api_mode: ApiMode,
    /// 模型名。
    pub model: String,
    /// 解密后的 API 密钥，仅经 Bearer 头发送。
    pub api_key: String,
}

/// 校验并规整输入文本：去首尾空白，拒绝空文本与超长文本。
pub fn validate_input(raw: &str) -> Result<&str, DomainError> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(DomainError::EmptyInput);
    }
    if text.chars().count() > MAX_INPUT_CHARS {
        return Err(DomainError::InputTooLong {
            max: MAX_INPUT_CHARS,
        });
    }
    Ok(text)
}

/// 由接口地址拼出具体端点；地址已含目标路径时原样返回。
pub fn endpoint_for(base_url: &str, path: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with(&format!("/{path}")) {
        base.to_string()
    } else {
        format!("{base}/{path}")
    }
}

/// 构建 Responses 接口请求体（JSON Schema 约束输出结构）。
pub fn build_responses_payload(query: &TranslationQuery) -> Value {
    json!({
        "model": query.model,
        "input": [
            { "role": "system", "content": system_prompt() },
            { "role": "user", "content": user_prompt(&query.text, &query.target_language) }
        ],
        "store": false,
        "temperature": 0.2,
        "max_output_tokens": MAX_OUTPUT_TOKENS,
        "text": {
            "format": {
                "type": "json_schema",
                "name": "translation_result",
                "description": "Detected source language, configured target language, and translated text.",
                "strict": true,
                "schema": translation_schema()
            }
        }
    })
}

/// 构建聊天补全接口请求体。
pub fn build_chat_completions_payload(query: &TranslationQuery) -> Value {
    json!({
        "model": query.model,
        "messages": [
            { "role": "system", "content": system_prompt() },
            { "role": "user", "content": user_prompt(&query.text, &query.target_language) }
        ],
        "temperature": 0.2,
        "response_format": { "type": "json_object" }
    })
}

/// 从 Responses 接口响应中提取输出文本。
///
/// 兼容两种形态：顶层 `output_text` 字段，或 `output` 数组中
/// 各消息 `output_text` 内容项的 `text` 拼接（缺少 `type` 字段的
/// 兼容网关也接受）。响应被截断或模型拒绝时返回对应错误。
pub fn extract_responses_output_text(payload: &Value) -> Result<String, DomainError> {
    if payload.get("status").and_then(Value::as_str) == Some("incomplete") {
        let reason = payload
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(DomainError::ResponseParse(format!(
            "模型输出被截断（原因：{reason}），请缩短输入后重试"
        )));
    }

    if let Some(text) = payload.get("output_text").and_then(Value::as_str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }

    let items = payload
        .get("output")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut text = String::new();
    for item in items {
        let Some(contents) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for content in contents {
            match content.get("type").and_then(Value::as_str) {
                Some("refusal") => {
                    let reason = content
                        .get("refusal")
                        .and_then(Value::as_str)
                        .unwrap_or("模型拒绝翻译该内容");
                    return Err(DomainError::RequestFailed(format!(
                        "翻译服务拒绝请求：{reason}"
                    )));
                }
                // 官方内容项 type 为 output_text；部分兼容网关省略 type，
                // 此时按有无 text 字段兜底。
                Some("output_text") | None => {
                    if let Some(part) = content.get("text").and_then(Value::as_str) {
                        text.push_str(part);
                    }
                }
                _ => {}
            }
        }
    }

    let text = text.trim();
    if text.is_empty() {
        Err(DomainError::ResponseParse("响应未包含输出文本".into()))
    } else {
        Ok(text.to_string())
    }
}

/// 从聊天补全接口响应中提取消息内容。
pub fn extract_chat_output_text(payload: &Value) -> Result<String, DomainError> {
    payload
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| DomainError::ResponseParse("响应缺少 choices[0].message.content".into()))
}

/// 解析模型输出为翻译结果。
///
/// 优先按约定结构反序列化；合法 JSON 但字段不符时读取 `result` 字段兜底
/// （常见于仅保证 JSON 合法性的 Chat 接口）；其余将原始文本作为译文，
/// 源语言记为 `Auto`（向后兼容旧版行为）。
pub fn parse_output_text(
    output_text: &str,
    fallback_target_language: &str,
) -> Result<TranslationOutput, DomainError> {
    if let Ok(parsed) = serde_json::from_str::<TranslationOutput>(output_text) {
        return Ok(parsed);
    }

    if let Ok(value) = serde_json::from_str::<Value>(output_text) {
        if let Some(result) = value.get("result").and_then(Value::as_str) {
            if !result.trim().is_empty() {
                return Ok(TranslationOutput {
                    source_language: value
                        .get("sourceLanguage")
                        .and_then(Value::as_str)
                        .unwrap_or("Auto")
                        .to_string(),
                    target_language: value
                        .get("targetLanguage")
                        .and_then(Value::as_str)
                        .unwrap_or(fallback_target_language)
                        .to_string(),
                    result: result.to_string(),
                });
            }
        }
    }

    let result = output_text.trim();
    if result.is_empty() {
        return Err(DomainError::ResponseParse("模型输出为空".into()));
    }

    Ok(TranslationOutput {
        source_language: "Auto".to_string(),
        target_language: fallback_target_language.to_string(),
        result: result.to_string(),
    })
}

/// 系统提示词：约束模型只输出翻译 JSON。
fn system_prompt() -> &'static str {
    "You are a fast desktop translation engine. Preserve meaning, tone, formatting, punctuation, and line breaks. Do not add explanations. Return only JSON."
}

/// 用户提示词：携带待翻译文本与目标语言。
fn user_prompt(text: &str, target_language: &str) -> String {
    format!(
        "Translate the following text to {target_language}. Auto-detect the source language. Return only JSON with keys sourceLanguage, targetLanguage, and result.\n\nText:\n{text}"
    )
}

/// Responses 接口输出结构的 JSON Schema。
fn translation_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "sourceLanguage": { "type": "string" },
            "targetLanguage": { "type": "string" },
            "result": { "type": "string" }
        },
        "required": ["sourceLanguage", "targetLanguage", "result"]
    })
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
