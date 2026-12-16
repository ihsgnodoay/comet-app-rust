//! 一个串口同一时刻只属于一个会话。

use std::collections::HashMap;

#[derive(Default)]
pub struct PortTable {
    held: HashMap<String, String>,
}

impl PortTable {
    pub fn connect(&mut self, session_id: &str, path: &str) -> Result<(), String> {
        if path.is_empty() {
            return Err("没有选择端口".into());
        }
        if let Some(owner) = self.held.get(path) {
            if owner != session_id {
                return Err(format!("{path} 已被其他会话占用"));
            }
        }
        // 同一会话换端口重连时，释放它原来占用的旧端口。
        self.held
            .retain(|held_path, owner| owner != session_id || held_path == path);
        self.held.insert(path.to_string(), session_id.to_string());
        Ok(())
    }

    pub fn disconnect(&mut self, session_id: &str) {
        self.held.retain(|_, owner| owner != session_id);
    }

    pub fn owner(&self, path: &str) -> Option<&str> {
        self.held.get(path).map(String::as_str)
    }

    pub fn path_of(&self, session_id: &str) -> Option<&str> {
        self.held
            .iter()
            .find(|(_, owner)| owner.as_str() == session_id)
            .map(|(path, _)| path.as_str())
    }
}
