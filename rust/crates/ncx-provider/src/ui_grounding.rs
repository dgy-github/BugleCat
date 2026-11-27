//! Local Vision Grounding client for UI-TARS, Qwen2.5-VL, ShowUI, and other
//! OpenAI-compatible multimodal models.
//!
//! Enforces a local-only (loopback) privacy boundary by default so raw desktop
//! screenshots never leave the machine unless explicitly opted in.

use std::net::IpAddr;
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_UI_GROUNDING_URL: &str = "http://127.0.0.1:11434/v1";
pub const DEFAULT_UI_GROUNDING_MODEL: &str = "ui-tars";

const UI_TARS_SYSTEM_PROMPT: &str = "\
You are a GUI grounding assistant. Given a desktop screenshot and a target UI element description, \
return ONLY the click coordinate of the target element in UI-TARS format: click(start_box='(x,y)') \
where x and y are normalized integers in [0, 1000] relative to the image width and height. \
Do not include any extra explanation.";

#[derive(Debug, Clone)]
pub struct UiGroundingRequest {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub target: String,
    pub image_base64_png: String,
    pub image_width: u32,
    pub image_height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub allow_remote: bool,
    pub timeout_s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiGroundingResult {
    /// Absolute screen X coordinate in pixels.
    pub x: i32,
    /// Absolute screen Y coordinate in pixels.
    pub y: i32,
    /// Raw coordinate parsed from model output (normalized 0..1000 or image pixels).
    pub raw_x: i32,
    pub raw_y: i32,
    pub normalized: bool,
    pub model: String,
    pub raw_output: String,
}

pub fn is_loopback_grounding_url(base_url: &str) -> bool {
    let Ok(url) = Url::parse(base_url.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost")
}

/// Parse coordinates emitted by UI-TARS (`click(start_box='(x,y)')`,
/// `<point>x y</point>`), Qwen2.5-VL / ShowUI JSON (`{"x":..,"y":..}`,
/// `[x1, y1, x2, y2]`), or plain `(x, y)` pairs.
///
/// Returns `(x_px_in_image, y_px_in_image, raw_x, raw_y, normalized)`.
pub fn parse_grounding_point(
    raw: &str,
    image_width: u32,
    image_height: u32,
) -> Result<(i32, i32, i32, i32, bool), String> {
    if image_width == 0 || image_height == 0 {
        return Err("image dimensions must be non-zero".into());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty grounding model output".into());
    }

    // 1. JSON object or bounding box array.
    if let Some((fx, fy)) = extract_json_point(trimmed) {
        return map_point(fx, fy, image_width, image_height);
    }

    // 2. UI-TARS `<point>x y</point>` tag.
    if let Some(start) = trimmed.find("<point>") {
        let rest = &trimmed[start + "<point>".len()..];
        let body = rest.split("</point>").next().unwrap_or(rest);
        let nums = extract_numbers(body);
        if nums.len() >= 2 {
            return map_point(nums[0], nums[1], image_width, image_height);
        }
    }

    // 3. UI-TARS `start_box='(x,y)'` or `(x1,y1,x2,y2)` or plain `(x, y)`.
    if let Some(open) = trimmed.find('(') {
        if let Some(close) = trimmed[open + 1..].find(')') {
            let inside = &trimmed[open + 1..open + 1 + close];
            let nums = extract_numbers(inside);
            if nums.len() == 4 {
                return map_point(
                    (nums[0] + nums[2]) / 2.0,
                    (nums[1] + nums[3]) / 2.0,
                    image_width,
                    image_height,
                );
            }
            if nums.len() >= 2 {
                return map_point(nums[0], nums[1], image_width, image_height);
            }
        }
    }

    // 4. Bracketed `[x1, y1, x2, y2]` or `[x, y]`.
    if let Some(open) = trimmed.find('[') {
        if let Some(close) = trimmed[open + 1..].find(']') {
            let inside = &trimmed[open + 1..open + 1 + close];
            let nums = extract_numbers(inside);
            if nums.len() == 4 {
                return map_point(
                    (nums[0] + nums[2]) / 2.0,
                    (nums[1] + nums[3]) / 2.0,
                    image_width,
                    image_height,
                );
            }
            if nums.len() >= 2 {
                return map_point(nums[0], nums[1], image_width, image_height);
            }
        }
    }

    Err(format!(
        "could not parse grounding coordinates from model output: {:?}",
        trimmed.chars().take(160).collect::<String>()
    ))
}

fn extract_json_point(text: &str) -> Option<(f64, f64)> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let val: Value = serde_json::from_str(&text[start..=end]).ok()?;
    if let (Some(x), Some(y)) = (
        val.get("x").and_then(|v| v.as_f64()),
        val.get("y").and_then(|v| v.as_f64()),
    ) {
        return Some((x, y));
    }
    if let Some(arr) = val
        .get("point")
        .or_else(|| val.get("box"))
        .or_else(|| val.get("bbox"))
        .and_then(|v| v.as_array())
    {
        let nums: Vec<f64> = arr.iter().filter_map(|v| v.as_f64()).collect();
        if nums.len() == 4 {
            return Some(((nums[0] + nums[2]) / 2.0, (nums[1] + nums[3]) / 2.0));
        }
        if nums.len() >= 2 {
            return Some((nums[0], nums[1]));
        }
    }
    None
}

fn extract_numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter(|tok| !tok.is_empty() && *tok != "-" && *tok != ".")
        .filter_map(|tok| tok.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .collect()
}

fn map_point(
    fx: f64,
    fy: f64,
    image_width: u32,
    image_height: u32,
) -> Result<(i32, i32, i32, i32, bool), String> {
    if fx < 0.0 || fy < 0.0 {
        return Err(format!("negative coordinates ({fx}, {fy})"));
    }
    let w = image_width as f64;
    let h = image_height as f64;

    // Fractional [0.0, 1.0] (ShowUI / some Qwen configs).
    if fx <= 1.0 && fy <= 1.0 && (fx.fract() != 0.0 || fy.fract() != 0.0) {
        let px = (fx * w).round() as i32;
        let py = (fy * h).round() as i32;
        return Ok((
            px.clamp(0, image_width as i32 - 1),
            py.clamp(0, image_height as i32 - 1),
            (fx * 1000.0).round() as i32,
            (fy * 1000.0).round() as i32,
            true,
        ));
    }

    // Standard UI-TARS / Qwen2.5-VL [0, 1000] normalized space.
    if fx <= 1000.0 && fy <= 1000.0 {
        let px = ((fx / 1000.0) * w).round() as i32;
        let py = ((fy / 1000.0) * h).round() as i32;
        return Ok((
            px.clamp(0, image_width as i32 - 1),
            py.clamp(0, image_height as i32 - 1),
            fx.round() as i32,
            fy.round() as i32,
            true,
        ));
    }

    // Otherwise treat as raw image pixels.
    let px = (fx.round() as i32).clamp(0, image_width as i32 - 1);
    let py = (fy.round() as i32).clamp(0, image_height as i32 - 1);
    Ok((px, py, px, py, false))
}

/// Query a local UI-TARS / OpenAI-compatible VLM to locate `req.target` inside
/// the captured screenshot and return absolute screen pixel coordinates.
pub async fn ground_ui_element(req: &UiGroundingRequest) -> Result<UiGroundingResult, String> {
    if !req.allow_remote && !is_loopback_grounding_url(&req.base_url) {
        return Err(format!(
            "refused to send desktop screenshot to non-local endpoint {:?} (set NCX_UI_ALLOW_REMOTE=1 to override)",
            req.base_url
        ));
    }
    let endpoint = format!("{}/chat/completions", req.base_url.trim_end_matches('/'));
    let data_url = format!("data:image/png;base64,{}", req.image_base64_png);
    let body = json!({
        "model": req.model,
        "temperature": 0.0,
        "max_tokens": 128,
        "messages": [
            { "role": "system", "content": UI_TARS_SYSTEM_PROMPT },
            {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": format!("Locate the UI element: {}", req.target)
                    },
                    {
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    }
                ]
            }
        ]
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(req.timeout_s.max(5)))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;

    let mut builder = client.post(&endpoint).json(&body);
    if !req.api_key.trim().is_empty() {
        builder = builder.bearer_auth(req.api_key.trim());
    }
    let resp = builder
        .send()
        .await
        .map_err(|e| format!("local UI grounding request failed ({endpoint}): {e}"))?;

    let status = resp.status();
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("invalid JSON from UI grounding server (HTTP {status}): {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "UI grounding server returned HTTP {status}: {payload}"
        ));
    }

    let raw_output = payload
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();

    let (img_x, img_y, raw_x, raw_y, normalized) =
        parse_grounding_point(&raw_output, req.image_width, req.image_height)?;

    Ok(UiGroundingResult {
        x: req.origin_x + img_x,
        y: req.origin_y + img_y,
        raw_x,
        raw_y,
        normalized,
        model: req.model.clone(),
        raw_output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ui_tars_start_box_and_point_formats() {
        let (x, y, rx, ry, norm) =
            parse_grounding_point("click(start_box='(500,250)')", 1920, 1080).unwrap();
        assert_eq!((x, y, rx, ry, norm), (960, 270, 500, 250, true));

        let (x2, y2, _, _, norm2) =
            parse_grounding_point("click(point='<point>250 500</point>')", 1000, 800).unwrap();
        assert_eq!((x2, y2, norm2), (250, 400, true));
    }

    #[test]
    fn parses_json_and_bbox_and_fractional_formats() {
        let (x, y, _, _, norm) =
            parse_grounding_point(r#"{"x": 100, "y": 500}"#, 1000, 1000).unwrap();
        assert_eq!((x, y, norm), (100, 500, true));

        let (bx, by, _, _, bnorm) =
            parse_grounding_point("[200, 400, 400, 600]", 1000, 1000).unwrap();
        assert_eq!((bx, by, bnorm), (300, 500, true));

        let (fx, fy, _, _, fnorm) = parse_grounding_point("(0.5, 0.25)", 1920, 1080).unwrap();
        assert_eq!((fx, fy, fnorm), (960, 270, true));
    }

    #[test]
    fn blocks_non_local_urls_by_default() {
        assert!(is_loopback_grounding_url("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_grounding_url("http://localhost:8000/v1"));
        assert!(is_loopback_grounding_url("http://[::1]:1234/v1"));
        assert!(!is_loopback_grounding_url("https://api.openai.com/v1"));
    }
}
