//! Settings > Remote: the switch for the phone server, its port and LAN option, the addresses it
//! serves, pairing (QR, code, "Allow this device?") and the paired devices.

use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FontWeight, Hsla,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window,
    canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};

use super::remote::{self, AddressKind, PairingCode, ServedAddress, ServerState};
use super::settings_page::{row, section};
use crate::settings;
use crate::{Palette, TERMINAL_FAMILY, Theme};

/// Edge of the QR picture, quiet zone included, in pixels (at most).
const QR_SIDE: f32 = 180.;
/// Empty modules around the code, as the QR standard asks.
const QUIET_ZONE: usize = 4;
/// How often the data counts redraw.
const TRAFFIC_REFRESH: Duration = Duration::from_secs(3);
/// Kinds of data listed, biggest first.
const TRAFFIC_ROWS: usize = 10;

pub struct RemoteSection {
    port: Entity<InputState>,
    pin: Entity<InputState>,
    pin_error: Option<&'static str>,
    /// Index into the served addresses that the QR points at.
    address: usize,
    /// Redraws once a second while a pairing code is live.
    _tick: Option<Task<()>>,
    /// Redraws the data counts every few seconds while the page is open.
    _traffic_tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl RemoteSection {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let port = cx.new(|cx| {
            InputState::new(window, cx).default_value(settings::config(cx).remote.port.to_string())
        });
        let pin = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("4 to 12 digits")
        });
        let subscriptions = vec![
            cx.subscribe_in(&pin, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.save_pin(window, cx);
                }
            }),
            cx.subscribe_in(&port, window, |_, input, event: &InputEvent, window, cx| {
                // Saved on Enter or leaving the field, so half-typed ports are not applied.
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                let text = input.read(cx).value().trim().to_string();
                match parse_port(&text) {
                    Some(port) => settings::update_config(cx, |c| c.remote.port = port),
                    None => {
                        let current = settings::config(cx).remote.port.to_string();
                        input.update(cx, |input, cx| input.set_value(current, window, cx));
                    }
                }
            }),
            cx.observe_global::<remote::RemoteControl>(|_, cx| cx.notify()),
            cx.observe_global::<settings::Settings>(|_, cx| cx.notify()),
        ];
        let mut this = Self {
            port,
            pin,
            pin_error: None,
            address: 0,
            _tick: None,
            _traffic_tick: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TRAFFIC_REFRESH).await;
                    if this
                        .update(cx, |_, cx| {
                            if remote::traffic(cx).is_some() {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }),
            _subscriptions: subscriptions,
        };
        if live_code(cx).is_some() {
            this.start_ticker(cx);
        }
        this
    }

    fn save_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.pin.read(cx).value().trim().to_string();
        self.pin_error = remote::set_pin(cx, Some(&text)).err();
        if self.pin_error.is_none() {
            self.pin
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn pin_rows(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let has_pin = remote::has_pin(cx);
        let hint = if has_pin {
            "Phones unlock with this PIN after 15 minutes without use. Enter a new one to change it."
        } else {
            "Without a PIN, a paired phone stays unlocked."
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(140.)).child(Input::new(&self.pin)))
            .child(
                Button::new("remote-pin-set")
                    .small()
                    .label(if has_pin { "Change" } else { "Set" })
                    .on_click(cx.listener(|this, _, window, cx| this.save_pin(window, cx))),
            )
            .when(has_pin, |d| {
                d.child(
                    Button::new("remote-pin-remove")
                        .small()
                        .label("Remove")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pin_error = remote::set_pin(cx, None).err();
                            cx.notify();
                        })),
                )
            });
        let mut rows = vec![row("Lock PIN", Some(hint), p, controls.into_any_element())];
        if let Some(error) = self.pin_error {
            rows.push(block(
                p,
                div()
                    .text_color(p.err.to_hsla())
                    .child(error)
                    .into_any_element(),
            ));
        }
        rows
    }

    /// Redraws every second until the code is gone or the page closes.
    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        self._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let live = this.update(cx, |_, cx| {
                    cx.notify();
                    live_code(cx).is_some()
                });
                if !matches!(live, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn begin_pairing(&mut self, cx: &mut Context<Self>) {
        if remote::begin_pairing(cx).is_some() {
            self.start_ticker(cx);
        }
        cx.notify();
    }

    fn pairing_block(
        &self,
        code: Option<PairingCode>,
        addresses: &[ServedAddress],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(code) = code else {
            return row(
                "Pair a device",
                Some("Shows a QR code and a 6-digit code for a phone to enter."),
                p,
                Button::new("remote-pair")
                    .small()
                    .primary()
                    .label("Pair a device")
                    .disabled(addresses.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.begin_pairing(cx)))
                    .into_any_element(),
            );
        };
        let selected = self.address.min(addresses.len().saturating_sub(1));
        let left = code
            .expires
            .saturating_duration_since(Instant::now())
            .as_secs_f32()
            .ceil() as u64;
        let picker = (addresses.len() > 1).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(addresses.iter().enumerate().map(|(i, a)| {
                    let button = Button::new(SharedString::from(format!("remote-qr-addr-{i}")))
                        .small()
                        .label(format!("{} {}", kind_label(a.kind), a.addr.ip()));
                    let button = if i == selected {
                        button.primary()
                    } else {
                        button
                    };
                    button
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.address = i;
                            cx.notify();
                        }))
                        .into_any_element()
                }))
        });
        let qr = addresses.get(selected).map(|a| {
            let url = remote::pairing_url(a, &code.code);
            div().child(qr_element(&url)).into_any_element()
        });
        let mut body = div().flex().flex_col().items_start().gap(px(10.));
        if let Some(picker) = picker {
            body = body.child(picker);
        }
        if let Some(qr) = qr {
            body = body.child(qr);
        }
        let body = body
            .child(
                div()
                    .font_family(TERMINAL_FAMILY)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(32.))
                    .text_color(p.fg_emph.to_hsla())
                    .child(spaced_code(&code.code)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_color(p.muted.to_hsla())
                            .child(expires_text(left)),
                    )
                    .child(
                        Button::new("remote-pair-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| remote::cancel_pairing(cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted.to_hsla())
                    .child(
                        "Scan the QR code with the phone, or open the address and enter the code.",
                    ),
            );
        block(p, body.into_any_element())
    }
}

impl Render for RemoteSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Theme::current(cx).palette();
        let config = settings::config(cx).remote;
        let state = remote::state(cx);
        let running = state == ServerState::Running;

        let switch_hint = match &state {
            ServerState::Starting => "Starting…",
            ServerState::Running => "Running.",
            _ => {
                "Lets a paired phone browser open your Claude tabs over Tailscale or your local network."
            }
        };
        let mut rows = vec![row(
            "Remote control",
            Some(switch_hint),
            p,
            Switch::new("switch-remote")
                .checked(config.enabled)
                .on_click(|on, _, cx| {
                    let on = *on;
                    settings::update_config(cx, |c| c.remote.enabled = on);
                })
                .into_any_element(),
        )];
        if let ServerState::Failed(message) = &state {
            rows.push(block(
                p,
                div()
                    .text_color(p.err.to_hsla())
                    .child(message.clone())
                    .into_any_element(),
            ));
        }
        rows.push(row(
            "Port",
            Some("Saved on Enter. The server restarts."),
            p,
            div()
                .w(px(100.))
                .child(Input::new(&self.port))
                .into_any_element(),
        ));
        rows.push(row(
            "Serve on the local network",
            Some("Tailscale addresses are always served. The server restarts."),
            p,
            Switch::new("switch-remote-lan")
                .checked(config.lan)
                .on_click(|on, _, cx| {
                    let on = *on;
                    settings::update_config(cx, |c| c.remote.lan = on);
                })
                .into_any_element(),
        ));
        if config.lan {
            rows.push(block(
                p,
                div()
                    .text_color(p.warn.to_hsla())
                    .child(LAN_WARNING)
                    .into_any_element(),
            ));
        }

        if running {
            let addresses = remote::addresses(cx);
            rows.push(addresses_block(&addresses, p));
            if let Some(line) = https_line(&addresses, remote::https_problem(cx), p) {
                rows.push(line);
            }
            if let Some(problem) = remote::tailscale_problem(cx) {
                rows.push(block(
                    p,
                    div()
                        .text_color(p.warn.to_hsla())
                        .child(format!(
                            "Tailscale devices are refused until Tailscale answers: {problem}."
                        ))
                        .into_any_element(),
                ));
            }
            rows.extend(self.pin_rows(p, cx));
            rows.push(self.pairing_block(live_code(cx), &addresses, p, cx));

            for request in remote::pairing_requests(cx) {
                rows.push(block(
                    p,
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(p.accent_soft.to_hsla())
                        .child(pairing_prompt(&request, cx))
                        .into_any_element(),
                ));
            }

            rows.extend(self.device_rows(p, cx));
            if let Some(report) = remote::traffic(cx) {
                rows.push(traffic_block(&report, p));
            }
        }
        section("Remote", p, rows)
    }
}

impl RemoteSection {
    fn device_rows(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let devices = remote::devices(cx);
        if devices.is_empty() {
            return vec![block(
                p,
                div()
                    .text_color(p.muted.to_hsla())
                    .child("No paired devices yet.")
                    .into_any_element(),
            )];
        }
        let now = SystemTime::now();
        devices
            .into_iter()
            .map(|device| {
                let seen = if device.connected {
                    "Connected now".to_string()
                } else {
                    let secs = now
                        .duration_since(device.last_seen)
                        .map_or(0, |d| d.as_secs());
                    format!("Last seen {}", ago_text(secs))
                };
                let id = device.id.clone();
                block(
                    p,
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(div().text_color(p.fg_emph.to_hsla()).child(device.name))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(p.muted.to_hsla())
                                        .child(if device.passkeys > 0 {
                                            format!("{seen} · Unlocks with a passkey")
                                        } else {
                                            seen
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .when(device.passkeys > 0, |d| {
                                    let id = device.id.clone();
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "remote-passkeys-{}",
                                            device.id
                                        )))
                                        .small()
                                        .label("Forget passkey")
                                        .on_click(
                                            move |_, _, cx| {
                                                remote::clear_passkeys(&id, cx);
                                            },
                                        ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "remote-revoke-{}",
                                        device.id
                                    )))
                                    .small()
                                    .label("Revoke")
                                    .on_click(
                                        move |_, _, cx| {
                                            remote::revoke(&id, cx);
                                        },
                                    ),
                                ),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}

const LAN_WARNING: &str = "The local network uses plain http: anyone on that network can read the traffic, including the pairing code. Use it on a network you trust.";

/// Data sent to phones: the total, its rate, and the biggest kinds.
fn traffic_block(report: &remote::TrafficReport, p: &Palette) -> AnyElement {
    let secs = report.since.elapsed().as_secs().max(1);
    let sent = report.sent_bytes();
    let per_hour = sent.saturating_mul(3600) / secs;
    let summary = format!(
        "{} sent in {} (about {} an hour). {} received.",
        bytes_text(sent),
        span_text(secs),
        bytes_text(per_hour),
        bytes_text(report.received_bytes),
    );
    let mut list = div().flex().flex_col().gap(px(2.)).mt(px(6.));
    for r in report.sent.iter().take(TRAFFIC_ROWS) {
        list = list.child(
            div()
                .flex()
                .justify_between()
                .gap(px(12.))
                .text_size(px(12.))
                .child(div().text_color(p.muted.to_hsla()).child(r.label.clone()))
                .child(
                    div()
                        .font_family(TERMINAL_FAMILY)
                        .text_color(p.fg.to_hsla())
                        .child(format!("{} · {}×", bytes_text(r.bytes), r.count)),
                ),
        );
    }
    block(
        p,
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_color(p.fg_emph.to_hsla())
                            .child("Data sent to phones"),
                    )
                    .child(
                        Button::new("remote-traffic-reset")
                            .small()
                            .label("Reset")
                            .on_click(|_, _, cx| remote::reset_traffic(cx)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted.to_hsla())
                    .child(summary),
            )
            .child(list)
            .into_any_element(),
    )
}

/// `45 s`, `12 min`, `3 h 5 min`.
fn span_text(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// `512 B`, `3.4 KB`, `12.0 MB`, `1.25 GB` (powers of 1024).
fn bytes_text(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.;
    let mut unit = 0;
    while v >= 1024. && unit + 1 < UNITS.len() {
        v /= 1024.;
        unit += 1;
    }
    if unit >= 2 && v < 10. {
        format!("{v:.2} {}", UNITS[unit])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// One bordered block in the section, like [`row`] without the label.
fn block(p: &Palette, child: AnyElement) -> AnyElement {
    div()
        .py(px(12.))
        .border_b_1()
        .border_color(p.line.to_hsla())
        .child(child)
        .into_any_element()
}

/// The served addresses, one line each with a Copy button, or what to do when there is none.
fn addresses_block(addresses: &[ServedAddress], p: &Palette) -> AnyElement {
    if addresses.is_empty() {
        return block(
            p,
            div()
                .text_color(p.warn.to_hsla())
                .child(
                    "No address is served. Start Tailscale, or turn on the local network option.",
                )
                .into_any_element(),
        );
    }
    let lines = addresses.iter().enumerate().map(|(i, a)| {
        let url = a.url.clone();
        let copy = url.clone();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(div().text_color(p.fg_emph.to_hsla()).child(url))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted.to_hsla())
                            .child(kind_label(a.kind)),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("remote-copy-{i}")))
                    .small()
                    .label("Copy")
                    .on_click(move |_, _, cx: &mut App| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    }),
            )
    });
    block(
        p,
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted.to_hsla())
                    .child("Served at"),
            )
            .children(lines)
            .into_any_element(),
    )
}

/// The HTTPS state of the Tailscale addresses; None when none is served.
fn https_line(
    addresses: &[ServedAddress],
    problem: Option<String>,
    p: &Palette,
) -> Option<AnyElement> {
    let tailscale = addresses
        .iter()
        .find(|a| a.kind == AddressKind::Tailscale)?;
    let (color, text) = match problem {
        Some(why) => (
            p.warn.to_hsla(),
            format!("Tailscale uses plain HTTP: {why}."),
        ),
        None if tailscale.url.starts_with("https://") => (
            p.muted.to_hsla(),
            "HTTPS with this PC's Tailscale certificate. Tailscale renews it.".to_owned(),
        ),
        None => return None,
    };
    Some(block(
        p,
        div().text_color(color).child(text).into_any_element(),
    ))
}

fn kind_label(kind: AddressKind) -> &'static str {
    match kind {
        AddressKind::Tailscale => "Tailscale",
        AddressKind::Lan => "LAN",
        AddressKind::Loopback => "This computer",
    }
}

/// "Allow this device?" with its answer buttons, for Settings and the toast. The phone-chosen name sits on a line
/// of its own in quotes, apart from the address and network kind the desktop knows for sure.
pub(crate) fn pairing_prompt(request: &remote::PairingRequest, cx: &App) -> AnyElement {
    let p = Theme::current(cx).palette();
    let (allow_id, deny_id) = (request.pair_id.clone(), request.pair_id.clone());
    let line = |text: String, color: Hsla| div().text_size(px(12.)).text_color(color).child(text);
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .min_w_0()
        .child(
            div()
                .text_color(p.fg_emph.to_hsla())
                .child("A device asks to pair. Its name:"),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_emph.to_hsla())
                .child(format!("\u{201c}{}\u{201d}", request.name)),
        )
        .child(line(pairing_source(request), p.muted.to_hsla()))
        .child(line(
            format!(
                "Match words: {}. Allow only if the phone in your hand shows the same.",
                request.word
            ),
            p.fg.to_hsla(),
        ))
        .child(
            div()
                .flex()
                .gap(px(6.))
                .pt(px(2.))
                .child(
                    Button::new(SharedString::from(format!(
                        "remote-allow-{}",
                        request.pair_id
                    )))
                    .small()
                    .primary()
                    .label("Allow")
                    .on_click(move |_, _, cx| remote::decide_pairing(&allow_id, true, cx)),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "remote-deny-{}",
                        request.pair_id
                    )))
                    .small()
                    .label("Deny")
                    .on_click(move |_, _, cx| remote::decide_pairing(&deny_id, false, cx)),
                ),
        )
        .into_any_element()
}

/// Where a pairing request came from: the Tailscale device and its account, or the network kind and address.
fn pairing_source(request: &remote::PairingRequest) -> String {
    match &request.tailscale {
        Some(peer) => {
            let mut parts = vec![format!("Tailscale device {}", peer.device)];
            if !peer.login.is_empty() {
                parts.push(peer.login.clone());
            }
            parts.push(request.ip.to_string());
            parts.join(" · ")
        }
        None => {
            let kind = AddressKind::of(request.ip).map_or("Address", kind_label);
            format!("{kind} {}", request.ip)
        }
    }
}

/// The pairing code while it has not expired.
fn live_code(cx: &App) -> Option<PairingCode> {
    remote::pairing_code(cx).filter(|c| c.expires > Instant::now())
}

/// A port from the text field; 0 and non-numbers are refused.
fn parse_port(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|&p| p != 0)
}

/// `123 456`, easier to read out and to type.
fn spaced_code(code: &str) -> String {
    let mid = code.len() / 2;
    if code.len() == 6 && code.is_char_boundary(mid) {
        format!("{} {}", &code[..mid], &code[mid..])
    } else {
        code.to_string()
    }
}

fn expires_text(secs: u64) -> String {
    format!("Expires in {secs} s")
}

/// "just now", "3 min ago", "2 h ago", "4 d ago".
fn ago_text(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// Dark modules of the QR for `text`, row by row, and the side length in modules.
fn qr_modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let modules = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some((width, modules))
}

/// The QR as black quads on a white square with a quiet zone. Black and white in every theme, so
/// phone cameras can read it.
fn qr_element(text: &str) -> AnyElement {
    let Some((width, modules)) = qr_modules(text) else {
        return div()
            .child("The code is too long for a QR.")
            .into_any_element();
    };
    let total = width + 2 * QUIET_ZONE;
    // Whole pixels per module keep the edges crisp.
    let cell = (QR_SIDE / total as f32).floor().max(1.);
    let side = cell * total as f32;
    let canvas = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let white = Hsla {
                h: 0.,
                s: 0.,
                l: 1.,
                a: 1.,
            };
            let black = Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: 1.,
            };
            window.paint_quad(fill(bounds, white));
            let origin = bounds.origin;
            let quiet = QUIET_ZONE as f32 * cell;
            for y in 0..width {
                // One quad per run of dark modules in the row.
                let mut x = 0;
                while x < width {
                    if !modules[y * width + x] {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < width && modules[y * width + x] {
                        x += 1;
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                origin.x + px(quiet + start as f32 * cell),
                                origin.y + px(quiet + y as f32 * cell),
                            ),
                            size(px((x - start) as f32 * cell), px(cell)),
                        ),
                        black,
                    ));
                }
            }
        },
    );
    div()
        .w(px(side))
        .h(px(side))
        .flex_none()
        .child(canvas.size_full())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_reads_in_the_largest_unit() {
        assert_eq!(ago_text(5), "just now");
        assert_eq!(ago_text(60), "1 min ago");
        assert_eq!(ago_text(3 * 60 + 20), "3 min ago");
        assert_eq!(ago_text(2 * 3600), "2 h ago");
        assert_eq!(ago_text(4 * 86_400), "4 d ago");
    }

    #[test]
    fn byte_sizes() {
        assert_eq!(bytes_text(512), "512 B");
        assert_eq!(bytes_text(3 * 1024 + 400), "3.4 KB");
        assert_eq!(bytes_text(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(bytes_text(1280 * 1024 * 1024), "1.25 GB");
        assert_eq!(bytes_text(300 * 1024 * 1024), "300.0 MB");
    }

    #[test]
    fn countdown_text() {
        assert_eq!(expires_text(120), "Expires in 120 s");
        assert_eq!(expires_text(0), "Expires in 0 s");
    }

    #[test]
    fn code_is_split_in_halves() {
        assert_eq!(spaced_code("123456"), "123 456");
        assert_eq!(spaced_code("12"), "12");
    }

    #[test]
    fn ports_need_a_number_from_1_to_65535() {
        assert_eq!(parse_port("7317"), Some(7317));
        assert_eq!(parse_port("0"), None);
        assert_eq!(parse_port("70000"), None);
        assert_eq!(parse_port("abc"), None);
    }

    #[test]
    fn qr_matrix_is_square_and_a_valid_size() {
        let (width, modules) = qr_modules("http://100.64.1.2:7317/#pair=123456").unwrap();
        assert_eq!(modules.len(), width * width);
        assert!(width >= 21 && (width - 17) % 4 == 0);
        assert!(modules.iter().any(|&m| m) && modules.iter().any(|&m| !m));
    }
}
