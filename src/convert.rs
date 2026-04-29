use serde_json::Value;

use crate::types::Message;

pub fn get_content_string(content: &Option<Value>) -> String {
    match content {
        None => String::new(),
        Some(value) => {
            if let Some(s) = value.as_str() {
                s.to_string()
            } else if let Some(arr) = value.as_array() {
                arr.iter()
                    .filter(|v: &&Value| {
                        v.get("type")
                            .and_then(|t: &Value| t.as_str())
                            .map(|t: &str| t == "text")
                            .unwrap_or(false)
                    })
                    .filter_map(|v: &Value| v.get("text").and_then(|t: &Value| t.as_str()))
                    .map(|s: &str| s.to_string())
                    .collect::<Vec<_>>()
                    .join("")
            } else {
                value.to_string()
            }
        }
    }
}

fn set_content_string(s: String) -> Value {
    Value::String(s)
}

pub fn convert_messages(messages: &[Message], cached_reasoning: Option<&str>) -> Vec<Message> {
    messages
        .iter()
        .map(|msg: &Message| {
            let mut msg = msg.clone();

            msg.content = Some(set_content_string(get_content_string(&msg.content)));

            if let Some(ref mut tool_calls) = msg.tool_calls {
                for tc in tool_calls.iter_mut() {
                    if tc.tool_type.is_none() {
                        tc.tool_type = Some("function".to_string());
                    }
                }
                if msg.role == "assistant" && msg.reasoning_content.is_none() {
                    if let Some(r) = cached_reasoning {
                        if !r.is_empty() {
                            msg.reasoning_content = Some(r.to_string());
                        }
                    } else {
                        msg.reasoning_content = Some(String::new());
                    }
                }
            }

            if msg.role == "function" {
                msg.role = "tool".to_string();
            }

            msg
        })
        .collect()
}

pub fn convert_tool_choice(tool_choice: &Option<Value>) -> Option<Value> {
    match tool_choice {
        None => None,
        Some(value) => {
            if let Some(s) = value.as_str() {
                match s {
                    "auto" | "none" | "required" => Some(Value::String(s.to_string())),
                    _ => Some(Value::String("auto".to_string())),
                }
            } else if value.is_object() {
                Some(Value::String("auto".to_string()))
            } else {
                None
            }
        }
    }
}

pub fn convert_functions_to_tools(functions: &[crate::types::Function]) -> Vec<crate::types::Tool> {
    functions
        .iter()
        .map(|f: &crate::types::Function| crate::types::Tool {
            tool_type: "function".to_string(),
            function: f.clone(),
        })
        .collect()
}
