use rd_plugin_sdk::prelude::*;

#[rd_plugin(
    name = "HelloRustyDiscord",
    author = "RustyDiscord Team",
    version = "0.1.0",
    description = "Reference sandboxed Rust/Wasm plugin running on both Project Phoenix (GPUI) and Electron",
    permissions = ["storage", "ui:toast"]
)]
#[derive(Default)]
pub struct HelloRustyDiscord;

impl RustyPlugin for HelloRustyDiscord {
    fn on_start(&mut self, ctx: &PluginContext) -> PluginResult<()> {
        let count = ctx.data_load::<u64>("activations")?.unwrap_or(0) + 1;
        ctx.data_save("activations", &count)?;
        ctx.log_info(&format!("Activated {count} time(s)"));
        ctx.show_toast(
            &format!("HelloRustyDiscord active (launch #{count})"),
            ToastKind::Success,
        );
        Ok(())
    }

    fn on_stop(&mut self, ctx: &PluginContext) -> PluginResult<()> {
        ctx.log_info("HelloRustyDiscord unloaded cleanly.");
        Ok(())
    }

    fn settings_schema(&self) -> SettingsSchema {
        SettingsSchema::new()
            .add_switch("toast_on_boot", "Show Startup Toast", true)
            .add_text("custom_prefix", "Log Prefix", "[RustyDiscord]")
    }
}
