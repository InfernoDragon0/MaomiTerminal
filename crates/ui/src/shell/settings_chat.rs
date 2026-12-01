//! Settings > Claude: the Agent SDK install, the Node and `claude` paths, and the defaults for
//! new Claude tabs.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use maomi_chat::HostError;
use maomi_chat::protocol::{EFFORTS, Mode, SdkStatus};

use super::chat::host;
use super::settings_page::{SegItem, row, section, segmented};
use crate::Theme;
use crate::settings;

/// What the SDK check last found.
enum Sdk {
    Checking,
    NoNode,
    Failed(String),
    Known(SdkStatus),
}

pub struct ClaudeSection {
    sdk: Sdk,
    /// Newest SDK version on npm, when the sidecar could tell.
    latest: Option<String>,
    installing: bool,
    install_error: Option<String>,
    node: Entity<InputState>,
    claude: Entity<InputState>,
    idle: Entity<InputState>,
    model: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl ClaudeSection {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = settings::config(cx).claude;
        let (node_found, claude_found) = host::found_paths(cx);
        let path_text = |p: &Option<std::path::PathBuf>| {
            p.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        let node_hint = node_found
            .as_ref()
            .map_or("node on PATH".to_string(), |p| p.display().to_string());
        let claude_hint = claude_found
            .as_ref()
            .map_or("claude on PATH".to_string(), |p| p.display().to_string());

        let node = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(node_hint)
                .default_value(path_text(&config.node))
        });
        let claude = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(claude_hint)
                .default_value(path_text(&config.claude))
        });
        let idle = cx.new(|cx| {
            InputState::new(window, cx)
                .step(5.0)
                .min(0.0)
                .max(1440.0)
                .default_value(config.idle_close_minutes.to_string())
        });
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Claude Code's default")
                .default_value(config.model.clone().unwrap_or_default())
        });

        let subscriptions = vec![
            cx.subscribe_in(&node, window, |this, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                let text = input.read(cx).value().trim().to_string();
                let changed = settings::config(cx)
                    .claude
                    .node
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    != (!text.is_empty()).then(|| text.clone());
                settings::update_config(cx, |c| {
                    c.claude.node = (!text.is_empty()).then(|| text.into());
                });
                this.after_path_change(changed, cx);
            }),
            cx.subscribe_in(&claude, window, |this, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                let text = input.read(cx).value().trim().to_string();
                let changed = settings::config(cx)
                    .claude
                    .claude
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    != (!text.is_empty()).then(|| text.clone());
                settings::update_config(cx, |c| {
                    c.claude.claude = (!text.is_empty()).then(|| text.into());
                });
                this.after_path_change(changed, cx);
            }),
            cx.subscribe_in(&idle, window, |_, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                if let Ok(minutes) = input.read(cx).value().trim().parse::<u32>() {
                    settings::update_config(cx, |c| c.claude.idle_close_minutes = minutes);
                }
            }),
            cx.subscribe_in(&model, window, |_, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                let text = input.read(cx).value().trim().to_string();
                settings::update_config(cx, |c| {
                    c.claude.model = (!text.is_empty()).then_some(text)
                });
            }),
            cx.observe_global::<settings::Settings>(|_, cx| cx.notify()),
        ];

        let mut this = Self {
            sdk: Sdk::Checking,
            latest: None,
            installing: false,
            install_error: None,
            node,
            claude,
            idle,
            model,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// A changed path only matters to a sidecar that never started; running chats keep theirs.
    fn after_path_change(&mut self, changed: bool, cx: &mut Context<Self>) {
        if changed && matches!(self.sdk, Sdk::NoNode | Sdk::Failed(_)) {
            host::stop(cx);
            self.refresh(cx);
        }
    }

    /// Asks the sidecar for the SDK state and the newest version. Never installs.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.sdk = Sdk::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sidecar = this.update(cx, |_, cx| host::sidecar(cx));
            let sidecar = match sidecar {
                Ok(Ok(sidecar)) => sidecar,
                Ok(Err(err)) => {
                    _ = this.update(cx, |this, cx| {
                        this.sdk = match err {
                            HostError::NoNode => Sdk::NoNode,
                            other => Sdk::Failed(other.to_string()),
                        };
                        cx.notify();
                    });
                    return;
                }
                Err(_) => return,
            };
            let status = sidecar
                .call::<SdkStatus>("sdkStatus", serde_json::json!([]))
                .await;
            let latest = match &status {
                Ok(_) => sidecar
                    .call::<Option<String>>("sdkLatest", serde_json::json!([]))
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            _ = this.update(cx, |this, cx| {
                this.sdk = match status {
                    Ok(status) => Sdk::Known(status),
                    Err(err) => Sdk::Failed(err.to_string()),
                };
                this.latest = latest;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs npm install through the sidecar; only started by a click.
    fn install(&mut self, version: Option<String>, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        self.installing = true;
        self.install_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sidecar = this.update(cx, |_, cx| host::sidecar(cx));
            let result = match sidecar {
                Ok(Ok(sidecar)) => {
                    let args = match &version {
                        Some(v) => serde_json::json!([v]),
                        None => serde_json::json!([]),
                    };
                    sidecar.call::<SdkStatus>("sdkInstall", args).await
                }
                Ok(Err(err)) => Err(err),
                Err(_) => return,
            };
            _ = this.update(cx, |this, cx| {
                this.installing = false;
                match result {
                    Ok(status) => this.sdk = Sdk::Known(status),
                    Err(err) => this.install_error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sdk_row(&self, p: &crate::Palette, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str,
                      label: &'static str,
                      version: Option<String>,
                      cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .primary()
                .label(if self.installing {
                    "Installing…"
                } else {
                    label
                })
                .loading(self.installing)
                .disabled(self.installing)
                .on_click(cx.listener(move |this, _, _, cx| this.install(version.clone(), cx)))
                .into_any_element()
        };
        let retry = |cx: &mut Context<Self>| {
            Button::new("claude-sdk-retry")
                .small()
                .label("Retry")
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                .into_any_element()
        };
        let (hint, control): (String, Option<AnyElement>) = match &self.sdk {
            Sdk::Checking => ("Checking…".into(), None),
            Sdk::NoNode => (
                "Node.js not found. Install Node.js or set its path below.".into(),
                Some(retry(cx)),
            ),
            Sdk::Failed(err) => (err.clone(), Some(retry(cx))),
            Sdk::Known(s) => match s.status.as_str() {
                "ready" => {
                    let version = s.version.clone().unwrap_or_default();
                    match self.latest.as_ref().filter(|l| is_newer(l, &version)) {
                        Some(latest) => (
                            format!("Installed v{version}. v{latest} is available."),
                            Some(button(
                                "claude-sdk-update",
                                "Update",
                                Some(latest.clone()),
                                cx,
                            )),
                        ),
                        None => (format!("Installed v{version}"), None),
                    }
                }
                "outdated" => (
                    format!(
                        "Outdated (v{} installed, wants {})",
                        s.version.clone().unwrap_or_default(),
                        s.wanted
                    ),
                    Some(button("claude-sdk-update", "Update", None, cx)),
                ),
                _ => (
                    "Not installed".into(),
                    Some(button("claude-sdk-install", "Install", None, cx)),
                ),
            },
        };
        let hint = match &self.install_error {
            Some(err) => format!("Install failed: {err}"),
            None if self.installing => "Installing with npm. This can take a few minutes.".into(),
            None => hint,
        };
        row(
            "Claude Agent SDK",
            Some(hint),
            p,
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(control)
                .into_any_element(),
        )
    }
}

/// True when dotted version `a` is above `b`; falls back to "different" when not numeric.
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> {
        v.split(['.', '-'])
            .take(3)
            .map(|part| part.parse().ok())
            .collect()
    };
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a > b,
        _ => a != b,
    }
}

impl Render for ClaudeSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Theme::current(cx).palette();
        let config = settings::config(cx).claude;

        let mut rows = vec![self.sdk_row(p, cx)];
        if let Sdk::Known(s) = &self.sdk
            && s.claude_older
        {
            rows.push(row(
                "Claude CLI is older than the SDK's",
                Some(format!(
                    "The claude CLI is v{}; the SDK bundles v{}. Update the CLI or point to a newer one below.",
                    s.claude_version.clone().unwrap_or_default(),
                    s.cli_version.clone().unwrap_or_default()
                )),
                p,
                div().into_any_element(),
            ));
        }

        rows.push(row(
            "Node path",
            Some("Empty = auto-detect. Saved on Enter. Applies to new Claude tabs after restart."),
            p,
            div()
                .w(px(320.))
                .child(Input::new(&self.node))
                .into_any_element(),
        ));
        rows.push(row(
            "Claude CLI path",
            Some("Empty = auto-detect. Saved on Enter. Applies to new Claude tabs after restart."),
            p,
            div()
                .w(px(320.))
                .child(Input::new(&self.claude))
                .into_any_element(),
        ));
        rows.push(row(
            "Close idle chats after",
            Some("Minutes without activity before a chat process stops. 0 = never."),
            p,
            div()
                .w(px(120.))
                .child(NumberInput::new(&self.idle))
                .into_any_element(),
        ));
        rows.push(row(
            "Default model",
            Some("Empty = Claude Code's default. Saved on Enter."),
            p,
            div()
                .w(px(240.))
                .child(Input::new(&self.model))
                .into_any_element(),
        ));

        let efforts = std::iter::once(None)
            .chain(EFFORTS.into_iter().map(Some))
            .map(|e| {
                let on = config.effort.as_deref() == e;
                let label: SharedString = e.unwrap_or("Default").into();
                SegItem {
                    id: SharedString::from(format!("seg-claude-effort-{label}")),
                    label,
                    on,
                    enabled: true,
                    on_click: Box::new(move |_, cx| {
                        settings::update_config(cx, |c| c.claude.effort = e.map(str::to_string));
                    }),
                }
            });
        rows.push(row(
            "Default effort",
            Some("How hard Claude thinks. Default leaves it to Claude Code."),
            p,
            segmented(efforts, p),
        ));

        let current = Mode::from_wire(&config.mode).unwrap_or_default();
        let modes = Mode::ALL.map(|m| SegItem {
            id: SharedString::from(format!("seg-claude-mode-{}", m.wire())),
            label: m.label().into(),
            on: m == current,
            enabled: true,
            on_click: Box::new(move |_, cx| {
                settings::update_config(cx, |c| c.claude.mode = m.wire().to_string());
            }),
        });
        rows.push(row(
            "Default permission mode",
            Some(current.description()),
            p,
            segmented(modes, p),
        ));

        section("Claude", p, rows)
    }
}
