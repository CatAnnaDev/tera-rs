use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use iced::widget::{button, canvas, checkbox, column, container, row, scrollable, text, text_input, Space};
use iced::{alignment, Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Size, Subscription, Task, Theme, Vector};

use crate::tui::{sanitize, sanitize_snapshot, LogKind, Snapshot, UiEvent, QUIT_SENTINEL};

const CHAT_TAIL: usize = 400;
const LOG_TAIL: usize = 400;
const PACKET_TAIL: usize = 500;
const PACKET_CAP: usize = 12000;

mod pal {
    use iced::Color;
    const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
    }
    pub const BG: Color = rgb(0x0e, 0x12, 0x17);
    pub const PANEL: Color = rgb(0x17, 0x1e, 0x27);
    pub const PANEL2: Color = rgb(0x1e, 0x27, 0x32);
    pub const BORDER: Color = rgb(0x2a, 0x34, 0x41);
    pub const TEXT: Color = rgb(0xdc, 0xe2, 0xec);
    pub const DIM: Color = rgb(0x9a, 0xa4, 0xb2);
    pub const MUTED: Color = rgb(0x66, 0x70, 0x7e);
    pub const ACCENT: Color = rgb(0x5a, 0xdc, 0xcb);
    pub const ACCENT2: Color = rgb(0xc9, 0x8b, 0xff);
    pub const GOOD: Color = rgb(0x6c, 0xd6, 0x7a);
    pub const WARN: Color = rgb(0xf2, 0xc3, 0x4e);
    pub const BAD: Color = rgb(0xef, 0x6a, 0x6a);
    pub const NET_IN: Color = rgb(0x6f, 0xb3, 0xff);
    pub const NET_OUT: Color = rgb(0xf2, 0xa6, 0x5e);
}

fn kind_color(kind: LogKind) -> Color {
    match kind {
        LogKind::Info => pal::DIM,
        LogKind::Auto => pal::ACCENT,
        LogKind::Gm => pal::BAD,
        LogKind::Boss => pal::ACCENT2,
        LogKind::Ping => pal::WARN,
        LogKind::Death => pal::BAD,
        LogKind::Watch => pal::NET_IN,
        LogKind::Zone => pal::NET_IN,
        LogKind::Parcel => pal::GOOD,
    }
}

fn channel_label(channel: u32) -> (&'static str, Color) {
    match channel {
        1 => ("party", pal::ACCENT),
        2 => ("guild", pal::GOOD),
        3 => ("area", pal::WARN),
        21 | 25 => ("notice", pal::ACCENT2),
        11..=18 => ("whisper", Color::from_rgb(0.88, 0.56, 0.88)),
        _ => ("say", pal::TEXT),
    }
}

fn clock_now() -> String {
    let epoch = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let offset = std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|raw| parse_offset(raw.trim()))
        .unwrap_or(0);
    let day = (epoch + offset).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", day / 3600, (day % 3600) / 60, day % 60)
}

fn parse_offset(value: &str) -> Option<i64> {
    if value.len() < 5 {
        return None;
    }
    let sign = if value.starts_with('-') { -1 } else { 1 };
    let hours: i64 = value.get(1..3)?.parse().ok()?;
    let minutes: i64 = value.get(3..5)?.parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

fn fmt_rate(bytes: f64) -> String {
    if bytes >= 1_000_000.0 {
        format!("{:.1}M", bytes / 1_000_000.0)
    } else if bytes >= 1000.0 {
        format!("{:.1}k", bytes / 1000.0)
    } else {
        format!("{:.0}", bytes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Chat,
    Logs,
    Packets,
    Builder,
    Map,
    World,
    Bag,
    Network,
    Config,
}

#[derive(Debug, Clone)]
enum Message {
    Chat { channel: u32, author: String, text: String },
    Log { kind: LogKind, text: String },
    State(Box<Snapshot>),
    Packet { incoming: bool, opcode: u16, name: String, len: u32 },
    Quit,
    Tab(Tab),
    Input(String),
    Submit,
    Cmd(String),
    Select(String),
    ClearSelect,
    Whisper(String),
    LogFilter(Option<LogKind>),
    PacketsPause,
    PacketsClear,
    BuilderOp(String),
    BuilderHex(String),
    BuilderStamp(bool),
    BuilderSend,
    BuilderFill(String),
    ConfigReload,
    ConfigSave,
    ConfigBool(usize, bool),
    ConfigText(usize, String),
}

struct ChatLine {
    when: String,
    label: &'static str,
    color: Color,
    author: String,
    text: String,
}

struct LogLine {
    when: String,
    kind: LogKind,
    text: String,
}

struct PacketRow {
    seq: u64,
    incoming: bool,
    opcode: u16,
    name: String,
    len: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum FieldKind {
    Bool,
    Int,
    Float,
    Text,
    Other,
}

struct ConfigField {
    key: String,
    kind: FieldKind,
    boolean: bool,
    text: String,
}

struct App {
    input_tx: Sender<String>,
    events: async_channel::Receiver<Message>,
    chat: VecDeque<ChatLine>,
    logs: VecDeque<LogLine>,
    alerts: VecDeque<LogLine>,
    packets: VecDeque<PacketRow>,
    packet_seq: u64,
    packets_in: u64,
    packets_out: u64,
    packets_paused: bool,
    snapshot: Snapshot,
    input: String,
    tab: Tab,
    log_filter: Option<LogKind>,
    selected: Option<String>,
    builder_op: String,
    builder_hex: String,
    builder_stamp: bool,
    builder_status: String,
    config_path: Option<PathBuf>,
    config_fields: Vec<ConfigField>,
    config_status: String,
}

impl App {
    fn send(&self, line: String) {
        let _ = self.input_tx.send(line);
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Chat { channel, author, text } => {
                let (label, color) = channel_label(channel);
                self.chat.push_back(ChatLine { when: clock_now(), label, color, author: sanitize(&author), text: sanitize(&text) });
                while self.chat.len() > CHAT_TAIL * 3 {
                    self.chat.pop_front();
                }
            }
            Message::Log { kind, text } => {
                let when = clock_now();
                let text = sanitize(&text);
                if matches!(kind, LogKind::Gm | LogKind::Boss | LogKind::Ping | LogKind::Death | LogKind::Watch | LogKind::Zone) {
                    self.alerts.push_back(LogLine { when: when.clone(), kind, text: text.clone() });
                    while self.alerts.len() > 300 {
                        self.alerts.pop_front();
                    }
                }
                self.logs.push_back(LogLine { when, kind, text });
                while self.logs.len() > LOG_TAIL * 3 {
                    self.logs.pop_front();
                }
            }
            Message::State(mut next) => {
                sanitize_snapshot(&mut next);
                self.snapshot = *next;
            }
            Message::Packet { incoming, opcode, name, len } => {
                if incoming {
                    self.packets_in += 1;
                } else {
                    self.packets_out += 1;
                }
                if !self.packets_paused {
                    self.packet_seq += 1;
                    self.packets.push_back(PacketRow { seq: self.packet_seq, incoming, opcode, name: sanitize(&name), len });
                    while self.packets.len() > PACKET_CAP {
                        self.packets.pop_front();
                    }
                }
            }
            Message::Quit => return iced::window::get_latest().and_then(iced::window::close),
            Message::Tab(tab) => {
                self.tab = tab;
                if tab == Tab::Config && self.config_fields.is_empty() {
                    self.load_config();
                }
            }
            Message::Input(value) => self.input = value,
            Message::Submit => {
                let line = std::mem::take(&mut self.input).trim().to_string();
                if !line.is_empty() {
                    self.send(line);
                }
            }
            Message::Cmd(cmd) => self.send(format!("@{cmd}")),
            Message::Select(name) => self.selected = Some(name),
            Message::ClearSelect => self.selected = None,
            Message::Whisper(name) => {
                self.input = format!("@pm {name} ");
            }
            Message::LogFilter(filter) => self.log_filter = filter,
            Message::PacketsPause => self.packets_paused = !self.packets_paused,
            Message::PacketsClear => self.packets.clear(),
            Message::BuilderOp(value) => self.builder_op = value,
            Message::BuilderHex(value) => self.builder_hex = value,
            Message::BuilderStamp(value) => self.builder_stamp = value,
            Message::BuilderFill(name) => self.builder_op = name,
            Message::BuilderSend => {
                let op = self.builder_op.trim().to_string();
                if op.is_empty() {
                    self.builder_status = "opcode required".to_string();
                } else {
                    let payload: String = self.builder_hex.chars().filter(|c| !c.is_whitespace()).collect();
                    let hex = if self.builder_stamp { format!("0000000000000000{payload}") } else { payload };
                    self.send(format!("@raw {op} {hex}"));
                    self.builder_status = format!("sent {op} ({} hex chars{}) - see logs/packets", hex.len(), if self.builder_stamp { ", 8B stamp" } else { "" });
                }
            }
            Message::ConfigReload => self.load_config(),
            Message::ConfigSave => self.save_config(),
            Message::ConfigBool(i, value) => {
                if let Some(field) = self.config_fields.get_mut(i) {
                    field.boolean = value;
                }
            }
            Message::ConfigText(i, value) => {
                if let Some(field) = self.config_fields.get_mut(i) {
                    field.text = value;
                }
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with_id("tera-bot-events", self.events.clone())
    }

    fn theme(&self) -> Theme {
        Theme::custom(
            "tera".to_string(),
            iced::theme::Palette {
                background: pal::BG,
                text: pal::TEXT,
                primary: pal::ACCENT,
                success: pal::GOOD,
                danger: pal::BAD,
            },
        )
    }

    fn load_config(&mut self) {
        self.config_fields.clear();
        let Some(path) = self.config_path.clone() else {
            self.config_status = "no config file (run with --config)".to_string();
            return;
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) => {
                self.config_status = format!("read failed: {err}");
                return;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(err) => {
                self.config_status = format!("invalid JSON: {err}");
                return;
            }
        };
        let serde_json::Value::Object(map) = value else {
            self.config_status = "config is not a JSON object".to_string();
            return;
        };
        for (key, val) in map {
            let field = match val {
                serde_json::Value::Bool(b) => ConfigField { key, kind: FieldKind::Bool, boolean: b, text: String::new() },
                serde_json::Value::Number(n) if n.is_i64() => ConfigField { key, kind: FieldKind::Int, boolean: false, text: n.to_string() },
                serde_json::Value::Number(n) => ConfigField { key, kind: FieldKind::Float, boolean: false, text: n.to_string() },
                serde_json::Value::String(s) => ConfigField { key, kind: FieldKind::Text, boolean: false, text: s },
                other => ConfigField { key, kind: FieldKind::Other, boolean: false, text: other.to_string() },
            };
            self.config_fields.push(field);
        }
        self.config_fields.sort_by(|a, b| a.key.cmp(&b.key));
        self.config_status = format!("{} fields loaded", self.config_fields.len());
    }

    fn save_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            self.config_status = "nothing to save".to_string();
            return;
        };
        let mut map = serde_json::Map::new();
        for field in &self.config_fields {
            let value = match field.kind {
                FieldKind::Bool => serde_json::Value::Bool(field.boolean),
                FieldKind::Int => field.text.trim().parse::<i64>().map(|i| serde_json::Value::Number(i.into())).unwrap_or(serde_json::Value::Null),
                FieldKind::Float => field.text.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null),
                FieldKind::Text => serde_json::Value::String(field.text.clone()),
                FieldKind::Other => serde_json::from_str(&field.text).unwrap_or(serde_json::Value::Null),
            };
            map.insert(field.key.clone(), value);
        }
        match serde_json::to_string_pretty(&serde_json::Value::Object(map)) {
            Ok(pretty) => match std::fs::write(&path, pretty) {
                Ok(()) => self.config_status = format!("saved to {} (applies on next restart)", path.display()),
                Err(err) => self.config_status = format!("write failed: {err}"),
            },
            Err(err) => self.config_status = format!("serialize failed: {err}"),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let body = row![
            container(self.left_column()).width(Length::Fixed(300.0)).height(Length::Fill),
            container(self.center()).width(Length::Fill).height(Length::Fill),
            container(self.right_column()).width(Length::Fixed(340.0)).height(Length::Fill),
        ]
        .spacing(10);

        let root = column![self.header(), container(body).height(Length::Fill).padding(Padding::from([0, 0])), self.command_bar()]
            .spacing(10);

        container(root)
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_t| container::Style { background: Some(Background::Color(pal::BG)), ..container::Style::default() })
            .into()
    }

    fn header(&self) -> Element<'_, Message> {
        let s = &self.snapshot;
        let identity = if s.name.is_empty() {
            "(offline)".to_string()
        } else if s.class.is_empty() {
            s.name.clone()
        } else {
            format!("{}   {} Lv.{}", s.name, s.class, s.level)
        };
        let ping = match s.ping_rtt {
            Some(rtt) => {
                let c = if s.ping_loss || rtt > 250 { pal::BAD } else if rtt > 120 { pal::WARN } else { pal::GOOD };
                chip(&format!("ping {rtt}ms \u{00b1}{}", s.ping_jitter), c)
            }
            None => chip("ping --", pal::MUTED),
        };
        let mut bar = row![
            text("\u{25c6}").size(22).color(pal::ACCENT),
            text(identity).size(20).color(pal::TEXT),
            chip(if s.server.is_empty() { "tera-bot" } else { &s.server }, pal::ACCENT),
            chip(if s.zone_label.is_empty() { "zone ?" } else { &s.zone_label }, pal::ACCENT2),
            chip(if s.transport_bridge { "ExitLag" } else { "direct" }, if s.transport_bridge && s.exitlag_up { pal::GOOD } else if s.transport_bridge { pal::WARN } else { pal::BAD }),
            ping,
            chip(&format!("\u{2193}{}/s", fmt_rate(s.net_in_rate)), pal::NET_IN),
            chip(&format!("\u{2191}{}/s", fmt_rate(s.net_out_rate)), pal::NET_OUT),
            Space::with_width(Length::Fill),
            text(format!("up {}", s.uptime)).size(14).color(pal::MUTED),
            text(clock_now()).size(14).color(pal::DIM),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if s.gm_near > 0 {
            bar = bar.push(chip(&format!("\u{26a0} GM x{}", s.gm_near), pal::BAD));
        }
        container(bar)
            .padding(Padding::from([10, 14]))
            .width(Length::Fill)
            .style(card_style())
            .into()
    }

    fn command_bar(&self) -> Element<'_, Message> {
        let input = text_input("type a message, or @command (@parcel, @raw C_CHAT ...) - Enter to send", &self.input)
            .on_input(Message::Input)
            .on_submit(Message::Submit)
            .padding(10)
            .size(15);
        container(row![text(">").size(16).color(pal::ACCENT), input].spacing(10).align_y(Alignment::Center))
            .padding(Padding::from([8, 12]))
            .width(Length::Fill)
            .style(card_style())
            .into()
    }

    fn left_column(&self) -> Element<'_, Message> {
        let s = &self.snapshot;
        let mut content = column![self.quick_actions()].spacing(10);

        let mut vitals = column![bar_gauge("HP", s.hp, s.max_hp, pal::GOOD), bar_gauge("MP", s.mp, s.max_mp, pal::NET_IN)].spacing(8);
        vitals = vitals.push(kv("pos", &format!("{:.0}, {:.0}, {:.0}", s.pos_x, s.pos_y, s.pos_z)));
        if !s.auto.is_empty() {
            vitals = vitals.push(kv("auto", &s.auto));
        }
        if !s.guardian.is_empty() {
            vitals = vitals.push(kv("guardian", &s.guardian));
        }
        for quest in &s.guild_quests {
            vitals = vitals.push(text(format!("gq {quest}")).size(13).color(pal::GOOD));
        }
        content = content.push(card("VITALS", vitals.into()));

        let tiles = row![
            tile("kills", &s.farm_kills.to_string(), pal::ACCENT),
            tile("kills/h", &s.farm_kills_hr.to_string(), pal::ACCENT),
            tile("deaths", &s.farm_deaths.to_string(), pal::BAD),
        ]
        .spacing(8);
        let tiles2 = row![
            tile("xp/h", &fmt_rate(s.farm_xp_hr as f64), pal::GOOD),
            tile("level", &format!("{:.0}%", s.farm_level_pct), pal::GOOD),
            tile("money", &fmt_rate(s.money as f64), pal::WARN),
        ]
        .spacing(8);
        let mut farm = column![tiles, tiles2].spacing(8);
        if !s.farm_eta.is_empty() {
            farm = farm.push(kv("eta", &s.farm_eta));
        }
        farm = farm.push(kv("slots", &s.inventory_slots.to_string()));
        content = content.push(card("FARM", farm.into()));

        if !s.members.is_empty() {
            let mut group = column![].spacing(4);
            for m in &s.members {
                let c = if m.dead { pal::BAD } else { pal::GOOD };
                group = group.push(row![text(&m.name).size(13).color(pal::TEXT), Space::with_width(Length::Fill), text(format!("{:.0}%", m.hp_pct)).size(13).color(c)]);
            }
            content = content.push(card("GROUP", group.into()));
        }
        if !s.cooldowns.is_empty() {
            let mut cds = column![].spacing(2);
            for cd in &s.cooldowns {
                cds = cds.push(kv(&cd.name, &format!("{:.1}s", cd.remaining)));
            }
            content = content.push(card("COOLDOWNS", cds.into()));
        }

        scrollable(content).height(Length::Fill).into()
    }

    fn quick_actions(&self) -> Element<'_, Message> {
        let actions = row![
            act_btn("Parcels", Message::Cmd("parcel".into())),
            act_btn("Stop", Message::Cmd("stop".into())),
            act_btn("GQ list", Message::Cmd("gqlist".into())),
            act_btn("GQ start", Message::Cmd("gqstart".into())),
            act_btn("Net CSV", Message::Cmd("netcsv".into())),
        ]
        .spacing(6)
        .wrap();
        let mut content = column![actions].spacing(6);
        if let Some(name) = &self.selected {
            content = content.push(text(format!("target: {name}")).size(13).color(pal::ACCENT));
            let targeted = row![
                act_btn("Greet", Message::Cmd(format!("greet {name}"))),
                act_btn("Follow", Message::Cmd(format!("follow {name}"))),
                act_btn("Come", Message::Cmd(format!("come {name}"))),
                act_btn("Invite", Message::Cmd(format!("invite {name}"))),
                act_btn("Whisper", Message::Whisper(name.clone())),
                act_btn("Clear", Message::ClearSelect),
            ]
            .spacing(6)
            .wrap();
            content = content.push(targeted);
        }
        card("QUICK ACTIONS", content.into())
    }

    fn right_column(&self) -> Element<'_, Message> {
        let s = &self.snapshot;
        let mut near = column![].spacing(3);
        for e in &s.nearby {
            let c = if e.gm { pal::BAD } else if e.guildmate { pal::GOOD } else { pal::TEXT };
            near = near.push(select_row(&e.name, &format!("L{}  {:.0}m", e.level, e.dist), c, self.selected.as_deref() == Some(e.name.as_str())));
        }
        let mut content = column![card(&format!("NEARBY ({}) - CLICK TO TARGET", s.nearby.len()), near.into())].spacing(10);

        let mut guild = column![].spacing(3);
        if !s.guild_name.is_empty() {
            guild = guild.push(kv("name", &s.guild_name));
            guild = guild.push(kv("master", &s.guild_master));
            guild = guild.push(Space::with_height(Length::Fixed(4.0)));
        }
        for g in &s.guild_online {
            let c = if g.admin { pal::ACCENT } else { pal::TEXT };
            guild = guild.push(select_row(&g.name, &format!("L{} {}", g.level, g.class), c, self.selected.as_deref() == Some(g.name.as_str())));
        }
        content = content.push(card(&format!("GUILD ({}/{})", s.guild_online.len(), s.guild_total), guild.into()));

        if !self.alerts.is_empty() {
            let mut al = column![].spacing(2);
            for a in self.alerts.iter().rev().take(25) {
                al = al.push(text(format!("{} [{}] {}", a.when, a.kind.label(), a.text)).size(12).color(kind_color(a.kind)));
            }
            content = content.push(card("ALERTS", al.into()));
        }
        scrollable(content).height(Length::Fill).into()
    }

    fn center(&self) -> Element<'_, Message> {
        let tabs = [
            (Tab::Chat, "chat"),
            (Tab::Logs, "logs"),
            (Tab::Packets, "packets"),
            (Tab::Builder, "builder"),
            (Tab::Map, "map"),
            (Tab::World, "world"),
            (Tab::Bag, "bag"),
            (Tab::Network, "network"),
            (Tab::Config, "config"),
        ];
        let mut bar = row![].spacing(6);
        for (tab, name) in tabs {
            bar = bar.push(tab_btn(name, self.tab == tab, Message::Tab(tab)));
        }
        let bar = bar.wrap();
        let inner: Element<Message> = match self.tab {
            Tab::Chat => self.view_chat(),
            Tab::Logs => self.view_logs(),
            Tab::Packets => self.view_packets(),
            Tab::Builder => self.view_builder(),
            Tab::Map => self.view_map(),
            Tab::World => self.view_world(),
            Tab::Bag => self.view_bag(),
            Tab::Network => self.view_network(),
            Tab::Config => self.view_config(),
        };
        let body = container(inner).padding(12).width(Length::Fill).height(Length::Fill).style(card_style());
        column![bar, body].spacing(10).into()
    }

    fn view_chat(&self) -> Element<'_, Message> {
        let mut col = column![].spacing(2);
        let skip = self.chat.len().saturating_sub(CHAT_TAIL);
        for line in self.chat.iter().skip(skip) {
            let mut r = row![
                text(&line.when).size(12).color(pal::MUTED),
                text(line.label).size(12).color(line.color),
            ]
            .spacing(6);
            if !line.author.is_empty() {
                r = r.push(text(format!("{}:", line.author)).size(13).color(line.color));
            }
            r = r.push(text(&line.text).size(13).color(pal::TEXT));
            col = col.push(r);
        }
        scrollable(col).height(Length::Fill).width(Length::Fill).into()
    }

    fn view_logs(&self) -> Element<'_, Message> {
        let options = [
            (None, "all"),
            (Some(LogKind::Auto), "auto"),
            (Some(LogKind::Boss), "boss"),
            (Some(LogKind::Ping), "ping"),
            (Some(LogKind::Gm), "GM"),
            (Some(LogKind::Death), "death"),
            (Some(LogKind::Parcel), "parcel"),
            (Some(LogKind::Info), "info"),
        ];
        let mut filters = row![text("filter:").size(13).color(pal::MUTED)].spacing(6).align_y(Alignment::Center);
        for (kind, name) in options {
            filters = filters.push(tab_btn(name, self.log_filter == kind, Message::LogFilter(kind)));
        }
        let mut col = column![].spacing(2);
        let filtered: Vec<&LogLine> = self.logs.iter().filter(|l| self.log_filter.map(|k| l.kind == k).unwrap_or(true)).collect();
        let skip = filtered.len().saturating_sub(LOG_TAIL);
        for line in filtered.into_iter().skip(skip) {
            col = col.push(
                row![
                    text(&line.when).size(12).color(pal::MUTED),
                    text(format!("{:<6}", line.kind.label())).size(12).color(kind_color(line.kind)),
                    text(&line.text).size(13).color(pal::TEXT),
                ]
                .spacing(6),
            );
        }
        column![filters, scrollable(col).height(Length::Fill).width(Length::Fill)].spacing(8).into()
    }

    fn view_packets(&self) -> Element<'_, Message> {
        let toolbar = row![
            act_btn(if self.packets_paused { "Resume" } else { "Pause" }, Message::PacketsPause),
            act_btn("Clear", Message::PacketsClear),
            text(format!("buffer {}", self.packets.len())).size(13).color(pal::DIM),
            text(format!("in {}", self.packets_in)).size(13).color(pal::NET_IN),
            text(format!("out {}", self.packets_out)).size(13).color(pal::NET_OUT),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let mut col = column![].spacing(1);
        let skip = self.packets.len().saturating_sub(PACKET_TAIL);
        for row_data in self.packets.iter().skip(skip) {
            let (dir, color) = if row_data.incoming { ("<-", pal::NET_IN) } else { ("->", pal::NET_OUT) };
            let name_color = if row_data.name == "INCONNU" || row_data.name.is_empty() { pal::WARN } else { pal::TEXT };
            col = col.push(
                row![
                    text(format!("{:>6}", row_data.seq)).size(12).color(pal::MUTED).font(iced::Font::MONOSPACE),
                    text(dir).size(12).color(color).font(iced::Font::MONOSPACE),
                    text(format!("0x{:04x}", row_data.opcode)).size(12).color(pal::DIM).font(iced::Font::MONOSPACE),
                    text(format!("{:<34}", row_data.name)).size(12).color(name_color).font(iced::Font::MONOSPACE),
                    text(format!("{:>5}b", row_data.len)).size(12).color(pal::MUTED).font(iced::Font::MONOSPACE),
                ]
                .spacing(10),
            );
        }
        column![toolbar, scrollable(col).height(Length::Fill).width(Length::Fill)].spacing(8).into()
    }

    fn view_builder(&self) -> Element<'_, Message> {
        let info = text("Sends a raw packet on the live session. Opcode by name (C_CHAT) or number (34899 / 0x8853). Payload = hex bytes, no length/opcode header.")
            .size(13)
            .color(pal::DIM);
        let op = text_input("C_CHAT or 34899 or 0x8853", &self.builder_op).on_input(Message::BuilderOp).padding(8).size(14);
        let hex = text_input("deadbeef0102 (spaces ok, empty allowed)", &self.builder_hex).on_input(Message::BuilderHex).padding(8).size(14);
        let send = button(text("Send packet").size(14)).on_press(Message::BuilderSend).style(accent_button());
        let stamp = checkbox("prepend 8-byte stamp (00..) - needed for stamped C_ (polishing / medal / decompose), NOT C_START_SKILL", self.builder_stamp)
            .on_toggle(Message::BuilderStamp)
            .size(16)
            .text_size(13);
        let form = column![
            info,
            row![text("opcode").size(13).color(pal::MUTED).width(Length::Fixed(70.0)), op].spacing(8).align_y(Alignment::Center),
            row![text("payload").size(13).color(pal::MUTED).width(Length::Fixed(70.0)), hex].spacing(8).align_y(Alignment::Center),
            stamp,
            row![send, text(&self.builder_status).size(13).color(pal::ACCENT)].spacing(12).align_y(Alignment::Center),
        ]
        .spacing(10);
        let mut fills = row![].spacing(6);
        for name in ["C_CHAT", "C_WHISPER", "C_LIST_PARCEL", "C_RECV_PARCEL_ALL", "C_REQUEST_CONTRACT", "C_CANCEL_CONTRACT", "C_PLAYER_LOCATION", "C_START_INSTANCE_SKILL"] {
            fills = fills.push(act_btn(name, Message::BuilderFill(name.to_string())));
        }
        scrollable(column![card("BUILD & SEND A CLIENT PACKET (C_)", form.into()), card("QUICK FILL", fills.wrap().into())].spacing(10))
            .height(Length::Fill)
            .into()
    }

    fn view_map(&self) -> Element<'_, Message> {
        canvas(MapCanvas::new(&self.snapshot)).width(Length::Fill).height(Length::Fill).into()
    }

    fn view_world(&self) -> Element<'_, Message> {
        let s = &self.snapshot;
        let head = text(format!("players {}   npc {}   boss {}   aggro {}", s.real_players, s.npcs, s.boss_count, s.aggro_on_me)).size(14).color(pal::DIM);
        let mut col = column![].spacing(2);
        for e in &s.entities {
            let color = if e.boss { pal::BAD } else if e.villager { pal::GOOD } else { pal::TEXT };
            let tag = if e.enraged { "enraged" } else if e.aggro_me { "aggro" } else { "" };
            col = col.push(
                row![
                    text(&e.label).size(13).color(color).width(Length::FillPortion(3)),
                    text(format!("L{}", e.level)).size(12).color(pal::MUTED).width(Length::FillPortion(1)),
                    text(format!("{:.0}%", e.hp_pct)).size(12).color(if e.hp_pct < 25.0 { pal::BAD } else { pal::DIM }).width(Length::FillPortion(1)),
                    text(format!("{:.0}m {tag}", e.dist)).size(12).color(pal::DIM).width(Length::FillPortion(2)),
                ]
                .spacing(8),
            );
        }
        column![head, scrollable(col).height(Length::Fill)].spacing(8).into()
    }

    fn view_bag(&self) -> Element<'_, Message> {
        let mut col = column![].spacing(2);
        for item in &self.snapshot.items {
            let ench = if item.enchant > 0 { format!("+{}", item.enchant) } else { String::new() };
            col = col.push(
                row![
                    text(&item.name).size(13).color(pal::TEXT).width(Length::Fill),
                    text(format!("x{}", item.amount)).size(12).color(pal::DIM),
                    text(ench).size(12).color(pal::ACCENT),
                ]
                .spacing(10),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn view_network(&self) -> Element<'_, Message> {
        let s = &self.snapshot;
        let head = row![
            text(format!("in {}/s {:.0}pps", fmt_rate(s.net_in_rate), s.net_in_pps)).size(14).color(pal::NET_IN),
            text(format!("out {}/s {:.0}pps", fmt_rate(s.net_out_rate), s.net_out_pps)).size(14).color(pal::NET_OUT),
            text(format!("reconnects {}", s.reconnects)).size(14).color(pal::MUTED),
        ]
        .spacing(16);
        let t_color = if s.transport_bridge { pal::GOOD } else { pal::BAD };
        let xl_color = if s.exitlag_up { pal::GOOD } else { pal::BAD };
        let ping_txt = match s.ping_rtt {
            Some(rtt) => format!("ping {rtt}ms \u{00b1}{}ms{}", s.ping_jitter, if s.ping_loss { " loss" } else { "" }),
            None => "ping n/a".to_string(),
        };
        let transport = row![
            chip(if s.transport_bridge { "via ExitLag bridge" } else { "DIRECT (off-bridge)" }, t_color),
            chip(&format!("relay {}", if s.relay_addr.is_empty() { "-" } else { &s.relay_addr }), pal::MUTED),
            chip(&format!("engine {}", if s.exitlag_up { "started" } else { "down" }), xl_color),
            chip(&format!("mode {}", if s.exitlag_mode.is_empty() { "?" } else { &s.exitlag_mode }), pal::MUTED),
            chip(&ping_txt, if s.ping_loss { pal::BAD } else { pal::GOOD }),
        ]
        .spacing(8);
        let transport_card = card("TRANSPORT / EXITLAG", transport.into());
        let mut col = column![].spacing(2);
        for r in &s.traffic.top {
            let (tag, c) = if r.incoming { ("in", pal::NET_IN) } else { ("out", pal::NET_OUT) };
            col = col.push(
                row![
                    text(&r.name).size(12).color(pal::TEXT).width(Length::FillPortion(4)).font(iced::Font::MONOSPACE),
                    text(r.packets.to_string()).size(12).color(pal::DIM).width(Length::FillPortion(1)),
                    text(fmt_rate(r.bytes as f64)).size(12).color(pal::DIM).width(Length::FillPortion(1)),
                    text(tag).size(12).color(c).width(Length::FillPortion(1)),
                ]
                .spacing(8),
            );
        }
        column![head, transport_card, scrollable(col).height(Length::Fill)].spacing(8).into()
    }

    fn view_config(&self) -> Element<'_, Message> {
        let toolbar = row![
            act_btn("Reload", Message::ConfigReload),
            button(text("Save").size(14)).on_press(Message::ConfigSave).style(accent_button()),
            text(&self.config_status).size(13).color(pal::DIM),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let mut col = column![].spacing(6);
        for (i, field) in self.config_fields.iter().enumerate() {
            let control: Element<Message> = match field.kind {
                FieldKind::Bool => checkbox("", field.boolean).on_toggle(move |b| Message::ConfigBool(i, b)).into(),
                _ => text_input("", &field.text).on_input(move |v| Message::ConfigText(i, v)).padding(6).size(13).width(Length::Fixed(320.0)).into(),
            };
            col = col.push(
                row![text(&field.key).size(13).color(pal::TEXT).width(Length::Fixed(200.0)).font(iced::Font::MONOSPACE), control]
                    .spacing(14)
                    .align_y(Alignment::Center),
            );
        }
        column![toolbar, scrollable(col).height(Length::Fill)].spacing(8).into()
    }
}

fn card_style() -> impl Fn(&Theme) -> container::Style {
    |_t| container::Style {
        background: Some(Background::Color(pal::PANEL)),
        border: Border { color: pal::BORDER, width: 1.0, radius: 10.0.into() },
        shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.45), offset: Vector::new(0.0, 3.0), blur_radius: 12.0 },
        text_color: None,
        ..container::Style::default()
    }
}

fn card<'a>(title: &str, content: Element<'a, Message>) -> Element<'a, Message> {
    let inner = column![text(title.to_string()).size(12).color(pal::ACCENT), content].spacing(6);
    container(inner).padding(12).width(Length::Fill).style(card_style()).into()
}

fn chip<'a>(label: &str, color: Color) -> Element<'a, Message> {
    container(text(label.to_string()).size(14).color(color))
        .padding(Padding::from([3, 9]))
        .style(move |_t| container::Style {
            background: Some(Background::Color(pal::PANEL2)),
            border: Border { color: pal::BORDER, width: 1.0, radius: 8.0.into() },
            ..container::Style::default()
        })
        .into()
}

fn kv<'a>(key: &str, value: &str) -> Element<'a, Message> {
    row![text(key.to_string()).size(13).color(pal::MUTED).width(Length::Fixed(90.0)), text(value.to_string()).size(13).color(pal::TEXT)]
        .spacing(6)
        .into()
}

fn tile<'a>(label: &str, value: &str, color: Color) -> Element<'a, Message> {
    let inner = column![text(value.to_string()).size(20).color(color), text(label.to_string()).size(11).color(pal::MUTED)]
        .spacing(2)
        .align_x(Alignment::Center);
    container(inner)
        .padding(8)
        .width(Length::Fill)
        .style(|_t| container::Style {
            background: Some(Background::Color(pal::PANEL2)),
            border: Border { color: pal::BORDER, width: 1.0, radius: 8.0.into() },
            ..container::Style::default()
        })
        .into()
}

fn bar_gauge<'a>(label: &str, cur: u64, max: u64, color: Color) -> Element<'a, Message> {
    let frac = if max > 0 { (cur as f32 / max as f32).clamp(0.0, 1.0) } else { 0.0 };
    let pct = (frac * 100.0).round() as u32;
    let fill = container(Space::new(Length::Fill, Length::Fixed(16.0)))
        .width(Length::FillPortion((frac * 1000.0) as u16 + 1))
        .style(move |_t| container::Style { background: Some(Background::Color(color)), border: Border { radius: 5.0.into(), ..Border::default() }, ..container::Style::default() });
    let rest = Space::with_width(Length::FillPortion(((1.0 - frac) * 1000.0) as u16 + 1));
    let track = container(row![fill, rest])
        .width(Length::Fill)
        .style(|_t| container::Style { background: Some(Background::Color(pal::PANEL2)), border: Border { radius: 5.0.into(), ..Border::default() }, ..container::Style::default() });
    row![
        text(label.to_string()).size(13).color(pal::MUTED).width(Length::Fixed(28.0)),
        track,
        text(format!("{cur}/{max} {pct}%")).size(12).color(pal::DIM).width(Length::Fixed(110.0)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn select_row<'a>(name: &str, meta: &str, color: Color, selected: bool) -> Element<'a, Message> {
    let content = row![text(name.to_string()).size(13).color(color), Space::with_width(Length::Fill), text(meta.to_string()).size(12).color(pal::MUTED)]
        .spacing(6)
        .align_y(Alignment::Center);
    button(content)
        .on_press(Message::Select(name.to_string()))
        .padding(Padding::from([3, 6]))
        .width(Length::Fill)
        .style(move |_t, status| {
            let hovered = matches!(status, button::Status::Hovered);
            button::Style {
                background: Some(Background::Color(if selected { pal::PANEL2 } else if hovered { pal::BORDER } else { Color::TRANSPARENT })),
                text_color: pal::TEXT,
                border: Border { radius: 6.0.into(), ..Border::default() },
                ..button::Style::default()
            }
        })
        .into()
}

fn act_btn<'a>(label: &str, msg: Message) -> Element<'a, Message> {
    button(text(label.to_string()).size(13))
        .on_press(msg)
        .padding(Padding::from([5, 10]))
        .style(|_t, status| {
            let hovered = matches!(status, button::Status::Hovered);
            button::Style {
                background: Some(Background::Color(if hovered { pal::BORDER } else { pal::PANEL2 })),
                text_color: pal::TEXT,
                border: Border { color: pal::BORDER, width: 1.0, radius: 7.0.into() },
                ..button::Style::default()
            }
        })
        .into()
}

fn tab_btn<'a>(label: &str, active: bool, msg: Message) -> Element<'a, Message> {
    button(text(label.to_string()).size(14))
        .on_press(msg)
        .padding(Padding::from([5, 12]))
        .style(move |_t, status| {
            let hovered = matches!(status, button::Status::Hovered);
            button::Style {
                background: Some(Background::Color(if active { pal::ACCENT } else if hovered { pal::BORDER } else { pal::PANEL2 })),
                text_color: if active { pal::BG } else { pal::DIM },
                border: Border { color: pal::BORDER, width: 1.0, radius: 8.0.into() },
                ..button::Style::default()
            }
        })
        .into()
}

fn accent_button() -> impl Fn(&Theme, button::Status) -> button::Style {
    |_t, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(Background::Color(if hovered { pal::GOOD } else { pal::ACCENT })),
            text_color: pal::BG,
            border: Border { radius: 7.0.into(), ..Border::default() },
            ..button::Style::default()
        }
    }
}

struct MapEntry {
    dx: f32,
    dy: f32,
    color: Color,
    label: Option<String>,
    radius: f32,
}

struct MapCanvas {
    world_radius: f32,
    entries: Vec<MapEntry>,
}

impl MapCanvas {
    fn new(s: &Snapshot) -> Self {
        let world_radius = s
            .nearby
            .iter()
            .map(|e| e.dist)
            .chain(s.entities.iter().map(|e| e.dist))
            .fold(0f32, f32::max)
            .clamp(120.0, 600.0);
        let mut entries = Vec::new();
        for e in &s.entities {
            if !e.alive {
                continue;
            }
            let color = if e.boss { pal::BAD } else if e.villager { pal::GOOD } else { pal::WARN };
            entries.push(MapEntry { dx: e.dx, dy: e.dy, color, label: if e.boss { Some(e.label.clone()) } else { None }, radius: if e.boss { 5.0 } else { 3.0 } });
        }
        for e in &s.nearby {
            let (dot, _) = if e.gm { (pal::BAD, pal::BAD) } else if e.guildmate { (pal::ACCENT, pal::ACCENT) } else { (pal::NET_IN, pal::TEXT) };
            entries.push(MapEntry { dx: e.dx, dy: e.dy, color: dot, label: Some(e.name.clone()), radius: 4.0 });
        }
        Self { world_radius, entries }
    }
}

impl canvas::Program<Message> for MapCanvas {
    type State = ();

    fn draw(&self, _state: &(), renderer: &iced::Renderer, _theme: &Theme, bounds: iced::Rectangle, _cursor: iced::mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let side = bounds.width.min(bounds.height);
        let center = iced::Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let radius_px = side / 2.0 - 12.0;
        frame.fill(&canvas::Path::circle(center, radius_px), pal::PANEL2);
        frame.stroke(&canvas::Path::circle(center, radius_px), canvas::Stroke::default().with_color(pal::BORDER).with_width(1.0));
        frame.stroke(&canvas::Path::circle(center, radius_px * 0.5), canvas::Stroke::default().with_color(pal::BORDER).with_width(1.0));
        for e in &self.entries {
            let px = center.x + e.dx / self.world_radius * radius_px;
            let py = center.y - e.dy / self.world_radius * radius_px;
            let p = iced::Point::new(px, py);
            let d = ((px - center.x).powi(2) + (py - center.y).powi(2)).sqrt();
            if d > radius_px {
                continue;
            }
            frame.fill(&canvas::Path::circle(p, e.radius), e.color);
            if let Some(label) = &e.label {
                if !label.is_empty() {
                    let mut t = canvas::Text::default();
                    t.content = label.clone();
                    t.position = iced::Point::new(px, py - 7.0);
                    t.color = e.color;
                    t.size = 11.0.into();
                    t.horizontal_alignment = alignment::Horizontal::Center;
                    t.vertical_alignment = alignment::Vertical::Bottom;
                    t.shaping = iced::widget::text::Shaping::Advanced;
                    frame.fill_text(t);
                }
            }
        }
        frame.fill(&canvas::Path::circle(center, 5.0), pal::ACCENT);
        let mut me = canvas::Text::default();
        me.content = "me".to_string();
        me.position = iced::Point::new(center.x, center.y - 8.0);
        me.color = pal::ACCENT;
        me.size = 11.0.into();
        me.horizontal_alignment = alignment::Horizontal::Center;
        me.vertical_alignment = alignment::Vertical::Bottom;
        frame.fill_text(me);
        vec![frame.into_geometry()]
    }
}

fn convert(event: UiEvent) -> Message {
    match event {
        UiEvent::Chat { channel, author, text } => Message::Chat { channel, author, text },
        UiEvent::Act(text) => Message::Log { kind: LogKind::Info, text },
        UiEvent::Log { kind, text } => Message::Log { kind, text },
        UiEvent::State(snapshot) => Message::State(snapshot),
        UiEvent::Packet { incoming, opcode, name, len } => Message::Packet { incoming, opcode, name, len },
        UiEvent::Quit => Message::Quit,
    }
}

pub fn run(event_rx: Receiver<UiEvent>, input_tx: Sender<String>, config_path: Option<PathBuf>) -> Result<()> {
    let (atx, arx) = async_channel::unbounded::<Message>();
    std::thread::spawn(move || {
        while let Ok(event) = event_rx.recv() {
            if atx.send_blocking(convert(event)).is_err() {
                break;
            }
        }
    });

    let input_for_exit = input_tx.clone();
    let state = App {
        input_tx,
        events: arx,
        chat: VecDeque::new(),
        logs: VecDeque::new(),
        alerts: VecDeque::new(),
        packets: VecDeque::with_capacity(PACKET_CAP),
        packet_seq: 0,
        packets_in: 0,
        packets_out: 0,
        packets_paused: false,
        snapshot: Snapshot::default(),
        input: String::new(),
        tab: Tab::Chat,
        log_filter: None,
        selected: None,
        builder_op: String::new(),
        builder_hex: String::new(),
        builder_stamp: false,
        builder_status: String::new(),
        config_path,
        config_fields: Vec::new(),
        config_status: String::new(),
    };

    let result = iced::application("tera-bot", App::update, App::view)
        .subscription(App::subscription)
        .theme(App::theme)
        .window_size(Size::new(1500.0, 950.0))
        .antialiasing(true)
        .run_with(move || (state, Task::none()));

    let _ = input_for_exit.send(QUIT_SENTINEL.to_string());
    result.map_err(|e| anyhow::anyhow!("iced: {e}"))?;
    Ok(())
}
