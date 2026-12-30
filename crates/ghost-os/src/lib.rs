//! Compact accessibility state and a macOS desktop adapter.
use anyhow::{ensure, Result};
use serde::Serialize;

/// A bounded accessibility subtree. No screenshots or text-field values.
#[derive(Debug, Clone, Serialize)]
pub struct UiNode {
    /// Native role.
    #[serde(rename = "r")]
    pub role: String,
    /// Accessible title.
    #[serde(rename = "t", skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Screen x, y, width and height in points, if available.
    #[serde(rename = "b", skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[i32; 4]>,
    /// Whether enabled.
    #[serde(rename = "e")]
    pub enabled: bool,
    /// Supported accessibility actions.
    #[serde(rename = "a", skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// Descendant elements.
    #[serde(rename = "c", skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiNode>,
}
impl UiNode {
    /// Serialize without whitespace and omit empty fields.
    pub fn compact(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
}
/// System adapter interface.
pub trait UiPerception {
    /// Inspect the focused application's accessibility tree.
    fn tree(&self) -> Result<UiNode>;
    /// Invoke AXPress by title.
    fn click(&self, title: &str) -> Result<()>;
    /// Set the focused field's value.
    fn type_text(&self, text: &str) -> Result<()>;
    /// Bring an application to the foreground.
    fn focus(&self, app: &str) -> Result<()>;
}
/// Native desktop backend.
#[derive(Default)]
pub struct Desktop {
    app: Option<&'static str>,
}
impl Desktop {
    /// Bind an explicit system application. Without a selection all desktop operations are denied.
    pub fn new(target: Option<&str>) -> Result<Self> {
        let app = match target {
            Some("TextEdit") => Some("TextEdit"),
            Some("Calculator") => Some("Calculator"),
            None => None,
            _ => anyhow::bail!("only TextEdit and Calculator may be selected"),
        };
        Ok(Self { app })
    }
    /// Verify the selected target before obtaining a checkpoint or invoking AX.
    pub fn require(&self, requested: Option<&str>) -> Result<&'static str> {
        let name = self.app.ok_or_else(|| {
            anyhow::anyhow!("desktop access disabled, set --allow-app to an approved target")
        })?;
        ensure!(
            requested.is_none_or(|r| r == name),
            "unapproved application"
        );
        Ok(name)
    }
    /// Check both the selected target and backend before taking a checkpoint.
    pub fn preflight(&self, requested: Option<&str>) -> Result<()> {
        self.require(requested)?;
        ensure!(cfg!(target_os = "macos"), "Accessibility requires macOS");
        Ok(())
    }
}
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
impl UiPerception for Desktop {
    fn tree(&self) -> Result<UiNode> {
        self.require(None)?;
        anyhow::bail!("Accessibility requires macOS")
    }
    fn click(&self, _: &str) -> Result<()> {
        self.preflight(None)
    }
    fn type_text(&self, _: &str) -> Result<()> {
        self.preflight(None)
    }
    fn focus(&self, app: &str) -> Result<()> {
        self.preflight(Some(app))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deny_by_default_and_pin_exact_app() -> Result<()> {
        assert!(Desktop::default().require(None).is_err());
        for blocked in [
            "Safari",
            "Terminal",
            "Keychain Access",
            "Mail",
            "/tmp/TextEdit",
            "TextEdit.app",
            "Passwords",
        ] {
            assert!(Desktop::new(Some(blocked)).is_err())
        }
        let selected = Desktop::new(Some("TextEdit"))?;
        assert!(selected.require(Some("Calculator")).is_err());
        assert_eq!(selected.require(None)?, "TextEdit");
        Ok(())
    }
    #[test]
    fn compact_fields_preserve_unicode_without_empty_arrays() -> Result<()> {
        let node = UiNode {
            role: "AXButton".into(),
            title: "Lưu".into(),
            bounds: Some([1, 2, 3, 4]),
            enabled: true,
            actions: vec!["AXPress".into()],
            children: vec![],
        };
        let value: serde_json::Value = serde_json::from_slice(&node.compact()?)?;
        assert_eq!(
            value,
            serde_json::json!({"r":"AXButton","t":"Lưu","b":[1,2,3,4],"e":true,"a":["AXPress"]})
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod fixture;
#[cfg(target_os = "macos")]
pub use fixture::verify_fixture;
