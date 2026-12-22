//! The action model: what the agent may do, how risky it is, and how model
//! output is parsed into it.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::frame::Point;
use crate::keys;

/// How much harm an action could do if it is wrong. Ordered from least to most severe.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Moving around the interface without changing anything.
    #[default]
    Navigate,
    /// Changing document or field content in a way that is usually undoable.
    Edit,
    /// Sending a message, email, post or form.
    Send,
    /// Spending money or committing to a transaction.
    Purchase,
    /// Removing data in a way that is hard to undo.
    Delete,
    /// Changing system settings, installing software, running commands.
    System,
    /// Touching passwords, keys or payment details.
    Credentials,
}

impl Risk {
    pub const ALL: [Risk; 7] = [
        Risk::Navigate,
        Risk::Edit,
        Risk::Send,
        Risk::Purchase,
        Risk::Delete,
        Risk::System,
        Risk::Credentials,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Risk::Navigate => "navigate",
            Risk::Edit => "edit",
            Risk::Send => "send",
            Risk::Purchase => "purchase",
            Risk::Delete => "delete",
            Risk::System => "system",
            Risk::Credentials => "credentials",
        }
    }

    /// Wording for confirmation cards.
    pub fn title(self) -> &'static str {
        match self {
            Risk::Navigate => "About to navigate",
            Risk::Edit => "About to change content",
            Risk::Send => "About to send something",
            Risk::Purchase => "About to buy something",
            Risk::Delete => "About to delete something",
            Risk::System => "About to change the system",
            Risk::Credentials => "About to touch credentials",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Risk::Navigate => "This only moves around the interface.",
            Risk::Edit => "This changes content. Most apps can undo it.",
            Risk::Send => "This leaves the computer: a message, email, post or form.",
            Risk::Purchase => "This commits money or an order.",
            Risk::Delete => "This removes data and may be impossible to undo.",
            Risk::System => "This changes settings, installs software or runs a command.",
            Risk::Credentials => "This involves a password, key or payment details.",
        }
    }
}

impl fmt::Display for Risk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ZoomDirection {
    #[default]
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Box,
    Circle,
    Arrow,
}

/// One thing the agent wants to do. State-changing variants may carry a
/// self-declared `risk`, which the policy engine treats as a floor, never as a ceiling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
        #[serde(default)]
        risk: Option<Risk>,
    },
    DoubleClick {
        x: i32,
        y: i32,
        #[serde(default)]
        risk: Option<Risk>,
    },
    Move {
        x: i32,
        y: i32,
    },
    Drag {
        from: Point,
        to: Point,
        #[serde(default)]
        risk: Option<Risk>,
    },
    Type {
        text: String,
        #[serde(default)]
        risk: Option<Risk>,
    },
    Key {
        combo: String,
        #[serde(default)]
        risk: Option<Risk>,
    },
    Scroll {
        x: i32,
        y: i32,
        /// Wheel steps; negative scrolls up.
        dy: i32,
        #[serde(default)]
        dx: i32,
    },
    Zoom {
        x: i32,
        y: i32,
        #[serde(default)]
        direction: ZoomDirection,
        #[serde(default = "one")]
        steps: u32,
    },
    Wait {
        ms: u32,
    },
    /// A short status line shown to the operator.
    Say {
        text: String,
    },
    Annotate {
        #[serde(default)]
        shape: Shape,
        x: i32,
        y: i32,
        #[serde(default)]
        w: i32,
        #[serde(default)]
        h: i32,
        #[serde(default)]
        label: Option<String>,
    },
    Done {
        #[serde(default)]
        summary: String,
    },
    Ask {
        text: String,
    },
}

fn one() -> u32 {
    1
}

impl Action {
    pub fn click(x: i32, y: i32) -> Action {
        Action::Click {
            x,
            y,
            button: MouseButton::Left,
            risk: None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Action::Done { .. } | Action::Ask { .. })
    }

    /// Whether the action changes state in an application.
    pub fn changes_state(&self) -> bool {
        matches!(
            self,
            Action::Click { .. }
                | Action::DoubleClick { .. }
                | Action::Drag { .. }
                | Action::Type { .. }
                | Action::Key { .. }
                | Action::Scroll { .. }
                | Action::Zoom { .. }
        )
    }

    pub fn is_pointer(&self) -> bool {
        matches!(
            self,
            Action::Click { .. }
                | Action::DoubleClick { .. }
                | Action::Drag { .. }
                | Action::Scroll { .. }
                | Action::Zoom { .. }
        )
    }

    pub fn declared_risk(&self) -> Option<Risk> {
        match self {
            Action::Click { risk, .. }
            | Action::DoubleClick { risk, .. }
            | Action::Drag { risk, .. }
            | Action::Type { risk, .. }
            | Action::Key { risk, .. } => *risk,
            _ => None,
        }
    }

    /// The risk the action carries by its shape alone.
    pub fn intrinsic_risk(&self) -> Risk {
        match self {
            Action::Type { .. } | Action::Drag { .. } => Risk::Edit,
            Action::Key { combo, .. } => match keys::parse_combo(combo) {
                Ok(c) => c.implied_risk().unwrap_or(Risk::Navigate),
                Err(_) => Risk::System,
            },
            _ => Risk::Navigate,
        }
    }

    pub fn target(&self) -> Option<Point> {
        match self {
            Action::Click { x, y, .. }
            | Action::DoubleClick { x, y, .. }
            | Action::Move { x, y }
            | Action::Scroll { x, y, .. }
            | Action::Zoom { x, y, .. } => Some(Point::new(*x, *y)),
            Action::Drag { to, .. } => Some(*to),
            _ => None,
        }
    }

    /// The point whose surroundings must still be there when the action runs:
    /// where a click lands, where a drag begins.
    pub fn anchor(&self) -> Option<Point> {
        match self {
            Action::Click { x, y, .. }
            | Action::DoubleClick { x, y, .. }
            | Action::Scroll { x, y, .. }
            | Action::Zoom { x, y, .. } => Some(Point::new(*x, *y)),
            Action::Drag { from, .. } => Some(*from),
            _ => None,
        }
    }

    /// The same action aimed at `at` instead of its anchor. A drag keeps
    /// its length and direction.
    pub fn retargeted(&self, at: Point) -> Action {
        let Some(anchor) = self.anchor() else {
            return self.clone();
        };
        let shift = |p: Point| Point::new(p.x + at.x - anchor.x, p.y + at.y - anchor.y);
        match self {
            Action::Click { button, risk, .. } => Action::Click {
                x: at.x,
                y: at.y,
                button: *button,
                risk: *risk,
            },
            Action::DoubleClick { risk, .. } => Action::DoubleClick {
                x: at.x,
                y: at.y,
                risk: *risk,
            },
            Action::Scroll { dy, dx, .. } => Action::Scroll {
                x: at.x,
                y: at.y,
                dy: *dy,
                dx: *dx,
            },
            Action::Zoom {
                direction, steps, ..
            } => Action::Zoom {
                x: at.x,
                y: at.y,
                direction: *direction,
                steps: *steps,
            },
            Action::Drag { to, risk, .. } => Action::Drag {
                from: at,
                to: shift(*to),
                risk: *risk,
            },
            other => other.clone(),
        }
    }

    /// Kept in model-image bounds.
    pub fn clamp_to(&self, width: i32, height: i32) -> Action {
        let c = |p: Point| Point::new(p.x.clamp(0, width - 1), p.y.clamp(0, height - 1));
        match self {
            Action::Click { x, y, button, risk } => {
                let p = c(Point::new(*x, *y));
                Action::Click {
                    x: p.x,
                    y: p.y,
                    button: *button,
                    risk: *risk,
                }
            }
            Action::DoubleClick { x, y, risk } => {
                let p = c(Point::new(*x, *y));
                Action::DoubleClick {
                    x: p.x,
                    y: p.y,
                    risk: *risk,
                }
            }
            Action::Move { x, y } => {
                let p = c(Point::new(*x, *y));
                Action::Move { x: p.x, y: p.y }
            }
            Action::Drag { from, to, risk } => Action::Drag {
                from: c(*from),
                to: c(*to),
                risk: *risk,
            },
            Action::Scroll { x, y, dy, dx } => {
                let p = c(Point::new(*x, *y));
                Action::Scroll {
                    x: p.x,
                    y: p.y,
                    dy: *dy,
                    dx: *dx,
                }
            }
            Action::Zoom {
                x,
                y,
                direction,
                steps,
            } => {
                let p = c(Point::new(*x, *y));
                Action::Zoom {
                    x: p.x,
                    y: p.y,
                    direction: *direction,
                    steps: *steps,
                }
            }
            other => other.clone(),
        }
    }

    /// Plain description used on confirmation cards and in the audit trail.
    pub fn describe(&self) -> String {
        match self {
            Action::Click { x, y, button, .. } => match button {
                MouseButton::Left => format!("click at ({x}, {y})"),
                MouseButton::Right => format!("right-click at ({x}, {y})"),
                MouseButton::Middle => format!("middle-click at ({x}, {y})"),
            },
            Action::DoubleClick { x, y, .. } => format!("double-click at ({x}, {y})"),
            Action::Move { x, y } => format!("move the pointer to ({x}, {y})"),
            Action::Drag { from, to, .. } => {
                format!("drag from ({}, {}) to ({}, {})", from.x, from.y, to.x, to.y)
            }
            Action::Type { text, .. } => {
                let t = text.replace('\n', " ");
                if t.chars().count() > 80 {
                    let head: String = t.chars().take(77).collect();
                    format!("type \"{head}...\"")
                } else {
                    format!("type \"{t}\"")
                }
            }
            Action::Key { combo, .. } => format!("press {combo}"),
            Action::Scroll { x, y, dy, dx } => format!("scroll at ({x}, {y}) by ({dx}, {dy})"),
            Action::Zoom { direction, .. } => format!(
                "zoom {}",
                if *direction == ZoomDirection::In {
                    "in"
                } else {
                    "out"
                }
            ),
            Action::Wait { ms } => format!("wait {ms} ms"),
            Action::Say { text } => format!("say \"{text}\""),
            Action::Annotate { label, .. } => match label {
                Some(l) => format!("annotate \"{l}\""),
                None => "annotate".to_string(),
            },
            Action::Done { summary } if summary.trim().is_empty() => "finish".to_string(),
            Action::Done { summary } => format!("finish: {summary}"),
            Action::Ask { text } => format!("ask \"{text}\""),
        }
    }
}

/// One model turn: an optional thought and a list of actions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(default)]
    pub thought: Option<String>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

impl Step {
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ParseError {
    pub message: String,
}

impl ParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

const NUMERIC_KEYS: &[&str] = &["x", "y", "w", "h", "dx", "dy", "steps", "ms"];

/// Parses one model reply into a [Step]. Tolerates code fences, prose around the
/// JSON, floating point coordinates and a bare array of actions.
pub fn parse_step(text: &str) -> Result<Step, ParseError> {
    let json = extract_json(text)?;
    let mut value: serde_json::Value =
        serde_json::from_str(&json).map_err(|e| ParseError::new(format!("invalid JSON: {e}")))?;
    coerce(&mut value);
    if let serde_json::Value::Array(items) = value {
        return Ok(Step {
            thought: None,
            actions: convert_actions(items)?,
        });
    }
    if !value
        .get("actions")
        .is_some_and(|a| a.is_array() || a.is_object() || a.is_string())
        && let Some(inner) = value.get_mut("step")
        && inner.is_object()
    {
        value = inner.take();
    }
    let thought = value
        .get("thought")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let actions = match value.get("actions") {
        Some(serde_json::Value::Array(items)) => convert_actions(items.clone())?,
        Some(serde_json::Value::Object(_)) | Some(serde_json::Value::String(_)) => {
            convert_actions(vec![
                value
                    .get("actions")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            ])?
        }
        Some(other) => {
            return Err(ParseError::new(format!(
                "\"actions\" must be a list, got {other}"
            )));
        }
        None => return Err(ParseError::new("the JSON object has no \"actions\" list")),
    };
    if actions.is_empty() && thought.is_none() {
        return Err(ParseError::new(
            "the step has neither actions nor a thought",
        ));
    }
    Ok(Step { thought, actions })
}

fn convert_actions(items: Vec<serde_json::Value>) -> Result<Vec<Action>, ParseError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            serde_json::Value::String(name) => out.push(simple_action(&name)?),
            mut obj => {
                if let serde_json::Value::Object(map) = &mut obj {
                    alias(map);
                }
                let action: Action = serde_json::from_value(obj)
                    .map_err(|e| ParseError::new(format!("unknown or malformed action: {e}")))?;
                out.push(action);
            }
        }
    }
    Ok(out)
}

fn simple_action(name: &str) -> Result<Action, ParseError> {
    let mut obj = serde_json::Map::new();
    obj.insert(
        "do".into(),
        serde_json::Value::String(name.trim().to_string()),
    );
    alias(&mut obj);
    serde_json::from_value(serde_json::Value::Object(obj))
        .map_err(|_| ParseError::new(format!("unknown action \"{name}\"")))
}

fn alias(value: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(current) = value.get("do").and_then(|v| v.as_str()).map(str::to_string) else {
        return;
    };
    let d = current.trim().to_ascii_lowercase().replace('-', "_");
    let shape = match d.as_str() {
        "highlight" | "circle" | "box" | "arrow" | "label" => {
            Some(if d == "label" { "box" } else { d.as_str() })
        }
        _ => None,
    };
    let renamed = match d.as_str() {
        "doubleclick" | "dblclick" => "double_click".to_string(),
        "type_text" | "typetext" | "text" | "write" => "type".to_string(),
        "press" | "hotkey" | "keypress" | "keypresses" | "shortcut" => "key".to_string(),
        "highlight" | "circle" | "box" | "arrow" | "label" => "annotate".to_string(),
        "end" | "complete" | "finish" => "done".to_string(),
        "question" => "ask".to_string(),
        "zoom_in" | "zoomin" => {
            value.insert("direction".into(), serde_json::Value::String("in".into()));
            "zoom".to_string()
        }
        "zoom_out" | "zoomout" => {
            value.insert("direction".into(), serde_json::Value::String("out".into()));
            "zoom".to_string()
        }
        other => other.to_string(),
    };
    value.insert("do".into(), serde_json::Value::String(renamed));
    if let Some(shape) = shape {
        value
            .entry("shape")
            .or_insert_with(|| serde_json::Value::String(shape.to_string()));
    }
    if let Some(button) = value
        .get("button")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    {
        let lower = button.trim().to_ascii_lowercase();
        let mapped = match lower.as_str() {
            "primary" | "1" => "left",
            "secondary" | "2" | "context" => "right",
            "auxiliary" | "3" => "middle",
            other => other,
        };
        value.insert(
            "button".into(),
            serde_json::Value::String(mapped.to_string()),
        );
    }
}

pub(crate) fn extract_json(text: &str) -> Result<String, ParseError> {
    let fenced = {
        let mut inside = false;
        let mut buf = String::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                if inside {
                    break;
                }
                inside = true;
                continue;
            }
            if inside {
                buf.push_str(line);
                buf.push('\n');
            }
        }
        buf
    };
    for candidate in [&fenced, text].into_iter().filter(|c| !c.trim().is_empty()) {
        if let Some(start) = candidate.find(['{', '['])
            && let Some(end) = matching_end(candidate, start)
        {
            return Ok(candidate[start..=end].to_string());
        }
    }
    Err(ParseError::new(
        "no JSON object or array found in the reply",
    ))
}

/// Index of the bracket that closes the one at `start`, ignoring brackets inside strings.
fn matching_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in text.as_bytes().iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn coerce(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if NUMERIC_KEYS.contains(&k.as_str()) {
                    let parsed: Option<i64> = match v {
                        serde_json::Value::Number(n) => n.as_f64().map(|f| f.round() as i64),
                        serde_json::Value::String(s) => s
                            .trim()
                            .parse::<i64>()
                            .ok()
                            .or_else(|| s.trim().parse::<f64>().ok().map(|f| f.round() as i64)),
                        _ => None,
                    };
                    if let Some(i) = parsed {
                        *v = serde_json::Value::Number(serde_json::Number::from(i));
                    }
                }
                coerce(v);
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(coerce),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_step() {
        let step = parse_step(
            "```json
{\"thought\":\"Open the menu\",\"actions\":[{\"do\":\"click\",\"x\":10,\"y\":20.0,\"risk\":\"send\"},{\"do\":\"type\",\"text\":\"hi\"},{\"do\":\"key\",\"combo\":\"ctrl+s\"},{\"do\":\"done\",\"summary\":\"ok\"}]}
```",
        )
        .unwrap();
        assert_eq!(step.thought.as_deref(), Some("Open the menu"));
        assert_eq!(step.actions.len(), 4);
        assert_eq!(step.actions[0].declared_risk(), Some(Risk::Send));
        assert!(step.actions[3].is_terminal());
    }

    #[test]
    fn tolerates_bare_arrays_and_aliases() {
        let step = parse_step("Sure! [{\"do\":\"doubleclick\",\"x\":5,\"y\":\"7\"},{\"do\":\"press\",\"combo\":\"Escape\"}]").unwrap();
        assert!(matches!(
            step.actions[0],
            Action::DoubleClick { x: 5, y: 7, .. }
        ));
        assert!(matches!(&step.actions[1], Action::Key { combo, .. } if combo == "Escape"));
    }

    #[test]
    fn braces_inside_strings_do_not_confuse_extraction() {
        let step = parse_step(r#"{"actions":[{"do":"type","text":"a } ] { [ < quote"}]}"#).unwrap();
        assert!(
            matches!(&step.actions[0], Action::Type { text, .. } if text == r#"a } ] { [ < quote"#),
            "{:?}",
            step.actions[0]
        );
        let step = parse_step("prefix {\"thought\": \"x }\", \"actions\": [{\"do\": \"say\", \"text\": \"} ]\"}]} suffix").unwrap();
        assert_eq!(step.actions.len(), 1);
    }

    #[test]
    fn reports_errors_clearly() {
        assert!(parse_step("no json here").is_err());
        assert!(parse_step("{\"thought\":\"x\"}").is_err());
        let err = parse_step("[{\"do\":\"fly\"}]").unwrap_err();
        assert!(err.to_string().contains("unknown or malformed"), "{err}");
    }

    #[test]
    fn risk_and_clamping_helpers() {
        assert!(Risk::Send > Risk::Edit);
        assert_eq!(
            Action::Type {
                text: "x".into(),
                risk: None
            }
            .intrinsic_risk(),
            Risk::Edit
        );
        assert_eq!(
            Action::Key {
                combo: "shift+delete".into(),
                risk: None
            }
            .intrinsic_risk(),
            Risk::Delete
        );
        let a = Action::click(5000, -3).clamp_to(100, 50);
        assert!(matches!(a, Action::Click { x: 99, y: 0, .. }));
        assert_eq!(Action::click(1, 2).describe(), "click at (1, 2)");
    }
}
