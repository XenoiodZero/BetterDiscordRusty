#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use iced::widget::{button, checkbox, column, container, horizontal_rule, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Size, Task, Theme};
use rd_core::{DataDirMode, DiscordChannel, RdPaths, SafeModeGuard};
use rd_installer_core::{
    discover_discord_installations, install_into_discord, repair_discord_install,
    uninstall_from_discord, DiscordInstall, InjectionState, PayloadArtifacts,
};

fn main() -> iced::Result {
    tracing_subscriber::fmt().with_env_filter("warn").init();

    iced::application(
        "RustyDiscord Installer — Project Phoenix & Electron",
        InstallerApp::update,
        InstallerApp::view,
    )
    .theme(InstallerApp::theme)
    .window_size(Size::new(880.0, 620.0))
    .run_with(InstallerApp::new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallerOperation {
    Install,
    Repair,
    Uninstall,
}

#[derive(Debug, Clone)]
enum Message {
    SelectOperation(InstallerOperation),
    SelectChannelIndex(usize),
    ToggleIsolatedData(bool),
    ImportBetterDiscordData,
    ResetSafeMode,
    RefreshChannels,
    ExecuteSelectedAction,
}

struct InstallerApp {
    installs: Vec<DiscordInstall>,
    selected_idx: Option<usize>,
    operation: InstallerOperation,
    isolated_data: bool,
    status_log: Vec<String>,
}

impl InstallerApp {
    fn new() -> (Self, Task<Message>) {
        let installs = discover_discord_installations();
        let selected_idx = (!installs.is_empty()).then_some(0);
        let initial_msg = if installs.is_empty() {
            "No Discord desktop channels found in standard paths. Install Discord first or use rdcli.".to_string()
        } else {
            format!(
                "Discovered {} Discord installation(s). Auto-detected Phoenix (Rust + GPUI) vs. Electron engines.",
                installs.len()
            )
        };

        (
            Self {
                installs,
                selected_idx,
                operation: InstallerOperation::Install,
                isolated_data: false,
                status_log: vec![initial_msg],
            },
            Task::none(),
        )
    }

    fn theme(&self) -> Theme {
        Theme::custom(
            "Discord Dark".to_string(),
            iced::theme::Palette {
                background: Color::from_rgb8(0x11, 0x12, 0x14),
                text: Color::from_rgb8(0xf2, 0xf3, 0xf5),
                primary: Color::from_rgb8(0x58, 0x65, 0xf2),
                success: Color::from_rgb8(0x23, 0xa5, 0x5a),
                danger: Color::from_rgb8(0xf2, 0x3f, 0x43),
            },
        )
    }

    fn data_mode(&self) -> DataDirMode {
        if self.isolated_data {
            DataDirMode::IsolatedRustyDiscord
        } else {
            DataDirMode::SharedBetterDiscord
        }
    }

    fn push_log(&mut self, msg: impl Into<String>) {
        self.status_log.push(msg.into());
        if self.status_log.len() > 25 {
            self.status_log.remove(0);
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectOperation(op) => {
                self.operation = op;
            }
            Message::SelectChannelIndex(idx) => {
                if idx < self.installs.len() {
                    self.selected_idx = Some(idx);
                }
            }
            Message::ToggleIsolatedData(isolated) => {
                self.isolated_data = isolated;
            }
            Message::RefreshChannels => {
                self.installs = discover_discord_installations();
                self.selected_idx = (!self.installs.is_empty()).then_some(0);
                self.push_log(format!(
                    "Refreshed channels: {} installation(s) detected.",
                    self.installs.len()
                ));
            }
            Message::ImportBetterDiscordData => {
                let channel = self
                    .selected_idx
                    .and_then(|i| self.installs.get(i))
                    .map(|i| i.channel)
                    .unwrap_or(DiscordChannel::Stable);

                match (
                    RdPaths::resolve(DataDirMode::SharedBetterDiscord, channel),
                    RdPaths::resolve(DataDirMode::IsolatedRustyDiscord, channel),
                ) {
                    (Ok(src), Ok(dst)) => match dst.import_from_directory(&src.base_dir) {
                        Ok(count) => self.push_log(format!(
                            "Imported {count} addon/config file(s) from {} into {}.",
                            src.base_dir.display(),
                            dst.base_dir.display()
                        )),
                        Err(e) => self.push_log(format!("Import error: {e}")),
                    },
                    _ => self.push_log("Could not resolve OS AppData directories."),
                }
            }
            Message::ResetSafeMode => {
                let channel = self
                    .selected_idx
                    .and_then(|i| self.installs.get(i))
                    .map(|i| i.channel)
                    .unwrap_or(DiscordChannel::Stable);
                if let Ok(paths) = RdPaths::resolve(self.data_mode(), channel) {
                    match SafeModeGuard::new(paths.engine_state_file).reset_safe_mode() {
                        Ok(()) => self.push_log("Safe Mode crash counter reset to healthy."),
                        Err(e) => self.push_log(format!("Failed to reset Safe Mode: {e}")),
                    }
                }
            }
            Message::ExecuteSelectedAction => {
                let Some(idx) = self.selected_idx else {
                    self.push_log("Please select a Discord channel first.");
                    return Task::none();
                };
                let Some(target) = self.installs.get(idx).cloned() else {
                    return Task::none();
                };
                let artifacts = PayloadArtifacts {
                    data_mode: self.data_mode(),
                    ..Default::default()
                };

                let result = match self.operation {
                    InstallerOperation::Install => {
                        install_into_discord(&target, &artifacts).map(|o| o.summary)
                    }
                    InstallerOperation::Repair => {
                        repair_discord_install(&target, &artifacts).map(|o| o.summary)
                    }
                    InstallerOperation::Uninstall => uninstall_from_discord(&target),
                };

                match result {
                    Ok(summary) => {
                        self.push_log(format!("[SUCCESS] {summary}"));
                        self.installs = discover_discord_installations();
                    }
                    Err(err) => {
                        self.push_log(format!("[ERROR] {err}"));
                    }
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let header = column![
            text("RustyDiscord").size(28),
            text("Native Rust rebuild of BetterDiscord — supporting Project Phoenix (Rust + GPUI) & Electron")
                .size(14)
                .color(Color::from_rgb8(0xb5, 0xba, 0xc1)),
        ]
        .spacing(4);

        let op_buttons = row![
            operation_tab(
                "Install",
                self.operation == InstallerOperation::Install,
                InstallerOperation::Install
            ),
            operation_tab(
                "Repair",
                self.operation == InstallerOperation::Repair,
                InstallerOperation::Repair
            ),
            operation_tab(
                "Uninstall",
                self.operation == InstallerOperation::Uninstall,
                InstallerOperation::Uninstall
            ),
            button(text("Refresh Channels").size(14))
                .padding([8, 14])
                .on_press(Message::RefreshChannels),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let mut channel_cards = column![].spacing(8);
        if self.installs.is_empty() {
            channel_cards = channel_cards.push(
                container(
                    text("No Discord desktop installations were found on this machine.")
                        .color(Color::from_rgb8(0xda, 0x9b, 0x28)),
                )
                .padding(14)
                .width(Length::Fill)
                .style(card_box_style(false)),
            );
        } else {
            for (idx, inst) in self.installs.iter().enumerate() {
                let is_selected = self.selected_idx == Some(idx);
                let engine_color = if inst.runtime.is_phoenix() {
                    Color::from_rgb8(0xf4, 0x7b, 0x67)
                } else {
                    Color::from_rgb8(0x58, 0x65, 0xf2)
                };
                let state_color = match inst.state {
                    InjectionState::InjectedRustyDiscord => Color::from_rgb8(0x23, 0xa5, 0x5a),
                    InjectionState::InjectedLegacyBetterDiscord => {
                        Color::from_rgb8(0xf0, 0xb2, 0x32)
                    }
                    InjectionState::Clean => Color::from_rgb8(0x94, 0x9b, 0xa4),
                };

                let card_body = column![
                    row![
                        text(format!(
                            "{} (v{})",
                            inst.channel.display_name(),
                            inst.version
                        ))
                        .size(17),
                        text(format!("  [{}]", inst.runtime.badge_label()))
                            .size(13)
                            .color(engine_color),
                        text(format!("  •  {}", inst.state.label()))
                            .size(13)
                            .color(state_color),
                    ]
                    .align_y(Alignment::Center),
                    text(inst.app_dir.display().to_string())
                        .size(12)
                        .color(Color::from_rgb8(0x80, 0x84, 0x8e)),
                ]
                .spacing(4);

                let card = button(card_body)
                    .width(Length::Fill)
                    .padding(12)
                    .style(move |_theme, _status| button::Style {
                        background: Some(Background::Color(if is_selected {
                            Color::from_rgb8(0x2b, 0x2d, 0x31)
                        } else {
                            Color::from_rgb8(0x1e, 0x1f, 0x22)
                        })),
                        text_color: Color::from_rgb8(0xf2, 0xf3, 0xf5),
                        border: Border {
                            color: if is_selected {
                                Color::from_rgb8(0x58, 0x65, 0xf2)
                            } else {
                                Color::from_rgb8(0x2e, 0x30, 0x35)
                            },
                            width: if is_selected { 2.0 } else { 1.0 },
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    })
                    .on_press(Message::SelectChannelIndex(idx));

                channel_cards = channel_cards.push(card);
            }
        }

        let mut settings_row = row![
            checkbox(
                "Use isolated %APPDATA%/RustyDiscord folder (default shares %APPDATA%/BetterDiscord)",
                self.isolated_data
            )
            .on_toggle(Message::ToggleIsolatedData)
            .size(16)
            .text_size(13),
            button(text("Reset Safe Mode").size(13))
                .padding([6, 12])
                .on_press(Message::ResetSafeMode),
        ]
        .spacing(14)
        .align_y(Alignment::Center);

        if self.isolated_data {
            settings_row = settings_row.push(
                button(text("Import from BetterDiscord").size(13))
                    .padding([6, 12])
                    .on_press(Message::ImportBetterDiscordData),
            );
        }

        let action_label = match self.operation {
            InstallerOperation::Install => "Install RustyDiscord",
            InstallerOperation::Repair => "Repair RustyDiscord",
            InstallerOperation::Uninstall => "Uninstall RustyDiscord",
        };

        let log_lines = self
            .status_log
            .iter()
            .fold(column![].spacing(4), |col, line| {
                col.push(
                    text(line)
                        .size(12)
                        .color(Color::from_rgb8(0xb5, 0xba, 0xc1)),
                )
            });

        let log_panel = container(scrollable(log_lines).height(Length::Fixed(110.0)))
            .padding(10)
            .width(Length::Fill)
            .style(card_box_style(false));

        let primary_cta = button(text(action_label).size(16))
            .padding([12, 24])
            .on_press(Message::ExecuteSelectedAction);

        let content = column![
            header,
            horizontal_rule(1),
            text("1. Choose Action").size(15),
            op_buttons,
            text("2. Select Target Discord Installation").size(15),
            scrollable(channel_cards).height(Length::Fill),
            settings_row,
            log_panel,
            row![primary_cta].align_y(Alignment::Center),
        ]
        .spacing(12)
        .padding(22)
        .height(Length::Fill);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn operation_tab<'a>(
    label: &'a str,
    active: bool,
    op: InstallerOperation,
) -> iced::widget::Button<'a, Message> {
    button(text(label).size(14))
        .padding([8, 18])
        .style(move |_theme, _status| button::Style {
            background: Some(Background::Color(if active {
                Color::from_rgb8(0x58, 0x65, 0xf2)
            } else {
                Color::from_rgb8(0x2b, 0x2d, 0x31)
            })),
            text_color: Color::WHITE,
            border: Border {
                color: Color::from_rgb8(0x58, 0x65, 0xf2),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .on_press(Message::SelectOperation(op))
}

fn card_box_style(highlighted: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgb8(0x1e, 0x1f, 0x22))),
        border: Border {
            color: if highlighted {
                Color::from_rgb8(0x58, 0x65, 0xf2)
            } else {
                Color::from_rgb8(0x2e, 0x30, 0x35)
            },
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}
