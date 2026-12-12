use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlayTab {
    #[default]
    Plugins,
    Themes,
    CustomCss,
    Diagnostics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayToast {
    pub source: String,
    pub message: String,
    pub kind: String,
    pub remaining_ms: u32,
}

/// State machine driving RustyDiscord's in-client Project Phoenix settings drawer (`Ctrl+Shift+B`)
/// and on-screen toast queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayUiState {
    pub drawer_open: bool,
    pub active_tab: OverlayTab,
    pub search_query: String,
    pub custom_css_enabled: bool,
    pub safe_mode_banner: bool,
    pub active_toasts: Vec<OverlayToast>,
}

impl Default for OverlayUiState {
    fn default() -> Self {
        Self {
            drawer_open: false,
            active_tab: OverlayTab::Plugins,
            search_query: String::new(),
            custom_css_enabled: true,
            safe_mode_banner: false,
            active_toasts: Vec::new(),
        }
    }
}

impl OverlayUiState {
    pub fn toggle_drawer(&mut self) -> bool {
        self.drawer_open = !self.drawer_open;
        self.drawer_open
    }

    pub fn push_toast(
        &mut self,
        source: impl Into<String>,
        message: impl Into<String>,
        kind: impl Into<String>,
    ) {
        self.active_toasts.push(OverlayToast {
            source: source.into(),
            message: message.into(),
            kind: kind.into(),
            remaining_ms: 3_500,
        });
    }

    /// Advances toast timers by `delta_ms` and expires finished notifications.
    pub fn tick_toasts(&mut self, delta_ms: u32) {
        for toast in &mut self.active_toasts {
            toast.remaining_ms = toast.remaining_ms.saturating_sub(delta_ms);
        }
        self.active_toasts.retain(|t| t.remaining_ms > 0);
    }
}
