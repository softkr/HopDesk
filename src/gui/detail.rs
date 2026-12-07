//! Connection detail view: route diagram doubling as progress indicator, primary action, details.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Id, Pos2, RichText, Sense, Stroke, Ui, Vec2};

use super::motion;
use super::sessions::{FailureInfo, State, TRAFFIC_SAMPLES, Traffic};
use super::theme::{Bold as _, HEADING_SIZE, Palette, TITLE_SIZE, bold_family, palette};
use super::widgets::{self, Icon, card};
use crate::profile::{Profile, Protocol};

pub enum Action {
    None,
    Connect,
    Cancel,
    Reconnect,
    Dismiss,
    Edit,
    Delete,
    ForgetKeys,
}

/// What a running session reports about itself.
pub struct Live<'a> {
    pub connected_since: Option<std::time::Instant>,
    /// Round trip to the tunnel's far end.
    pub latency: Option<std::time::Duration>,
    pub traffic: Option<&'a Traffic>,
}

pub fn ui(
    ui: &mut Ui,
    profile: &Profile,
    state: Option<&State>,
    live: &Live<'_>,
    log: &[String],
) -> Action {
    let pal = palette(ui);
    let mut action = Action::None;

    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(20.0);
        header(ui, &pal, profile, state, &mut action);
        ui.add_space(16.0);

        card(ui, |ui| {
            widgets::card_header(ui, "세션 경로", |ui| {
                if let (Some(State::Connected), Some(since)) = (state, live.connected_since) {
                    uptime_label(ui, &pal, since);
                }
            });
            ui.add_space(14.0);
            route(ui, &pal, profile, state, live.latency);
            ui.add_space(6.0);
            hairline(ui, &pal);
            ui.add_space(14.0);
            let connecting = if profile.vpn.is_some() {
                "VPN에 연결하는 중…".to_owned()
            } else if profile.use_jump {
                "점프 호스트에 연결하는 중…".to_owned()
            } else {
                format!("{}에 연결하는 중…", super::target_noun(profile.protocol))
            };
            // Each step of the session swaps in its controls with a fade.
            let phase = match state {
                None => 0,
                Some(State::Starting | State::Ssh) => 1,
                Some(State::Remote) => 2,
                Some(State::Reconnecting) => 3,
                Some(State::Connected) => 4,
                Some(State::Failed(_)) => 5,
            };
            motion::fade_in(ui, Id::unique(("status", profile.id)), phase, |ui| {
                status_area(ui, &pal, profile.protocol, &connecting, state, &mut action);
            });
        });
        ui.add_space(12.0);

        // Only while there is something to measure: a session that is up, over a tunnel or VNC
        // (a direct RDP or SSH connection is not metered).
        let up = matches!(state, Some(State::Connected | State::Reconnecting));
        if up && (profile.is_tunneled() || profile.protocol == Protocol::Vnc) {
            let empty = Traffic::default();
            let traffic = live.traffic.unwrap_or(&empty);
            card(ui, |ui| {
                widgets::card_header(ui, "실시간 트래픽", |ui| traffic_legend(ui, &pal, traffic));
                ui.add_space(6.0);
                traffic_chart(ui, &pal, traffic, "측정하는 중…");
            });
            ui.add_space(12.0);
        }

        if profile.protocol == Protocol::Vnc && !profile.is_tunneled() {
            widgets::banner(ui, pal.danger_soft, |ui| {
                ui.label(RichText::new("암호화되지 않은 연결").bold().color(pal.danger));
                ui.label(
                    RichText::new("점프 호스트나 VPN 없이 VNC로 접속하므로 화면과 키 입력이 네트워크에 그대로 보입니다.")
                        .color(pal.text),
                );
            });
            ui.add_space(12.0);
        }

        if !log.is_empty() {
            card(ui, |ui| {
                egui::CollapsingHeader::new(RichText::new("연결 로그").bold())
                    .default_open(matches!(state, Some(State::Failed(_))))
                    .show(ui, |ui| {
                        let text = log.join("\n");
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .stick_to_bottom(true)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.label(RichText::new(&text).monospace().color(pal.text_weak));
                            });
                        if ui.button("로그 복사").clicked() {
                            ui.ctx().copy_text(text);
                        }
                    });
            });
        }
        ui.add_space(20.0);
    });

    action
}

/// The page heading, on the background rather than in a card: the name with the session's state,
/// and under it the protocol, route, account and address on one line; actions on the right.
fn header(ui: &mut Ui, pal: &Palette, profile: &Profile, state: Option<&State>, action: &mut Action) {
    /// Fits the two text rows; the actions are centered on it.
    const HEIGHT: f32 = 52.0;
    const PILL_ROOM: f32 = 170.0;
    let badge = state.map(|s| super::state_badge(pal, s));
    let size = Vec2::new(ui.available_width(), HEIGHT);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let busy = state.is_some_and(State::is_active);
        let menu = widgets::icon_button(ui, Icon::Ellipsis, 32.0).on_hover_text("더 보기");
        egui::Popup::menu(&menu).show(|ui| {
            ui.set_min_width(180.0);
            if ui.button("호스트 키 초기화…").clicked() {
                *action = Action::ForgetKeys;
                ui.close();
            }
            ui.separator();
            let delete = egui::Button::new(RichText::new("연결 삭제…").color(pal.danger));
            if ui
                .add_enabled(!busy, delete)
                .on_disabled_hover_text("연결 중에는 삭제할 수 없습니다")
                .clicked()
            {
                *action = Action::Delete;
                ui.close();
            }
        });
        let settings = widgets::quiet_button(ui, Icon::Settings, "설정", 32.0);
        if settings.on_hover_text(super::platform::shortcut("E")).clicked() {
            *action = Action::Edit;
        }

        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.scope(|ui| {
                        // Leave room for the state pill; a long name is cut short instead.
                        let room = if badge.is_some() { PILL_ROOM } else { 0.0 };
                        ui.set_max_width((ui.available_width() - room).max(80.0));
                        ui.add(egui::Label::new(RichText::new(&profile.name).size(HEADING_SIZE).bold()).truncate());
                    });
                    if let Some((color, label)) = badge {
                        widgets::status_pill(ui, color, label);
                    }
                });
                ui.add(egui::Label::new(RichText::new(meta_line(profile)).color(pal.text_weak)).truncate());
            });
        });
    });
}

/// `RDP · 점프 호스트 경유 · account · host:port`: what the connection is, in one line of plain text.
fn meta_line(profile: &Profile) -> String {
    let route = super::route_name(profile).unwrap_or("직접 접속");
    let address = format!("{}:{}", profile.target.host, profile.target.port);
    let account = account(profile);
    let mut parts = vec![super::protocol_name(profile.protocol), route];
    if !account.is_empty() {
        parts.push(&account);
    }
    parts.push(&address);
    parts.join(" · ")
}

#[derive(Clone, Copy, PartialEq)]
enum Node {
    Idle,
    Done,
    Active,
    Error,
}

/// `가동시간 01:02:03`: how long the session has been up, ticking once a second.
fn uptime_label(ui: &mut Ui, pal: &Palette, since: std::time::Instant) {
    let elapsed = since.elapsed();
    ui.label(RichText::new(format_uptime(elapsed)).small().color(pal.text));
    ui.label(RichText::new("가동시간").small().color(pal.text_weak));
    let to_next_second = 1.0 - f64::from(elapsed.subsec_millis()) / 1000.0;
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(to_next_second));
}

/// `HH:MM:SS`, hours growing past 99 for sessions that last days.
fn format_uptime(elapsed: std::time::Duration) -> String {
    let secs = elapsed.as_secs();
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The highest rate in the traffic history, the scale of its chart.
fn traffic_peak(traffic: &Traffic) -> f64 {
    traffic.samples.iter().map(|(down, up)| down.max(*up)).fold(0.0, f64::max)
}

/// The latest download and upload rates and the chart's peak, for the right end of the card's
/// header row (laid out right to left).
fn traffic_legend(ui: &mut Ui, pal: &Palette, traffic: &Traffic) {
    let latest = traffic.samples.back().copied();
    let peak = traffic_peak(traffic);
    ui.spacing_mut().item_spacing.x = 6.0;
    if peak > 0.0 {
        ui.label(RichText::new(format!("최대 {}", format_rate(peak))).small().color(pal.text_weak))
            .on_hover_text("최근 1분 중 최고 속도");
        ui.add_space(12.0);
    }
    let rates = [("업로드", latest.map(|(_, up)| up), pal.text_weak), ("다운로드", latest.map(|(down, _)| down), pal.text)];
    for (label, rate, color) in rates {
        let value = rate.map_or_else(|| "—".to_owned(), format_rate);
        ui.label(RichText::new(value).small().color(pal.text));
        ui.label(RichText::new(label).small().color(pal.text_weak));
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 3.5, color);
        ui.add_space(10.0);
    }
}

/// Download and upload over the last minute on one scale, in neutral ink (the accent is for
/// controls): download is the filled series, upload a plain weaker line. Without any traffic yet, `hint` says why.
fn traffic_chart(ui: &mut Ui, pal: &Palette, traffic: &Traffic, hint: &str) {
    const HEIGHT: f32 = 44.0;
    let peak = traffic_peak(traffic);
    let up_color = pal.text_weak;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, pal.border));
    if traffic.samples.is_empty() {
        painter.text(rect.center(), Align2::CENTER_CENTER, hint, FontId::proportional(13.0), pal.text_weak);
        return;
    }
    if peak <= 0.0 {
        return;
    }
    // The newest sample sits at the right edge; a short history leaves the left empty.
    let step = rect.width() / (TRAFFIC_SAMPLES - 1) as f32;
    let first = TRAFFIC_SAMPLES - traffic.samples.len();
    let top = rect.top() + 2.0;
    let point = |i: usize, rate: f64| {
        #[expect(clippy::cast_possible_truncation, reason = "a ratio in 0..=1")]
        let level = (rate / peak) as f32;
        Pos2::new(rect.left() + (first + i) as f32 * step, rect.bottom() - 1.0 - level * (rect.bottom() - 1.0 - top))
    };
    let down_line: Vec<Pos2> = traffic.samples.iter().enumerate().map(|(i, s)| point(i, s.0)).collect();
    let up_line: Vec<Pos2> = traffic.samples.iter().enumerate().map(|(i, s)| point(i, s.1)).collect();
    // The area under the download line, one quad per step (a single polygon would not be convex).
    for pair in down_line.windows(2) {
        let quad = vec![pair[0], pair[1], Pos2::new(pair[1].x, rect.bottom()), Pos2::new(pair[0].x, rect.bottom())];
        painter.add(egui::Shape::convex_polygon(quad, pal.text.gamma_multiply(0.08), Stroke::NONE));
    }
    painter.add(egui::Shape::line(up_line, Stroke::new(1.0, up_color)));
    painter.add(egui::Shape::line(down_line, Stroke::new(1.5, pal.text)));
}

/// A round trip in milliseconds: one decimal below 10 ms, whole numbers above.
fn format_latency(latency: std::time::Duration) -> String {
    let ms = latency.as_secs_f64() * 1000.0;
    if ms < 10.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
}

/// A bit rate with a unit that keeps it to a few digits: `0 bps`, `320 kbps`, `24.5 Mbps`.
fn format_rate(bits_per_sec: f64) -> String {
    const KILO: f64 = 1000.0;
    if bits_per_sec < KILO {
        format!("{bits_per_sec:.0} bps")
    } else if bits_per_sec < KILO * KILO {
        format!("{:.0} kbps", bits_per_sec / KILO)
    } else if bits_per_sec < KILO * KILO * KILO {
        format!("{:.1} Mbps", bits_per_sec / (KILO * KILO))
    } else {
        format!("{:.2} Gbps", bits_per_sec / (KILO * KILO * KILO))
    }
}

/// A 1 px divider across the card.
fn hairline(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, pal.border));
}

/// One stop on the route: its icon, what it is, and its address in this connection.
struct Stop {
    icon: Icon,
    title: String,
    address: String,
}

/// The route diagram, doubling as the progress indicator: a tile per stop (this device, the jump
/// host or VPN, the target) joined by links labeled with what runs over them. Once the
/// session is up it stands still.
fn route(ui: &mut Ui, pal: &Palette, profile: &Profile, state: Option<&State>, latency: Option<std::time::Duration>) {
    use Node::*;
    let (mut nodes, mut links) = match state {
        None => ([Idle, Idle, Idle], [Idle, Idle]),
        Some(State::Starting | State::Ssh) => ([Done, Active, Idle], [Active, Idle]),
        Some(State::Remote) => ([Done, Done, Active], [Done, Active]),
        Some(State::Connected) => ([Done, Done, Done], [Done, Done]),
        Some(State::Reconnecting) => ([Done, Done, Active], [Done, Active]),
        Some(State::Failed(f)) if f.at_remote => ([Done, Done, Error], [Done, Error]),
        Some(State::Failed(_)) => ([Done, Error, Idle], [Error, Idle]),
    };

    let protocol = super::protocol_name(profile.protocol);
    let target_link = format!("{protocol} :{}", profile.target.port);
    let local = Stop {
        icon: Icon::Laptop,
        title: super::platform::THIS_DEVICE.to_owned(),
        address: String::new(),
    };
    let target = Stop {
        icon: if profile.protocol == Protocol::Ssh { Icon::Terminal } else { Icon::Monitor },
        title: super::target_noun(profile.protocol).to_owned(),
        address: profile.target.host.clone(),
    };
    // The tunnel's link shows its measured round trip while the session is up.
    let tunnel_link = |name: &str| match (state, latency) {
        (Some(State::Connected), Some(latency)) => format!("{name} · {}", format_latency(latency)),
        _ => name.to_owned(),
    };
    let (stops, link_labels, positions) = if let Some(vpn) = &profile.vpn {
        let middle = Stop { icon: Icon::Shield, title: "VPN".to_owned(), address: vpn.endpoint.clone() };
        (vec![local, middle, target], vec![tunnel_link("WireGuard"), target_link], vec![1.0 / 6.0, 0.5, 5.0 / 6.0])
    } else if profile.use_jump {
        let middle = Stop { icon: Icon::Server, title: "점프 호스트".to_owned(), address: profile.jump.host.clone() };
        (vec![local, middle, target], vec![tunnel_link("SSH"), target_link], vec![1.0 / 6.0, 0.5, 5.0 / 6.0])
    } else {
        // Direct connection: this device -> target. A failure before the session is the target's.
        let remote = match nodes[2] {
            Idle if nodes[1] == Error => Error,
            Idle if nodes[1] == Active => Active,
            other => other,
        };
        let link = if links[0] == Error || links[1] == Error {
            Error
        } else if links[1] == Idle {
            links[0]
        } else {
            links[1]
        };
        nodes = [nodes[0], remote, Idle];
        links = [link, Idle];
        (vec![local, target], vec![target_link], vec![0.25, 0.75])
    };
    let node_count = stops.len();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, DIAGRAM_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect.expand(8.0));
    let cy = rect.top() + 8.0 + TILE / 2.0;
    let xs: Vec<f32> = positions.iter().map(|f| rect.left() + rect.width() * f).collect();
    let color = |n: Node| match n {
        Idle => pal.border,
        Done => pal.text_weak,
        Active => pal.accent,
        Error => pal.danger,
    };
    let ctx = ui.ctx().clone();
    let time = ui.input(|i| i.time);
    let mut animating = false;
    // Colors ease from step to step. Keyed per connection, so switching connections does not animate.
    let anim = |part: &str, i: usize| Id::unique(("route", profile.id, part, i));
    let ease = |part: &str, i: usize, target: Color32| motion::color(&ctx, anim(part, i), target, motion::BASE);
    let label_font = FontId::proportional(12.0);

    for (i, link) in links.iter().take(node_count - 1).enumerate() {
        let a = Pos2::new(xs[i] + TILE / 2.0 + LINK_GAP, cy);
        let b = Pos2::new(xs[i + 1] - TILE / 2.0 - LINK_GAP, cy);
        let c = ease("link", i, color(*link));
        match link {
            Active => {
                // Dashes flowing toward the destination.
                animating = true;
                let dash = 8.0;
                let gap = 6.0;
                let offset = ((time * 40.0) as f32) % (dash + gap);
                let mut x = a.x - (dash + gap) + offset;
                while x < b.x {
                    let x0 = x.max(a.x);
                    let x1 = (x + dash).min(b.x);
                    if x1 > x0 {
                        painter.line_segment([Pos2::new(x0, cy), Pos2::new(x1, cy)], Stroke::new(2.0, c));
                    }
                    x += dash + gap;
                }
            }
            Idle => {
                painter.extend(egui::Shape::dashed_line(&[a, b], Stroke::new(1.5, c), 4.0, 5.0));
            }
            _ => {
                painter.line_segment([a, b], Stroke::new(2.0, c));
            }
        }
        // Arrow head.
        painter.line_segment([b, b + Vec2::new(-6.0, -5.0)], Stroke::new(2.0, c));
        painter.line_segment([b, b + Vec2::new(-6.0, 5.0)], Stroke::new(2.0, c));

        // What runs over the link, written below it.
        let text_color = if *link == Error { pal.danger } else { pal.text_weak };
        let at = Pos2::new((a.x + b.x) / 2.0, cy + 16.0);
        painter.text(at, Align2::CENTER_CENTER, &link_labels[i], label_font.clone(), ease("link_text", i, text_color));
    }

    for (i, node) in nodes.iter().take(node_count).enumerate() {
        let stop = &stops[i];
        // A step that fails shakes once, like a rejected password field.
        let shake = motion::shake(&ctx, anim("shake", i), *node == Error);
        let center = Pos2::new(xs[i] + shake, cy);
        let tile = egui::Rect::from_center_size(center, Vec2::splat(TILE));
        let c = color(*node);
        let (fill, border, icon_color) = match node {
            Idle => (pal.surface, pal.border, pal.text_weak),
            Done => (pal.surface, pal.border, pal.text),
            Active => (pal.accent_soft, pal.accent, pal.accent),
            Error => (pal.danger_soft, pal.danger, pal.danger),
        };
        let (fill, border, icon_color) = (ease("fill", i, fill), ease("ring", i, border), ease("icon", i, icon_color));
        let radius = CornerRadius::same(TILE_RADIUS);
        if *node == Active {
            animating = true;
            let pulse = ((time * 3.0).sin() as f32 + 1.0) / 2.0;
            let halo = tile.expand(3.0 + pulse * 4.0);
            let halo_radius = CornerRadius::same(TILE_RADIUS + (3.0 + pulse * 4.0) as u8);
            painter.rect_stroke(halo, halo_radius, Stroke::new(2.0, c.gamma_multiply(0.35 * (1.0 - pulse))), egui::StrokeKind::Outside);
        }
        painter.rect(tile, radius, fill, Stroke::new(1.5, border), egui::StrokeKind::Inside);
        widgets::paint_icon(ui, stop.icon, center, NODE_ICON, icon_color);
        // A failed step gets a badge on the tile's corner; a finished one is told by its link's color.
        let badge = motion::pop(&ctx, anim("badge", i), *node == Error, motion::SLOW);
        if badge > 0.0 {
            let bc = tile.right_top() + Vec2::new(-3.0, 3.0);
            // The list's alert mark, on a disc of the card's color that lifts it off the tile.
            painter.circle_filled(bc, BADGE_RADIUS * badge, pal.surface);
            widgets::paint_icon_scaled(ui, Icon::Alert, bc, BADGE_RADIUS * 2.0, badge, pal.danger);
        }

        let y = tile.bottom() + 16.0;
        painter.text(Pos2::new(center.x, y), Align2::CENTER_CENTER, &stop.title, FontId::new(13.5, bold_family()), pal.text);
        if !stop.address.is_empty() {
            // Cut short rather than run into the next stop's.
            let room = rect.width() / node_count as f32 - 12.0;
            let mut job = egui::text::LayoutJob::single_section(
                stop.address.clone(),
                egui::TextFormat::simple(label_font.clone(), pal.text_weak),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let galley = painter.layout_job(job);
            let at = Pos2::new(center.x - galley.size().x / 2.0, y + 10.0);
            painter.galley(at, galley, pal.text_weak);
        }
    }

    if animating {
        ui.ctx().request_repaint();
    }
}

/// Route diagram geometry: the stop tiles, the gap between a tile and its links, the icon in a
/// tile and the failure badge on its corner.
const DIAGRAM_HEIGHT: f32 = 120.0;
const TILE: f32 = 56.0;
const TILE_RADIUS: u8 = super::theme::CARD_RADIUS;
const LINK_GAP: f32 = 12.0;
const NODE_ICON: f32 = 26.0;
const BADGE_RADIUS: f32 = 9.0;

/// The connect button: the size of the other actions in its row, wide enough for its keycap.
const CONNECT_WIDTH: f32 = 104.0;

/// Idle, connecting and connected share one height so the cards below do not jump between states.
const STATUS_HEIGHT: f32 = 50.0;

/// The action under the route: connect (idle), the progress with a way to cancel (connecting), the
/// open window with a way to disconnect (connected), or what failed and how to fix it.
fn status_area(ui: &mut Ui, pal: &Palette, protocol: Protocol, connecting: &str, state: Option<&State>, action: &mut Action) {
    if let Some(State::Failed(info)) = state {
        failure(ui, pal, info, action);
        return;
    }
    let size = Vec2::new(ui.available_width(), STATUS_HEIGHT);
    let row = |ui: &mut Ui, status: &mut dyn FnMut(&mut Ui), end: &mut dyn FnMut(&mut Ui)| {
        ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            status(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| end(ui));
        });
    };
    match state {
        None => {
            row(
                ui,
                &mut |ui| {
                    ui.label(RichText::new("연결되어 있지 않습니다").color(pal.text_weak));
                },
                &mut |ui| {
                    if widgets::hero_button(ui, "연결", Some("↵"), CONNECT_WIDTH).clicked() {
                        *action = Action::Connect;
                    }
                },
            );
        }
        Some(State::Connected) => {
            let window = match protocol {
                Protocol::Rdp => "원격 데스크톱",
                Protocol::Ssh => "터미널",
                Protocol::Vnc => "화면 공유",
            };
            row(
                ui,
                &mut |ui| {
                    ui.label(RichText::new(format!("{window} 창이 열려 있습니다")).color(pal.text_weak));
                },
                &mut |ui| {
                    if ui.add(widgets::danger_outline_button(pal, "연결 끊기")).clicked() {
                        *action = Action::Cancel;
                    }
                    if ui.add(widgets::outline_button(pal, "재연결")).clicked() {
                        *action = Action::Reconnect;
                    }
                },
            );
        }
        _ => {
            let text = match state {
                Some(State::Remote) => format!("{}에 로그인하는 중…", super::target_noun(protocol)),
                Some(State::Reconnecting) => "연결이 끊겨 다시 연결하는 중…".to_owned(),
                _ => connecting.to_owned(),
            };
            row(
                ui,
                &mut |ui| {
                    ui.add(egui::Spinner::new().size(18.0).color(pal.accent));
                    ui.add_space(6.0);
                    ui.label(RichText::new(&text).color(pal.text));
                },
                &mut |ui| {
                    if ui.add(widgets::outline_button(pal, "취소")).clicked() {
                        *action = Action::Cancel;
                    }
                },
            );
        }
    }
}

fn failure(ui: &mut Ui, pal: &Palette, info: &FailureInfo, action: &mut Action) {
    widgets::banner(ui, pal.danger_soft, |ui| {
        ui.label(RichText::new(&info.title).bold().size(TITLE_SIZE).color(pal.danger));
        ui.label(RichText::new(&info.hint).color(pal.text));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // The primary button is the step that can actually fix this failure.
            if info.key_changed {
                if widgets::danger_button(ui, "호스트 키 초기화…").clicked() {
                    *action = Action::ForgetKeys;
                }
            } else if info.fix_in_settings {
                if widgets::primary_button(ui, "설정 열기").clicked() {
                    *action = Action::Edit;
                }
                if ui.button("다시 시도").clicked() {
                    *action = Action::Connect;
                }
            } else {
                if widgets::primary_button(ui, "다시 시도").clicked() {
                    *action = Action::Connect;
                }
                if ui.button("설정 열기").clicked() {
                    *action = Action::Edit;
                }
            }
            if widgets::ghost_button(ui, "닫기").clicked() {
                *action = Action::Dismiss;
            }
        });
        if !info.detail.is_empty() {
            egui::CollapsingHeader::new(RichText::new("오류 원문").small().color(pal.text_weak))
                .id_salt("failure_detail")
                .show(ui, |ui| {
                    ui.label(RichText::new(&info.detail).monospace().color(pal.text_weak));
                });
        }
    });
}

fn account(profile: &Profile) -> String {
    match &profile.target.domain {
        Some(domain) => format!("{domain}\\{}", profile.target.user),
        None => profile.target.user.clone(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uptime_reads_as_a_clock() {
        use std::time::Duration;
        assert_eq!(super::format_uptime(Duration::from_secs(0)), "00:00:00");
        assert_eq!(super::format_uptime(Duration::from_millis(3_723_900)), "01:02:03");
        assert_eq!(super::format_uptime(Duration::from_secs(100 * 3600 + 59)), "100:00:59");
    }

    #[test]
    fn latency_keeps_a_decimal_only_when_small() {
        use std::time::Duration;
        assert_eq!(super::format_latency(Duration::from_micros(800)), "0.8 ms");
        assert_eq!(super::format_latency(Duration::from_micros(12_400)), "12 ms");
    }

    #[test]
    fn rates_pick_a_readable_unit() {
        assert_eq!(super::format_rate(0.0), "0 bps");
        assert_eq!(super::format_rate(320_400.0), "320 kbps");
        assert_eq!(super::format_rate(24_540_000.0), "24.5 Mbps");
        assert_eq!(super::format_rate(1_250_000_000.0), "1.25 Gbps");
    }
}
