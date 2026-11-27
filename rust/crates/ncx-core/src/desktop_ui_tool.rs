//! Hybrid Windows Computer Use tool (`desktop_ui`): Microsoft UFO-style UI
//! Automation (UIA) control-tree inspection paired with local UI-TARS / VLM
//! vision grounding fallback.
//!
//! Design invariants:
//! - Read-only inspection (`list_windows`, `inspect_window`, `ground`) never
//!   mutates OS input state.
//! - Sensitive security/credential windows (password managers, UAC, Windows
//!   Security) are blocked by default.
//! - Every mutating action (`click`, `double_click`, `right_click`,
//!   `type_text`, `hotkey`, `scroll`, `ground_and_click`) requires explicit
//!   approval via `ctx.approver` unless `approval_policy == "never"`.
//! - Vision grounding screenshots stay strictly on loopback (`127.0.0.1` /
//!   `localhost`) unless `NCX_UI_ALLOW_REMOTE=1` is explicitly set.

use async_trait::async_trait;
use ncx_provider::{
    ground_ui_element, UiGroundingRequest, DEFAULT_UI_GROUNDING_MODEL, DEFAULT_UI_GROUNDING_URL,
};
use ncx_sandbox::ApprovalRequest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::Command;

use crate::tools::{Tool, ToolContext, ToolRetryPolicy, ToolRuntimePolicy};

const BLOCKED_PROCESSES: &[&str] = &[
    "1password",
    "keepass",
    "keepassxc",
    "bitwarden",
    "credentialuibroker",
    "consent",
    "securesystem",
    "logonui",
    "lockapp",
];

const BLOCKED_TITLE_FRAGMENTS: &[&str] = &[
    "windows security",
    "user account control",
    "用户帐户控制",
    "windows 安全中心",
    "1password",
    "keepass",
    "bitwarden",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiControlInfo {
    pub name: String,
    pub control_type: String,
    pub automation_id: String,
    pub center_x: i32,
    pub center_y: i32,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct CapturePayload {
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
    png_base64: String,
    #[serde(default)]
    window_title: String,
    #[serde(default)]
    process: String,
}

pub struct DesktopUiTool;

pub fn is_sensitive_window(title: &str, process: &str) -> bool {
    let proc_low = process.trim().to_ascii_lowercase();
    if BLOCKED_PROCESSES
        .iter()
        .any(|blocked| proc_low == *blocked || proc_low.starts_with(&format!("{blocked}.")))
    {
        return true;
    }
    let title_low = title.to_lowercase();
    BLOCKED_TITLE_FRAGMENTS
        .iter()
        .any(|frag| title_low.contains(frag))
}

pub fn app_allowed(process: &str, allow_apps: &[String]) -> bool {
    if allow_apps.is_empty() {
        return true;
    }
    let proc_low = process.trim().to_ascii_lowercase();
    let stem = proc_low.strip_suffix(".exe").unwrap_or(&proc_low);
    allow_apps.iter().any(|allowed| {
        let a = allowed.trim().to_ascii_lowercase();
        let a_stem = a.strip_suffix(".exe").unwrap_or(&a);
        !a_stem.is_empty() && (stem == a_stem || proc_low == a)
    })
}

/// Match a natural-language target against a UFO UIA control list:
/// exact name/automation_id match first, then case-insensitive substring match.
pub fn match_uia_control<'a>(
    controls: &'a [UiControlInfo],
    target: &str,
) -> Option<&'a UiControlInfo> {
    let needle = target.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    controls
        .iter()
        .find(|c| {
            c.name.trim().to_lowercase() == needle
                || (!c.automation_id.is_empty() && c.automation_id.trim().to_lowercase() == needle)
        })
        .or_else(|| {
            controls.iter().find(|c| {
                let name = c.name.to_lowercase();
                let aid = c.automation_id.to_lowercase();
                (!name.is_empty() && name.contains(&needle))
                    || (!aid.is_empty() && aid.contains(&needle))
            })
        })
}

fn grounding_config() -> (String, String, String, bool) {
    let url = std::env::var("NCX_UI_MODEL_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_UI_GROUNDING_URL.to_string());
    let model = std::env::var("NCX_UI_MODEL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_UI_GROUNDING_MODEL.to_string());
    let api_key = std::env::var("NCX_UI_API_KEY").unwrap_or_default();
    let allow_remote = matches!(
        std::env::var("NCX_UI_ALLOW_REMOTE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    );
    (url, model, api_key, allow_remote)
}

#[cfg(windows)]
async fn run_powershell_json(script: &str, env_pairs: &[(&str, String)]) -> Result<Value, String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    for (k, v) in env_pairs {
        cmd.env(k, v);
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| "desktop_ui PowerShell helper timed out after 20s".to_string())?
        .map_err(|e| format!("failed to spawn PowerShell helper: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "desktop_ui helper failed: {} {}",
            stderr.trim(),
            stdout.trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text)
        .map_err(|e| format!("invalid JSON from desktop_ui helper: {e}; raw={text}"))
}

#[cfg(windows)]
const PS_LIST_WINDOWS: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$root = [System.Windows.Automation.AutomationElement]::RootElement
$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
$wins = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)
$out = @()
foreach ($w in $wins) {
  try {
    $name = $w.Current.Name
    if ([string]::IsNullOrWhiteSpace($name)) { continue }
    $rect = $w.Current.BoundingRectangle
    if ($rect.Width -le 10 -or $rect.Height -le 10) { continue }
    $pidVal = $w.Current.ProcessId
    $proc = try { (Get-Process -Id $pidVal -ErrorAction Stop).ProcessName } catch { "" }
    $out += [ordered]@{
      title = $name
      process = $proc
      pid = $pidVal
      left = [int]$rect.Left
      top = [int]$rect.Top
      width = [int]$rect.Width
      height = [int]$rect.Height
    }
  } catch {}
}
$out | ConvertTo-Json -Depth 4 -Compress
"#;

#[cfg(windows)]
const PS_INSPECT_WINDOW: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$targetTitle = $env:NCX_UI_WINDOW_TITLE
$targetProc = $env:NCX_UI_PROCESS
$maxControls = [int]$env:NCX_UI_MAX_CONTROLS
if ($maxControls -le 0) { $maxControls = 80 }
$root = [System.Windows.Automation.AutomationElement]::RootElement
$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
$wins = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)
$selected = $null
foreach ($w in $wins) {
  try {
    $name = $w.Current.Name
    $rect = $w.Current.BoundingRectangle
    if ($rect.Width -le 10 -or $rect.Height -le 10) { continue }
    $pidVal = $w.Current.ProcessId
    $proc = try { (Get-Process -Id $pidVal -ErrorAction Stop).ProcessName } catch { "" }
    $titleOk = [string]::IsNullOrWhiteSpace($targetTitle) -or ($name -like "*$targetTitle*")
    $procOk = [string]::IsNullOrWhiteSpace($targetProc) -or ($proc -ieq $targetProc)
    if ($titleOk -and $procOk) {
      $selected = [ordered]@{ el = $w; title = $name; process = $proc; pid = $pidVal; rect = $rect }
      break
    }
  } catch {}
}
if ($null -eq $selected) {
  [ordered]@{ error = "matching window not found" } | ConvertTo-Json -Compress
  exit 0
}
$controls = @()
$all = $selected.el.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
foreach ($c in $all) {
  if ($controls.Count -ge $maxControls) { break }
  try {
    if ($c.Current.IsOffscreen) { continue }
    $r = $c.Current.BoundingRectangle
    if ($r.Width -lt 4 -or $r.Height -lt 4 -or [double]::IsInfinity($r.Left)) { continue }
    $cname = $c.Current.Name
    $aid = $c.Current.AutomationId
    $ctype = $c.Current.ControlType.ProgrammaticName -replace '^ControlType\.', ''
    if ([string]::IsNullOrWhiteSpace($cname) -and [string]::IsNullOrWhiteSpace($aid)) { continue }
    $controls += [ordered]@{
      name = $cname
      control_type = $ctype
      automation_id = $aid
      center_x = [int]($r.Left + $r.Width / 2)
      center_y = [int]($r.Top + $r.Height / 2)
      left = [int]$r.Left
      top = [int]$r.Top
      width = [int]$r.Width
      height = [int]$r.Height
    }
  } catch {}
}
[ordered]@{
  window_title = $selected.title
  process = $selected.process
  pid = $selected.pid
  bounds = [ordered]@{
    left = [int]$selected.rect.Left
    top = [int]$selected.rect.Top
    width = [int]$selected.rect.Width
    height = [int]$selected.rect.Height
  }
  controls = $controls
} | ConvertTo-Json -Depth 5 -Compress
"#;

#[cfg(windows)]
const PS_CAPTURE_WINDOW: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class NcxDpi {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[void][NcxDpi]::SetProcessDPIAware()
$targetTitle = $env:NCX_UI_WINDOW_TITLE
$targetProc = $env:NCX_UI_PROCESS
$ox = 0; $oy = 0
$w = [System.Windows.Forms.SystemInformation]::VirtualScreen.Width
$h = [System.Windows.Forms.SystemInformation]::VirtualScreen.Height
$ox = [System.Windows.Forms.SystemInformation]::VirtualScreen.Left
$oy = [System.Windows.Forms.SystemInformation]::VirtualScreen.Top
$wTitle = ""
$wProc = ""
if (-not [string]::IsNullOrWhiteSpace($targetTitle) -or -not [string]::IsNullOrWhiteSpace($targetProc)) {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
  foreach ($win in $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)) {
    try {
      $name = $win.Current.Name
      $rect = $win.Current.BoundingRectangle
      if ($rect.Width -le 10 -or $rect.Height -le 10) { continue }
      $proc = try { (Get-Process -Id $win.Current.ProcessId -ErrorAction Stop).ProcessName } catch { "" }
      $titleOk = [string]::IsNullOrWhiteSpace($targetTitle) -or ($name -like "*$targetTitle*")
      $procOk = [string]::IsNullOrWhiteSpace($targetProc) -or ($proc -ieq $targetProc)
      if ($titleOk -and $procOk) {
        $ox = [int]$rect.Left; $oy = [int]$rect.Top
        $w = [int]$rect.Width; $h = [int]$rect.Height
        $wTitle = $name; $wProc = $proc
        break
      }
    } catch {}
  }
}
$bmp = New-Object System.Drawing.Bitmap($w, $h)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($ox, $oy, 0, 0, $bmp.Size)
$ms = New-Object System.IO.MemoryStream
$bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
$b64 = [Convert]::ToBase64String($ms.ToArray())
$g.Dispose(); $bmp.Dispose(); $ms.Dispose()
[ordered]@{
  origin_x = $ox
  origin_y = $oy
  width = $w
  height = $h
  window_title = $wTitle
  process = $wProc
  png_base64 = $b64
} | ConvertTo-Json -Compress
"#;

#[cfg(windows)]
const PS_ACTUATE: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class NcxInput {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, int dx, int dy, int dwData, UIntPtr dwExtraInfo);
}
"@
[void][NcxInput]::SetProcessDPIAware()
$act = $env:NCX_UI_ACTION
$x = [int]$env:NCX_UI_X
$y = [int]$env:NCX_UI_Y
if ($act -in @("click", "double_click", "right_click", "scroll")) {
  [void][NcxInput]::SetCursorPos($x, $y)
  Start-Sleep -Milliseconds 40
}
switch ($act) {
  "click" {
    [NcxInput]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    [NcxInput]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  }
  "double_click" {
    for ($i = 0; $i -lt 2; $i++) {
      [NcxInput]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
      [NcxInput]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
      Start-Sleep -Milliseconds 50
    }
  }
  "right_click" {
    [NcxInput]::mouse_event(0x0008, 0, 0, 0, [UIntPtr]::Zero)
    [NcxInput]::mouse_event(0x0010, 0, 0, 0, [UIntPtr]::Zero)
  }
  "scroll" {
    $delta = [int]$env:NCX_UI_DELTA
    [NcxInput]::mouse_event(0x0800, 0, 0, $delta, [UIntPtr]::Zero)
  }
  "type_text" {
    if ($env:NCX_UI_HAS_XY -eq "1") {
      [void][NcxInput]::SetCursorPos($x, $y)
      Start-Sleep -Milliseconds 40
      [NcxInput]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
      [NcxInput]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
      Start-Sleep -Milliseconds 60
    }
    [System.Windows.Forms.SendKeys]::SendWait($env:NCX_UI_TEXT)
  }
  "hotkey" {
    [System.Windows.Forms.SendKeys]::SendWait($env:NCX_UI_KEYS)
  }
}
[ordered]@{ ok = $true; action = $act; x = $x; y = $y } | ConvertTo-Json -Compress
"#;

/// Convert human-readable hotkey specs like `"ctrl+s"` or `"alt+f4"` into
/// Windows `SendKeys` syntax (`"^s"`, `"%{F4}"`).
pub fn to_sendkeys_chord(spec: &str) -> Result<String, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("hotkey cannot be empty".into());
    }
    let mut prefix = String::new();
    let mut main_key: Option<String> = None;
    for part in trimmed.split('+') {
        let p = part.trim().to_ascii_lowercase();
        match p.as_str() {
            "ctrl" | "control" => prefix.push('^'),
            "alt" => prefix.push('%'),
            "shift" => prefix.push('+'),
            "enter" | "return" => main_key = Some("{ENTER}".into()),
            "tab" => main_key = Some("{TAB}".into()),
            "esc" | "escape" => main_key = Some("{ESC}".into()),
            "backspace" => main_key = Some("{BACKSPACE}".into()),
            "delete" | "del" => main_key = Some("{DELETE}".into()),
            "up" => main_key = Some("{UP}".into()),
            "down" => main_key = Some("{DOWN}".into()),
            "left" => main_key = Some("{LEFT}".into()),
            "right" => main_key = Some("{RIGHT}".into()),
            "home" => main_key = Some("{HOME}".into()),
            "end" => main_key = Some("{END}".into()),
            "pgup" | "pageup" => main_key = Some("{PGUP}".into()),
            "pgdn" | "pagedown" => main_key = Some("{PGDN}".into()),
            "space" => main_key = Some(" ".into()),
            k if k.starts_with('f')
                && k[1..]
                    .parse::<u8>()
                    .ok()
                    .is_some_and(|n| (1..=12).contains(&n)) =>
            {
                main_key = Some(format!("{{{}}}", k.to_ascii_uppercase()));
            }
            k if k.chars().count() == 1 => main_key = Some(k.to_string()),
            other => return Err(format!("unsupported hotkey token: {other:?}")),
        }
    }
    let key = main_key.ok_or_else(|| format!("hotkey {trimmed:?} is missing a primary key"))?;
    Ok(format!("{prefix}{key}"))
}

/// Escape literal text for `SendKeys::SendWait` so special characters are typed
/// verbatim instead of interpreted as key modifiers.
pub fn escape_sendkeys_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '+' | '^' | '%' | '~' | '(' | ')' | '{' | '}' | '[' | ']' => {
                out.push('{');
                out.push(ch);
                out.push('}');
            }
            '\n' => out.push_str("{ENTER}"),
            '\t' => out.push_str("{TAB}"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

async fn require_ui_approval(ctx: &ToolContext, action: &str, summary: &str) -> Result<(), String> {
    if ctx.approval_policy == "never" {
        return Ok(());
    }
    let Some(approver) = ctx.approver.as_ref() else {
        return Err(
            "desktop_ui mutating action requires interactive user approval (no approver attached)"
                .into(),
        );
    };
    let req = ApprovalRequest {
        command: format!("desktop_ui:{action}"),
        reason: format!("桌面 UI 操作需要确认：{summary}"),
        cwd: ctx.workspace.display().to_string(),
        details: summary.to_string(),
        escalated: false,
    };
    let decision = approver.request(req).await;
    if decision.approved() {
        Ok(())
    } else {
        Err(format!("user denied desktop_ui {action}"))
    }
}

#[async_trait(?Send)]
impl Tool for DesktopUiTool {
    fn name(&self) -> &str {
        "desktop_ui"
    }

    fn description(&self) -> &str {
        "Hybrid Windows Computer Use tool (UFO UI Automation + local UI-TARS vision grounding). \
         Read-only actions: list_windows, inspect_window, ground. \
         Approval-gated actions: ground_and_click, click, double_click, right_click, type_text, hotkey, scroll. \
         Prefers fast native UIA control trees and falls back to a local loopback UI-TARS / VLM only when needed."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "list_windows",
                        "inspect_window",
                        "ground",
                        "ground_and_click",
                        "click",
                        "double_click",
                        "right_click",
                        "type_text",
                        "hotkey",
                        "scroll"
                    ]
                },
                "window_title": { "type": "string", "description": "Substring of target window title" },
                "process": { "type": "string", "description": "Target process name (e.g. notepad, calc)" },
                "target": { "type": "string", "description": "UI element name/description for UIA match or local UI-TARS grounding" },
                "allow_apps": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional process allowlist (UFO AppAgent boundary)"
                },
                "max_controls": { "type": "integer", "minimum": 1, "maximum": 200 },
                "x": { "type": "integer", "description": "Screen X pixel coordinate" },
                "y": { "type": "integer", "description": "Screen Y pixel coordinate" },
                "text": { "type": "string", "description": "Literal text for type_text" },
                "keys": { "type": "string", "description": "Hotkey chord like ctrl+s, alt+f4, enter" },
                "delta": { "type": "integer", "description": "Mouse wheel delta for scroll (positive=up, negative=down)" }
            },
            "required": ["action"]
        })
    }

    fn call_is_read_only(&self, args: &Value) -> bool {
        matches!(
            args.get("action").and_then(|v| v.as_str()),
            Some("list_windows" | "inspect_window" | "ground")
        )
    }

    fn runtime_policy(&self) -> ToolRuntimePolicy {
        ToolRuntimePolicy {
            retry_policy: ToolRetryPolicy::None,
            idempotent: false,
            approval_required: true,
            risk_level: 2,
            ..Default::default()
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: &Value) -> String {
        #[cfg(not(windows))]
        {
            let _ = (ctx, args);
            return "[error] desktop_ui is currently supported on Windows only".into();
        }

        #[cfg(windows)]
        {
            match execute_windows(ctx, args).await {
                Ok(val) => serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()),
                Err(err) => format!("[error] {err}"),
            }
        }
    }
}

#[cfg(windows)]
async fn execute_windows(ctx: &ToolContext, args: &Value) -> Result<Value, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing required 'action'".to_string())?;
    let window_title = args
        .get("window_title")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let process = args
        .get("process")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let allow_apps: Vec<String> = args
        .get("allow_apps")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    if is_sensitive_window(window_title, process) {
        return Err("blocked: desktop_ui refuses to interact with sensitive security or password-manager windows".into());
    }
    if !process.is_empty() && !app_allowed(process, &allow_apps) {
        return Err(format!(
            "blocked: process {process:?} is outside allow_apps {allow_apps:?}"
        ));
    }

    match action {
        "list_windows" => {
            let raw = run_powershell_json(PS_LIST_WINDOWS, &[]).await?;
            let list = match raw {
                Value::Array(items) => items,
                Value::Object(_) => vec![raw],
                _ => vec![],
            };
            let filtered: Vec<Value> = list
                .into_iter()
                .filter(|item| {
                    let t = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let p = item.get("process").and_then(|v| v.as_str()).unwrap_or("");
                    !is_sensitive_window(t, p) && app_allowed(p, &allow_apps)
                })
                .collect();
            Ok(json!({ "windows": filtered }))
        }
        "inspect_window" => {
            let max_controls = args
                .get("max_controls")
                .and_then(|v| v.as_i64())
                .unwrap_or(80)
                .clamp(1, 200);
            let inspected = run_powershell_json(
                PS_INSPECT_WINDOW,
                &[
                    ("NCX_UI_WINDOW_TITLE", window_title.to_string()),
                    ("NCX_UI_PROCESS", process.to_string()),
                    ("NCX_UI_MAX_CONTROLS", max_controls.to_string()),
                ],
            )
            .await?;
            if let Some(err) = inspected.get("error").and_then(|v| v.as_str()) {
                return Err(err.to_string());
            }
            let title = inspected
                .get("window_title")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let proc_name = inspected
                .get("process")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if is_sensitive_window(title, proc_name) || !app_allowed(proc_name, &allow_apps) {
                return Err("blocked: matched window is sensitive or outside allow_apps".into());
            }
            Ok(inspected)
        }
        "ground" | "ground_and_click" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing required 'target' description".to_string())?;

            // Step 1 (Microsoft UFO layer): try fast, deterministic UIA control match first.
            let mut resolved: Option<(i32, i32, &'static str, Value)> = None;
            if let Ok(inspected) = run_powershell_json(
                PS_INSPECT_WINDOW,
                &[
                    ("NCX_UI_WINDOW_TITLE", window_title.to_string()),
                    ("NCX_UI_PROCESS", process.to_string()),
                    ("NCX_UI_MAX_CONTROLS", "120".to_string()),
                ],
            )
            .await
            {
                let title = inspected
                    .get("window_title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let proc_name = inspected
                    .get("process")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if is_sensitive_window(title, proc_name) || !app_allowed(proc_name, &allow_apps) {
                    return Err("blocked: target window is sensitive or outside allow_apps".into());
                }
                if let Some(controls_val) = inspected.get("controls") {
                    if let Ok(controls) =
                        serde_json::from_value::<Vec<UiControlInfo>>(controls_val.clone())
                    {
                        if let Some(hit) = match_uia_control(&controls, target) {
                            resolved = Some((
                                hit.center_x,
                                hit.center_y,
                                "ufo_uia",
                                json!({
                                    "window_title": title,
                                    "process": proc_name,
                                    "control": hit,
                                }),
                            ));
                        }
                    }
                }
            }

            // Step 2 (UI-TARS fallback): capture window PNG locally and query local VLM.
            let (x, y, method, meta) = match resolved {
                Some(hit) => hit,
                None => {
                    let cap_val = run_powershell_json(
                        PS_CAPTURE_WINDOW,
                        &[
                            ("NCX_UI_WINDOW_TITLE", window_title.to_string()),
                            ("NCX_UI_PROCESS", process.to_string()),
                        ],
                    )
                    .await?;
                    let cap: CapturePayload = serde_json::from_value(cap_val)
                        .map_err(|e| format!("failed to decode capture payload: {e}"))?;
                    if is_sensitive_window(&cap.window_title, &cap.process)
                        || (!cap.process.is_empty() && !app_allowed(&cap.process, &allow_apps))
                    {
                        return Err(
                            "blocked: captured window is sensitive or outside allow_apps".into(),
                        );
                    }
                    let (base_url, model, api_key, allow_remote) = grounding_config();
                    let grounded = ground_ui_element(&UiGroundingRequest {
                        base_url,
                        api_key,
                        model,
                        target: target.to_string(),
                        image_base64_png: cap.png_base64,
                        image_width: cap.width,
                        image_height: cap.height,
                        origin_x: cap.origin_x,
                        origin_y: cap.origin_y,
                        allow_remote,
                        timeout_s: 30,
                    })
                    .await?;
                    let gx = grounded.x;
                    let gy = grounded.y;
                    (
                        gx,
                        gy,
                        "local_ui_tars",
                        json!({
                            "window_title": cap.window_title,
                            "process": cap.process,
                            "grounding": grounded,
                        }),
                    )
                }
            };

            if action == "ground" {
                return Ok(json!({
                    "method": method,
                    "target": target,
                    "x": x,
                    "y": y,
                    "details": meta,
                }));
            }

            require_ui_approval(
                ctx,
                "ground_and_click",
                &format!("点击 {target:?} @ ({x}, {y}) [来源: {method}]"),
            )
            .await?;
            let act = run_powershell_json(
                PS_ACTUATE,
                &[
                    ("NCX_UI_ACTION", "click".into()),
                    ("NCX_UI_X", x.to_string()),
                    ("NCX_UI_Y", y.to_string()),
                ],
            )
            .await?;
            Ok(json!({
                "method": method,
                "target": target,
                "clicked": act,
                "details": meta,
            }))
        }
        "click" | "double_click" | "right_click" | "scroll" => {
            let x = args
                .get("x")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| format!("{action} requires integer 'x'"))?;
            let y = args
                .get("y")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| format!("{action} requires integer 'y'"))?;
            let delta = args.get("delta").and_then(|v| v.as_i64()).unwrap_or(-240);
            require_ui_approval(ctx, action, &format!("{action} @ ({x}, {y})")).await?;
            run_powershell_json(
                PS_ACTUATE,
                &[
                    ("NCX_UI_ACTION", action.to_string()),
                    ("NCX_UI_X", x.to_string()),
                    ("NCX_UI_Y", y.to_string()),
                    ("NCX_UI_DELTA", delta.to_string()),
                ],
            )
            .await
        }
        "type_text" => {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "type_text requires 'text'".to_string())?;
            let x = args.get("x").and_then(|v| v.as_i64());
            let y = args.get("y").and_then(|v| v.as_i64());
            let has_xy = x.is_some() && y.is_some();
            require_ui_approval(
                ctx,
                "type_text",
                &format!(
                    "输入文本 ({} 字符){}",
                    text.chars().count(),
                    if has_xy {
                        format!(" @ ({}, {})", x.unwrap(), y.unwrap())
                    } else {
                        String::new()
                    }
                ),
            )
            .await?;
            run_powershell_json(
                PS_ACTUATE,
                &[
                    ("NCX_UI_ACTION", "type_text".into()),
                    ("NCX_UI_HAS_XY", if has_xy { "1" } else { "0" }.into()),
                    ("NCX_UI_X", x.unwrap_or(0).to_string()),
                    ("NCX_UI_Y", y.unwrap_or(0).to_string()),
                    ("NCX_UI_TEXT", escape_sendkeys_text(text)),
                ],
            )
            .await
        }
        "hotkey" => {
            let keys = args
                .get("keys")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "hotkey requires 'keys' (e.g. 'ctrl+s')".to_string())?;
            let sendkeys = to_sendkeys_chord(keys)?;
            require_ui_approval(ctx, "hotkey", &format!("发送快捷键 {keys:?}")).await?;
            run_powershell_json(
                PS_ACTUATE,
                &[
                    ("NCX_UI_ACTION", "hotkey".into()),
                    ("NCX_UI_X", "0".into()),
                    ("NCX_UI_Y", "0".into()),
                    ("NCX_UI_KEYS", sendkeys),
                ],
            )
            .await
        }
        other => Err(format!("unknown desktop_ui action: {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_windows_and_allow_apps_are_enforced() {
        assert!(is_sensitive_window("1Password", "1password"));
        assert!(is_sensitive_window("Windows 安全中心", "msedge"));
        assert!(!is_sensitive_window("Untitled - Notepad", "notepad"));

        let allow = vec!["notepad".to_string(), "calc.exe".to_string()];
        assert!(app_allowed("notepad", &allow));
        assert!(app_allowed("Calc.EXE", &allow));
        assert!(!app_allowed("msedge", &allow));
    }

    #[test]
    fn uia_matching_prefers_exact_then_substring() {
        let controls = vec![
            UiControlInfo {
                name: "Save As...".into(),
                control_type: "MenuItem".into(),
                automation_id: "menu_save_as".into(),
                center_x: 100,
                center_y: 120,
                left: 80,
                top: 110,
                width: 40,
                height: 20,
            },
            UiControlInfo {
                name: "Save".into(),
                control_type: "Button".into(),
                automation_id: "btn_save".into(),
                center_x: 200,
                center_y: 220,
                left: 180,
                top: 210,
                width: 40,
                height: 20,
            },
        ];
        let exact = match_uia_control(&controls, "save").unwrap();
        assert_eq!(exact.center_x, 200);
        let partial = match_uia_control(&controls, "save as").unwrap();
        assert_eq!(partial.center_x, 100);
    }

    #[test]
    fn hotkey_and_text_escaping_work() {
        assert_eq!(to_sendkeys_chord("ctrl+s").unwrap(), "^s");
        assert_eq!(to_sendkeys_chord("alt+f4").unwrap(), "%{F4}");
        assert_eq!(to_sendkeys_chord("ctrl+shift+enter").unwrap(), "^+{ENTER}");
        assert!(to_sendkeys_chord("ctrl+boguskey").is_err());
        assert_eq!(escape_sendkeys_text("a+b(1)\n"), "a{+}b{(}1{)}{ENTER}");
    }

    #[test]
    fn read_only_classification_separates_inspect_from_actuation() {
        assert!(DesktopUiTool.call_is_read_only(&json!({"action": "list_windows"})));
        assert!(DesktopUiTool.call_is_read_only(&json!({"action": "inspect_window"})));
        assert!(DesktopUiTool.call_is_read_only(&json!({"action": "ground"})));
        assert!(!DesktopUiTool.call_is_read_only(&json!({"action": "click"})));
        assert!(!DesktopUiTool.call_is_read_only(&json!({"action": "ground_and_click"})));
        assert!(!DesktopUiTool.call_is_read_only(&json!({"action": "type_text"})));
    }
}
