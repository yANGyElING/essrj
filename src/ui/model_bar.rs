//! The sidebar footer: which model an agent is launched with, and how hard it
//! is told to think.
//!
//! Selections are pane-local; the saved default is only for future sessions.
//! Managed Pi confirms adoption independently of model_select, under a stable
//! pane, process instance, selection revision and configuration revision.

use gpui::{
    AnimationExt as _, AnyElement, Context, MouseButton, SharedString, Window, canvas,
    div, prelude::*, px, radians,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};

use crate::core::config::Config;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::sidebar_motion::{MOVE, STATE, sticky, sticky_animation};
#[cfg(test)]
use tty7_core::core::agent_provider::AgentProvider;

/// Stable local pane captured at click time, with an explicit running/startup
/// distinction. `None` as a whole means no local managed destination.
struct ModelSelectionTarget {
    pane_id: u64,
    instance_id: Option<String>,
    native: Option<tty7_core::core::client_control::ClientState>,
}

/// The model a click just asked this pane to use, drawn immediately even
/// though the running Pi has not confirmed it yet. Native Pi only reports a
/// model after it adopts one, so without this overlay the footer would keep
/// the previous label until the next poll — the switch would look ignored
/// exactly while a turn is running.
pub(crate) struct SelectionIntent {
    pub(crate) provider_uuid: uuid::Uuid,
    /// The provider id the native client will report back (`tty7-…`).
    pub(crate) provider_pi_id: String,
    pub(crate) model: String,
    /// The native command this intent is waiting on. `None` once the click has
    /// been written as a managed route file, where the target is authoritative.
    pub(crate) command_id: Option<String>,
    /// Client sequence the click was based on. A state published later that
    /// names a different model means Pi went its own way; the intent yields.
    pub(crate) base_sequence: Option<u64>,
    pub(crate) at: std::time::Instant,
}

/// Long enough for a busy native turn to reach the next request boundary,
/// short enough that a dead Pi does not pin a selection forever. Managed
/// clicks settle on the route target long before this.
const SELECTION_INTENT_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl SelectionIntent {
    /// Whether the running pane has caught up (or moved somewhere else), so
    /// the optimistic display must yield to what the pane actually reports.
    fn settled(&self, state: Option<&crate::core::provider_runtime::RouteState>) -> bool {
        use crate::core::provider_runtime::RouteState;
        if self.at.elapsed() > SELECTION_INTENT_TTL {
            return true;
        }
        match state {
            None => false,
            Some(RouteState::Native(client)) => {
                let matches_pick =
                    client.actual.provider == self.provider_pi_id && client.actual.id == self.model;
                if matches_pick {
                    return true;
                }
                // Our command is still waiting its turn: keep showing the pick.
                if self.command_id.is_some()
                    && client.command_id == self.command_id
                    && client.status == "waiting"
                {
                    return false;
                }
                // Our command lost (bridge reported error/superseded) or Pi
                // published a different model since the click: Pi's state wins.
                if self.command_id.is_some() && client.command_id == self.command_id {
                    return matches!(client.status.as_str(), "error" | "superseded");
                }
                match self.base_sequence {
                    Some(base) => client.sequence > base,
                    None => false,
                }
            }
            Some(RouteState::Waiting(target) | RouteState::Confirmed(target, _)) => {
                target.provider_uuid != self.provider_uuid.to_string() || target.id != self.model
            }
            Some(RouteState::Startup { provider_uuid, id }) => {
                provider_uuid != &self.provider_uuid.to_string() || id != &self.model
            }
            Some(RouteState::Unmanaged | RouteState::Unavailable) => true,
        }
    }
}

/// One dropdown group, lifted out of the config so the render is not holding a
/// borrow of it while it builds click handlers that need `cx` mutably.
///
/// Deliberately not the whole `AgentProvider`: copying that per frame would
/// mean copying an API key per frame, and nothing on screen needs one.
pub(crate) struct ProviderRow {
    pub(crate) id: uuid::Uuid,
    pub(crate) name: String,
    /// Stable Pi provider key for built-ins; custom providers fall back to name/icon matching.
    pub(crate) key: Option<String>,
    /// The id this row registers under inside a Pi pane when the sidebar's
    /// pick routes it there (`tty7-…`). A v2 switch reports this exact string
    /// back, so the confirmation maps to its row by full-string compare —
    /// the slug under `tty7-` is a lossy projection of the name, and a
    /// name like "BAI 中转" would never re-match after being slugified.
    /// No key material: it is a public identifier.
    pub(crate) pi_id: String,
    /// The two-letter monogram, derived from the name. Kept as a fallback
    /// when the brand SVG fails to load or is not a recognised provider.
    pub(crate) mark: String,
    /// The icon key in `PROVIDER_ICONS`, used to look up the brand SVG for
    /// the coloured mark in the trigger and the dropdown.
    pub(crate) icon: String,
    pub(crate) models: Vec<String>,
}

/// Which way a menu card is moving, and under what identity: rising out
/// of its trigger after a fresh open, or sinking back into it after a
/// close. The generation comes from the app's menu animation counter, stamped
/// at the transition so a later transition on another menu cannot
/// restart this one mid-flight.
pub(crate) struct MenuMotion {
    pub(crate) entering: bool,
    pub(crate) generation: u64,
    /// The opacity an exit starts from: 1 after a finished rise, or what the
    /// rise had drawn when it was interrupted.
    pub(crate) from: f32,
}

/// A rung on the thinking-strength ladder.
pub(crate) struct Effort {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    /// The demo gives each rung its own colour so the ladder reads as ordered
    /// at a glance. These are the demo's own values rather than theme tokens:
    /// the theme has no six-step ordinal scale, and a ramp assembled out of
    /// unrelated semantic tokens (info, success, warning, danger) would not
    /// read as ordered — it would read as five different meanings. They are
    /// tuned for the dark surface the sidebar has always been.
    pub(crate) rgb: u32,
}

const MINIMAL_EFFORT: Effort = Effort {
    id: "minimal",
    label: "Minimal",
    rgb: 0x6ea8dc,
};

/// Off first, Max last.
///
/// The demo hoists the current rung to the top of its menu; this does not. An
/// ordinal scale has to render in its own order — hoisting means the rungs
/// change places every time one is picked, so the position a user just learned
/// is wrong the next time they open it.
///
/// The five rungs from `low` up are the API's own effort levels. `off` is a
/// different axis — thinking disabled, not the weakest thinking — and is kept
/// here because a user reaching for "don't think about it" looks in this menu.
pub(crate) const EFFORTS: &[Effort] = &[
    Effort {
        id: "off",
        label: "Off",
        rgb: 0x3d434d,
    },
    Effort {
        id: "low",
        label: "Low",
        rgb: 0x6ea8dc,
    },
    Effort {
        id: "medium",
        label: "Med",
        rgb: 0x4fbf8a,
    },
    Effort {
        id: "high",
        label: "High",
        rgb: 0x3aa6a0,
    },
    Effort {
        id: "xhigh",
        label: "X-High",
        rgb: 0xe59a3c,
    },
    Effort {
        id: "max",
        label: "Max",
        rgb: 0xe5534b,
    },
];

/// Sample only this window's local panes. The ACK transport never changes focus
/// or a route, and a late result cannot become another pane's state.
pub(crate) fn watch_model_routes(cx: &mut Context<Tty7App>) {
    cx.spawn(async move |this, cx| {
        let mut notified = std::collections::HashSet::new();
        let mut adopted = std::collections::HashSet::new();
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let (epoch, panes) = match this.update(cx, |this, cx| {
                let panes = this
                    .tabs
                    .iter()
                    .flat_map(|tab| tab.pane.terminals())
                    .filter_map(|pane| {
                        let pane = pane.read(cx);
                        pane.remote_context().is_none().then_some(pane.pane_id)
                    })
                    .collect::<Vec<_>>();
                (this.model_route_epoch, panes)
            }) {
                Ok(panes) => panes,
                Err(_) => break,
            };
            let states: std::collections::HashMap<u64, crate::core::provider_runtime::RouteState> =
                cx.background_executor()
                    .spawn(async move {
                        panes
                            .into_iter()
                            .map(|pane| {
                                let state = crate::core::provider_runtime::read_state(pane)
                                    .unwrap_or(
                                        crate::core::provider_runtime::RouteState::Unavailable,
                                    );
                                (pane, state)
                            })
                            .collect()
                    })
                    .await;
            if this
                .read_with(cx, |this, _| this.model_route_epoch != epoch)
                .unwrap_or(true)
            {
                continue;
            }
            let mut adjustments = Vec::new();
            for state in states.values() {
                if let crate::core::provider_runtime::RouteState::Confirmed(target, ack) = state
                    && ack.status == "adopted"
                    && let Some(thinking) = &ack.thinking
                    && thinking.requested != thinking.effective
                {
                    let identity = format!(
                        "{}:{}:{}:{}:{}:{}",
                        target.pane_id,
                        target.instance_id,
                        target.selection_revision,
                        target.config_revision,
                        thinking.command_revision.as_deref().unwrap_or("startup"),
                        thinking.requested
                    );
                    if notified.insert(identity) {
                        adjustments.push((target.pane_id, thinking.effective.clone()));
                    }
                }
            }
            // A `/model` pick inside managed Pi is adopted once per command
            // revision as the saved default — the same write a sidebar click
            // makes — so new panes start on what the user last chose.
            let mut adoptions = Vec::new();
            for state in states.values() {
                if let crate::core::provider_runtime::RouteState::Confirmed(target, ack) = state
                    && ack.status == "adopted"
                    && target.source.as_deref() == Some("model-command")
                {
                    let identity = format!("{}:{}", target.pane_id, target.selection_revision);
                    if adopted.insert(identity) {
                        adoptions.push((target.provider_uuid.clone(), target.id.clone()));
                    }
                }
            }
            adoptions.sort();
            if this
                .update_in(cx, |this, window, cx| {
                    if this.model_route_epoch != epoch {
                        return;
                    }
                    for (pane, effective) in adjustments {
                        use gpui_component::WindowExt as _;
                        let pane = pane.to_string();
                        window.push_notification(
                            crate::ui::i18n::t_fmt(
                                L10nKey::ModelThinkingAdjusted,
                                &[("pane", &pane), ("level", &effective)],
                            ),
                            cx,
                        );
                    }
                    for (provider, model) in adoptions {
                        this.adopt_command_selection(&provider, &model, cx);
                    }
                    // Hand the optimistic pick back to the pane once it reports
                    // the same model, reports a different one, or times out.
                    let before = this.model_selection_intent.len();
                    this.model_selection_intent
                        .retain(|pane, intent| !intent.settled(states.get(pane)));
                    let intent_settled = this.model_selection_intent.len() != before;
                    if this.model_route_states != states {
                        this.model_route_states = states;
                        cx.notify();
                    } else if intent_settled {
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

impl Tty7App {
    /// The active pane's just-made selection, until the pane reports it.
    fn selection_intent(&self, cx: &gpui::App) -> Option<&SelectionIntent> {
        self.model_selection_intent.get(&self.active_pane_id(cx)?)
    }

    fn native_client(
        &self,
        cx: &gpui::App,
    ) -> Option<&tty7_core::core::client_control::ClientState> {
        match self.model_route_states.get(&self.active_pane_id(cx)?)? {
            crate::core::provider_runtime::RouteState::Native(client) => Some(client),
            _ => None,
        }
    }

    fn managed_model_target(
        &self,
        pane: u64,
    ) -> Option<&crate::core::provider_runtime::RouteTarget> {
        use crate::core::provider_runtime::RouteState;
        match self.model_route_states.get(&pane)? {
            RouteState::Waiting(target) | RouteState::Confirmed(target, _) => Some(target),
            _ => None,
        }
    }

    /// Shell launch preferences must never masquerade as a live agent route.
    fn startup_model(&self, cx: &gpui::App) -> Option<(&str, &str)> {
        if self.active_agent_session(cx).is_some() {
            return None;
        }
        let pane = self.active_pane_id(cx)?;
        match self.model_route_states.get(&pane)? {
            crate::core::provider_runtime::RouteState::Startup { provider_uuid, id } => {
                Some((provider_uuid, id))
            }
            _ => None,
        }
    }

    /// Capture the local pane even before Pi runs. An existing process is
    /// identified independently of its possibly unavailable route/ACK.
    fn model_instance_target_at(
        &self,
        directory: &std::path::Path,
        cx: &gpui::App,
    ) -> anyhow::Result<Option<ModelSelectionTarget>> {
        let Some(pane) = self.active_pane_id(cx) else {
            return Ok(None);
        };
        let local = self.tabs.get(self.active).is_some_and(|tab| {
            tab.pane.terminals().iter().any(|terminal| {
                let terminal = terminal.read(cx);
                terminal.pane_id == pane && terminal.remote_context().is_none()
            })
        });
        if !local {
            return Ok(None);
        }
        if let Some(client) = tty7_core::core::client_control::read_state_at(pane, directory)? {
            return Ok(Some(ModelSelectionTarget {
                pane_id: pane,
                instance_id: Some(client.instance_id.clone()),
                native: Some(client),
            }));
        }
        let instance = crate::core::provider_runtime::read_instance_target_at(pane, directory)?;
        if instance.is_none() && self.active_agent_session(cx).is_some() {
            return Ok(None); // An unmanaged agent is not a shell startup destination.
        }
        Ok(Some(ModelSelectionTarget {
            pane_id: pane,
            instance_id: instance.map(|target| target.instance_id),
            native: None,
        }))
    }

    /// One selection transaction, shared by the click handler and window tests.
    /// The target is already captured; this function never consults focus.
    fn save_model_selection_at(
        &mut self,
        from: uuid::Uuid,
        pick: &str,
        target: Option<&ModelSelectionTarget>,
        directory: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<bool> {
        if let Some(client) = target.and_then(|target| target.native.as_ref()) {
            let provider = cx
                .global::<Config>()
                .agent_providers
                .iter()
                .find(|provider| provider.id == from && provider.routable())
                .ok_or_else(|| anyhow::anyhow!("Provider is no longer available"))?;
            let provider_id = provider.pi_provider_id();
            // A failed write must not leave an earlier optimistic pick on screen.
            self.model_selection_intent.remove(&client.pane_id);
            crate::core::provider_runtime::publish_providers_at(cx.global::<Config>(), directory)?;
            let command_id = tty7_core::core::client_control::select_model_at(
                client,
                &provider_id,
                pick,
                directory,
            )?;
            self.model_route_epoch = self.model_route_epoch.wrapping_add(1);
            self.model_route_states.insert(
                client.pane_id,
                crate::core::provider_runtime::read_state_at(client.pane_id, directory)?,
            );
            self.model_selection_intent.insert(
                client.pane_id,
                SelectionIntent {
                    provider_uuid: from,
                    provider_pi_id: provider_id,
                    model: pick.to_owned(),
                    command_id: Some(command_id),
                    base_sequence: Some(client.sequence),
                    at: std::time::Instant::now(),
                },
            );
            return Ok(true);
        }
        // Block this pane before any persistent selection/default change. Hold
        // its lifecycle guard until publication so start/close cannot retarget
        // a shell click or let an old click unlock a replacement process.
        let update = if let Some(target) = target {
            // A native pick from an earlier process must not outlive this click.
            self.model_selection_intent.remove(&target.pane_id);
            self.model_route_epoch = self.model_route_epoch.wrapping_add(1);
            self.model_route_states.insert(
                target.pane_id,
                crate::core::provider_runtime::RouteState::Unavailable,
            );
            Some(crate::core::provider_runtime::begin_selection_update_at(
                target.pane_id,
                target.instance_id.as_deref(),
                directory,
            )?)
        } else {
            None
        };
        let previous = cx.global::<Config>().clone();
        let cfg = cx.global_mut::<Config>();
        if cfg.agent_model.as_deref() != Some(pick) || cfg.agent_provider != Some(from) {
            cfg.agent_model = Some(pick.to_owned());
            cfg.agent_provider = Some(from);
            if let Err(error) = cfg.try_save() {
                *cfg = previous;
                return Err(error.into());
            }
        }
        let Some(target) = target else {
            return Ok(false);
        };
        // A pre-click background read cannot restore the old selection/ACK.
        self.model_route_epoch = self.model_route_epoch.wrapping_add(1);
        let provider = cx
            .global::<Config>()
            .agent_providers
            .iter()
            .find(|provider| provider.id == from)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Provider is no longer available"))?;
        let result = (|| {
            crate::core::provider_runtime::publish_providers_at(cx.global::<Config>(), directory)?;
            update
                .expect("a local target has a selection barrier")
                .commit(&provider, pick)?;
            crate::core::provider_runtime::read_state_at(target.pane_id, directory)
        })();
        match result {
            Ok(state) => {
                self.model_route_states.insert(target.pane_id, state);
                Ok(true)
            }
            Err(error) => {
                self.model_route_states.insert(
                    target.pane_id,
                    crate::core::provider_runtime::RouteState::Unavailable,
                );
                Err(error)
            }
        }
    }

    /// A `/model` pick inside managed Pi is the same deliberate choice as a
    /// sidebar click: make it the saved default for future sessions. Only a
    /// provider that still exists is adopted — the pane's live route shows the
    /// pick either way, and a dangling default would break new panes.
    fn adopt_command_selection(
        &mut self,
        provider_uuid: &str,
        model: &str,
        cx: &mut Context<Self>,
    ) {
        let Ok(provider) = uuid::Uuid::parse_str(provider_uuid) else {
            return;
        };
        let existing = cx.global::<Config>();
        if existing.agent_provider == Some(provider)
            && existing.agent_model.as_deref() == Some(model)
        {
            return;
        }
        if !existing
            .agent_providers
            .iter()
            .any(|candidate| candidate.id == provider)
        {
            return;
        }
        let previous = existing.clone();
        let config = cx.global_mut::<Config>();
        config.agent_provider = Some(provider);
        config.agent_model = Some(model.to_owned());
        if config.try_save().is_err() {
            *config = previous;
        }
    }

    /// Every routable provider that has at least one model to offer.
    ///
    /// The list is the user's curation — `picker_models`: the checked set
    /// when the provider has been curated, the typed/preset list while it
    /// has not. Never the live `/models` answer: the menu is offline and
    /// instant, and the live query is the settings page's editing aid (see
    /// `model_fetch`). A provider left with nothing to show — checked empty,
    /// or never given a list — is dropped rather than drawn as a group that
    /// expands into nothing.
    pub(crate) fn provider_rows(&self, cx: &gpui::App) -> Vec<ProviderRow> {
        cx.global::<Config>()
            .agent_providers
            .iter()
            .filter(|p| p.routable())
            .filter_map(|p| {
                let models: Vec<String> = p
                    .picker_models()
                    .iter()
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .collect();
                (!models.is_empty()).then(|| ProviderRow {
                    id: p.id,
                    name: p.name.clone(),
                    key: p.builtin.clone(),
                    pi_id: p.pi_provider_id(),
                    mark: p.mark(),
                    icon: p.icon.clone(),
                    models,
                })
            })
            .collect()
    }

    /// The model the picker is showing, or `None` when nothing is configured.
    ///
    /// A stored selection wins even if it no longer appears in any list — a
    /// model dropped from a relay's line-up should show as what it is, not be
    /// silently swapped for a neighbour — but only while its provider can
    /// route (see `Config::effective_agent_model`): one left half-filled, key
    /// not typed yet, counts as no selection until the key arrives.
    pub(crate) fn current_model(&self, cx: &gpui::App) -> Option<String> {
        // The click is the user's answer; show it before the running Pi has
        // had a chance to adopt it.
        if let Some(intent) = self.selection_intent(cx) {
            return Some(intent.model.clone());
        }
        if let Some(client) = self.native_client(cx) {
            return (!client.actual.id.is_empty()).then(|| client.actual.id.clone());
        }
        if let Some(pane) = self.active_pane_id(cx) {
            if let Some(target) = self.managed_model_target(pane) {
                return Some(target.id.clone());
            }
            if let Some((_, model)) = self.startup_model(cx) {
                return Some(model.to_owned());
            }
            return self
                .active_agent_session(cx)
                .and_then(|(_, state)| state.model)
                .filter(|model| !model.trim().is_empty());
        }
        if let Some((_, model)) = cx.global::<Config>().effective_agent_model() {
            return Some(model.to_string());
        }
        self.provider_rows(cx)
            .into_iter()
            .find_map(|row| row.models.into_iter().next())
    }

    /// The selection in effect as the dropdown marks it: a provider's row
    /// and the model on it. [`Self::current_model`] keeps only the model
    /// half — the trigger's label is a name — but the same id can be served
    /// by several relays, and a marker that ignores the provider lights
    /// them all up at once. Same tiers as `current_model`, keeping the
    /// provider each tier drops:
    /// 1. what the running Pi says it is on — its provider names the row;
    ///    a provider that names no row leaves the marker nowhere (the
    ///    model runs somewhere this menu does not offer, and marking a
    ///    look-alike row would claim otherwise), while a Pi that named no
    ///    provider at all falls back to the id alone;
    /// 2. the stored default, when its provider can route;
    /// 3. nothing configured — the first row's first model, the same
    ///    stand-in the trigger's label shows.
    pub(crate) fn current_route<'a>(
        &self,
        rows: &'a [ProviderRow],
        cx: &gpui::App,
    ) -> Option<(&'a ProviderRow, String)> {
        // The menu's marker follows the click immediately, exactly like the
        // trigger label: waiting for adoption would make a running pane look
        // like the switch was refused.
        if let Some(intent) = self.selection_intent(cx) {
            return rows
                .iter()
                .find(|row| row.id == intent.provider_uuid)
                .map(|row| (row, intent.model.clone()));
        }
        if let Some(client) = self.native_client(cx) {
            return rows
                .iter()
                .find(|row| row.pi_id == client.actual.provider)
                .map(|row| (row, client.actual.id.clone()));
        }
        if let Some(pane) = self.active_pane_id(cx)
            && let Some(target) = self.managed_model_target(pane)
        {
            // A written selection is the pane's answer even before Pi's ACK:
            // the file is what the next request reads.
            if matches!(
                self.model_route_states.get(&pane),
                Some(crate::core::provider_runtime::RouteState::Unavailable)
            ) {
                return None;
            }
            return rows
                .iter()
                .find(|row| row.id.to_string() == target.provider_uuid)
                .map(|row| (row, target.id.clone()));
        }
        if let Some((_, state)) = self.active_agent_session(cx)
            && let Some(model) = state.model.filter(|m| !m.trim().is_empty())
        {
            // Pi named a provider: the ladder `live_provider_row` walks
            // for the trigger's mark — full-string pi_id first (a v2
            // switch reports it verbatim), then the bare-field matches
            // for providers Pi named itself. A provider that names no
            // row leaves the marker nowhere: the model runs somewhere
            // this menu does not offer, and marking a look-alike row
            // would claim otherwise.
            let row = if state
                .provider
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
            {
                self.live_provider_row(rows, cx)
            } else {
                // An ID alone cannot identify a relay. Do not mark a
                // look-alike provider as the running route.
                None
            };
            return row.map(|row| (row, model));
        }
        if let Some((provider, model)) = self.startup_model(cx) {
            return rows
                .iter()
                .find(|row| row.id.to_string() == provider)
                .map(|row| (row, model.to_owned()));
        }
        if self.active_pane_id(cx).is_some() {
            return None;
        }
        if let Some((provider, model)) = cx.global::<Config>().effective_agent_model() {
            // The stored selection wins even when its row is not offerable
            // here (routable, but no models listed): the marker simply has
            // nowhere to sit, not somewhere else to go.
            return rows
                .iter()
                .find(|row| row.id == provider.id)
                .map(|row| (row, model.to_string()));
        }
        rows.first()
            .and_then(|row| row.models.first().map(|model| (row, model.clone())))
    }

    fn live_provider_row<'a>(
        &self,
        rows: &'a [ProviderRow],
        cx: &gpui::App,
    ) -> Option<&'a ProviderRow> {
        // The trigger's mark answers the click first, like the label.
        if let Some(intent) = self.selection_intent(cx) {
            return rows.iter().find(|row| row.id == intent.provider_uuid);
        }
        if let Some(client) = self.native_client(cx) {
            return rows.iter().find(|row| row.pi_id == client.actual.provider);
        }
        if let Some(pane) = self.active_pane_id(cx)
            && let Some(target) = self.managed_model_target(pane)
        {
            return rows
                .iter()
                .find(|row| row.id.to_string() == target.provider_uuid);
        }
        if let Some((provider, _)) = self.startup_model(cx) {
            return rows.iter().find(|row| row.id.to_string() == provider);
        }
        let provider = self.active_agent_session(cx)?.1.provider?;
        // A v2 switch reports the registered id back verbatim (`tty7-…`);
        // full-string compare first, because the tail under `tty7-` is a
        // slug of the name and a slugified "BAI 中转" never equals "BAI
        // 中转". The bare-field matches stay for providers Pi named itself.
        if let Some(row) = rows.iter().find(|row| row.pi_id == provider) {
            return Some(row);
        }
        rows.iter().find(|row| {
            row.key
                .as_deref()
                .is_some_and(|key| key.eq_ignore_ascii_case(&provider))
                || row.name.eq_ignore_ascii_case(&provider)
                || row.icon.eq_ignore_ascii_case(&provider)
        })
    }

    /// The mark for the trigger's tile: the live pane provider wins, then the
    /// configured default is used when no running Pi has reported one.
    pub(crate) fn current_mark(&self, cx: &gpui::App) -> String {
        let rows = self.provider_rows(cx);
        if let Some(row) = self.live_provider_row(&rows, cx) {
            return row.mark.clone();
        }
        let has_live_state = self.active_pane_id(cx).is_some();
        if has_live_state {
            return "··".into();
        }
        if !has_live_state
            && let Some((provider, _)) = cx.global::<Config>().effective_agent_model()
            && let Some(row) = rows.iter().find(|r| r.id == provider.id)
        {
            return row.mark.clone();
        }
        let Some(model) = self.current_model(cx) else {
            return "··".to_string();
        };
        rows.iter()
            .find(|r| r.models.iter().any(|m| *m == model))
            .map(|r| r.mark.clone())
            .unwrap_or_else(|| "··".to_string())
    }

    /// The icon key behind [`Self::current_mark`].
    pub(crate) fn current_icon(&self, cx: &gpui::App) -> Option<String> {
        let rows = self.provider_rows(cx);
        let row = self.live_provider_row(&rows, cx).or_else(|| {
            if self.active_pane_id(cx).is_some() {
                return None;
            }
            let (provider, _) = cx.global::<Config>().effective_agent_model()?;
            rows.iter().find(|r| r.id == provider.id)
        });
        let row = row.or_else(|| {
            if self.active_pane_id(cx).is_some() {
                return None;
            }
            let model = self.current_model(cx)?;
            rows.iter().find(|r| r.models.iter().any(|m| *m == model))
        })?;
        row.icon.clone().into()
    }
}

impl Tty7App {
    /// Close the model dropdown: the flag drops now — everything that
    /// reads it (focus, seeding, pick handling) sees a closed menu — while
    /// the card itself lingers for one STATE fade back into its trigger.
    pub(crate) fn close_model_menu(&mut self, cx: &mut Context<Self>) {
        if self.model_menu_open {
            self.model_menu_open = false;
            let from = crate::ui::menu_fade::menu_enter_alpha(self.model_menu_at.take());
            self.start_menu_fade("model-menu-overlay", from, cx);
        }
    }

    /// Close the thinking-strength dropdown, same contract as the model
    /// menu's close.
    pub(crate) fn close_think_menu(&mut self, cx: &mut Context<Self>) {
        if self.think_menu_open {
            self.think_menu_open = false;
            let from = crate::ui::menu_fade::menu_enter_alpha(self.think_menu_at.take());
            self.start_menu_fade("think-menu-overlay", from, cx);
        }
    }

    fn confirmed_thinking(
        &self,
        cx: &gpui::App,
    ) -> Option<&crate::core::provider_runtime::ThinkingAck> {
        use crate::core::provider_runtime::RouteState;
        let pane = self.active_pane_id(cx)?;
        match self.model_route_states.get(&pane)? {
            RouteState::Confirmed(target, ack)
                if ack.status == "adopted" && target.matches(ack) =>
            {
                ack.thinking.as_ref()
            }
            _ => None,
        }
    }

    /// Managed panes display physical-model confirmation, never virtual-model guesses.
    pub(crate) fn current_effort(&self, cx: &gpui::App) -> &'static Effort {
        if let Some(client) = self.native_client(cx) {
            return effort_by_id(&client.actual.thinking).unwrap_or(&EFFORTS[0]);
        }
        if let Some(thinking) = self.confirmed_thinking(cx) {
            return effort_by_id(&thinking.effective).unwrap_or(&EFFORTS[0]);
        }
        if self
            .active_pane_id(cx)
            .is_some_and(|pane| self.managed_model_target(pane).is_some())
        {
            return &EFFORTS[0];
        }
        let live = self
            .active_agent_session(cx)
            .and_then(|(_, state)| state.thinking_level);
        let saved = cx.global::<Config>().agent_effort.as_deref();
        effort_by_id(live.as_deref().or(saved).unwrap_or("medium")).unwrap_or(&EFFORTS[2])
    }

    fn effort_available(&self, level: &str, cx: &gpui::App) -> bool {
        if let Some(thinking) = self.confirmed_thinking(cx) {
            return thinking
                .supported
                .iter()
                .any(|supported| supported == level);
        }
        // Only a positively identified shell may edit a startup preference.
        // Unavailable also covers live instances blocked by provider publication.
        match self.active_pane_id(cx) {
            Some(pane) => {
                matches!(
                    self.model_route_states.get(&pane),
                    Some(
                        crate::core::provider_runtime::RouteState::Unmanaged
                            | crate::core::provider_runtime::RouteState::Startup { .. }
                    )
                ) && self.active_agent_session(cx).is_none()
            }
            None => true,
        }
    }

    fn save_effort_selection_at(
        &mut self,
        effort: &Effort,
        target: Option<&ModelSelectionTarget>,
        directory: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let previous = cx.global::<Config>().clone();
        let config = cx.global_mut::<Config>();
        config.agent_effort = Some(effort.id.to_owned());
        if let Err(error) = config.try_save() {
            *config = previous;
            return Err(error.into());
        }
        if let Some(target) = target {
            crate::core::provider_runtime::select_effort_at(
                effort.id,
                target.pane_id,
                target.instance_id.as_deref(),
                directory,
            )?;
        }
        Ok(())
    }
}

fn effort_by_id(id: &str) -> Option<&'static Effort> {
    if id == "minimal" {
        Some(&MINIMAL_EFFORT)
    } else {
        EFFORTS.iter().find(|effort| effort.id == id)
    }
}

impl Tty7App {
    /// The sidebar's last row: the model trigger, and the thinking pill beside
    /// it. Compact padding keeps the footer from stealing list space.
    pub(crate) fn model_bar(
        &self,
        family: gpui::SharedString,
        scale: f32,
        leading: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let accent: gpui::Hsla =
            gpui::rgb(cx.global::<crate::ui::presets::ActiveAccent>().0).into();
        let sidebar_family = family.to_string();
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;

        let model = self.current_model(cx);
        let mark = self.current_mark(cx);
        let icon = self.current_icon(cx);
        let surface = cx.theme().background;
        let edge = cx.theme().border;
        let effort = self.current_effort(cx);
        // Nothing configured yet. The trigger becomes the way in rather than
        // showing a model that does not exist: with no provider there is no
        // list to open, so the click goes straight to where one is made.
        let unconfigured = self.provider_rows(cx).is_empty();
        let label = model.unwrap_or_else(|| {
            t(if unconfigured {
                L10nKey::SidebarAddProvider
            } else {
                L10nKey::SidebarManageModels
            })
            .to_string()
        });

        // Use the provider's brand mark, or its monogram for an unknown brand.
        let trigger_mark = icon
            .as_deref()
            .and_then(|key| crate::ui::sidebar_brand::provider_brand_mark(key, 15., surface, edge))
            .unwrap_or_else(|| {
                div()
                    .text_color(accent)
                    .text_size(px(9. * scale))
                    .font_weight(gpui::FontWeight::BOLD)
                    .font_family(sidebar_family.clone())
                    .child(mark)
                    .into_any_element()
            });

        let trigger = h_flex()
            .id("model-trigger")
            .when(cfg!(test), |trigger| {
                trigger.debug_selector(move || "model-bar-trigger".to_string())
            })
            .relative()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(7.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(hover))
            .child(
                canvas(
                    {
                        let cell = self.model_trigger_bounds.clone();
                        move |bounds, _window, _cx| cell.set(Some(bounds))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .child(trigger_mark),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(0.78125 * rem))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if unconfigured { muted } else { text })
                    .child(label),
            )
            .child(Icon::new(IconName::ChevronUp).size(px(12.)).text_color(dim))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                // No provider yet: open the place one is made, not an empty
                // dropdown that explains nothing.
                if unconfigured {
                    this.open_settings_section(
                        crate::ui::settings::SettingsSection::Providers,
                        window,
                        cx,
                    );
                    return;
                }
                // One at a time: the two cards would otherwise overlap in the
                // corner they both open into. The displaced menu keeps its
                // exit fade — being replaced is still a close.
                this.close_think_menu(cx);
                this.close_usage_popover(cx);
                this.model_menu_open = !this.model_menu_open;
                if this.model_menu_open {
                    this.model_menu_gen = this.menu_enter_gen();
                    this.model_menu_at = Some(std::time::Instant::now());
                    // No query on open: the menu draws the user's curation
                    // (`picker_models`), not a live /models answer, so opening
                    // it is offline and instant. The live query lives in the
                    // settings page's model panel, where checking happens.
                }
                // Open on the group the current model lives in, so the menu
                // lands showing the answer to "what am I on now" rather than
                // a column of collapsed rows.
                //
                // The emptiness check is read into a `bool` first: holding the
                // shared borrow across the body while taking a mutable one
                // inside it is a runtime panic the compiler cannot see.
                let unseeded = this.model_open_providers.borrow().is_empty();
                if this.model_menu_open && unseeded {
                    let rows = this.provider_rows(cx);
                    let seed = this
                        .current_route(&rows, cx)
                        .map(|(row, _)| row.id)
                        .or_else(|| rows.first().map(|row| row.id));
                    if let Some(id) = seed {
                        this.model_open_providers.borrow_mut().insert(id);
                    }
                }
                cx.notify();
            }));

        let pill = h_flex()
            .id("think-trigger")
            .relative()
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            .px(px(6.))
            .py(px(3.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(hover))
            .child(
                canvas(
                    {
                        let cell = self.think_trigger_bounds.clone();
                        move |bounds, _window, _cx| cell.set(Some(bounds))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(8.))
                    .rounded_full()
                    .bg(gpui::rgb(effort.rgb)),
            )
            .child(
                div()
                    .text_size(px(0.625 * rem))
                    .text_color(muted)
                    .font_family(sidebar_family.clone())
                    .child(effort.label),
            )
            // The chevron centers in the trailing slot — the same centre
            // line the sidebar rows' status dots and the workspace head's
            // expander sit on.
            .child(
                crate::ui::tab_strip::trailing_slot()
                    .child(Icon::new(IconName::ChevronUp).size(px(11.)).text_color(dim)),
            )
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.close_model_menu(cx);
                this.close_usage_popover(cx);
                this.think_menu_open = !this.think_menu_open;
                if this.think_menu_open {
                    this.think_menu_gen = this.menu_enter_gen();
                    this.think_menu_at = Some(std::time::Instant::now());
                }
                cx.notify();
            }));

        h_flex()
            .flex_shrink_0()
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            // The footer's own breathing room, and part of the look: air above
            // the controls, and enough below them that they never sit on the
            // rail's bottom edge.
            .pt(px(10.))
            .pb(px(14.))
            // The app menu rides in this row rather than the title bar: the
            // footer already owns "what this window is thinking with", and
            // the three-bar mark reads as the rail's own more/less control.
            .when_some(leading, |row, leading| row.child(leading))
            .child(trigger)
            .child(pill)
            .into_any_element()
    }

    /// The model dropdown: a pinned management entry, then one collapsible
    /// group per provider, its models drawn hanging off a tree trunk that
    /// starts at the group's own mark.
    ///
    /// Opens *upward*. The trigger is the last thing in the rail, so a card
    /// hung from its bottom edge would be off-screen.
    pub(crate) fn render_model_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.model_menu_open && !self.fading_visible("model-menu-overlay") {
            return None;
        }
        let anchor = self.model_trigger_bounds.get()?;

        let raised = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().popover.base);
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let border: gpui::Hsla = cx.theme().border;
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let accent: gpui::Hsla =
            gpui::rgb(cx.global::<crate::ui::presets::ActiveAccent>().0).into();
        let mono = self.font_family.clone();
        let rem = window.rem_size().as_f32();
        let surface = cx.theme().background;
        let edge = cx.theme().border;
        // The tree is structure, not content: half-strength so it guides the
        // eye down the list without competing with the names on it.
        let line = border.opacity(0.5);

        // The marker's anchor: the provider's row AND the model on it.
        // `current_model` keeps only the name — the trigger's label — and
        // the same id served by several relays would light them all up.
        let rows = self.provider_rows(cx);
        let current = self.current_route(&rows, cx);
        // One counter across every group: a per-group index would hand the
        // first model of each provider the same element id.
        let mut row = 0usize;

        let mut body = v_flex()
            .id("model-menu-list")
            .track_scroll(&self.model_menu_scroll)
            .min_w(px(240.))
            .max_h(px(window.viewport_size().height.as_f32() * 0.6))
            .overflow_y_scroll()
            .py(px(4.))
            .child(
                h_flex()
                    .id("model-menu-manage")
                    .cursor_pointer()
                    .items_center()
                    .gap(px(7.))
                    .mx(px(4.))
                    .min_h(px(30.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .text_color(muted)
                    .hover(|s| s.bg(hover).text_color(text))
                    .child(
                        gpui::svg()
                            .path("icons/settings.svg")
                            .flex_shrink_0()
                            .size(px(13.))
                            .text_color(dim),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(0.75 * rem))
                            .child(t(L10nKey::SidebarManageModels)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_model_menu(cx);
                        this.open_settings_section(
                            crate::ui::settings::SettingsSection::Providers,
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                div()
                    .h(px(1.))
                    .mx(px(8.))
                    .my(px(4.))
                    .bg(border.opacity(0.6)),
            );

        for (pi, provider) in rows.iter().enumerate() {
            let open = self.model_open_providers.borrow().contains(&provider.id);
            // The group's animation generation: every toggle bumps it, so
            // the rows below and the header's chevron restart their
            // entrance when this group reopens — and only this group's.
            let reveal_gen = *self
                .model_open_gens
                .borrow()
                .get(&provider.id)
                .unwrap_or(&0);
            let models = provider.models.clone();
            let header = h_flex()
                .id(("model-menu-provider", pi))
                .items_center()
                .gap(px(8.))
                .mx(px(4.))
                .min_h(px(30.))
                .px(px(6.))
                .rounded(px(5.))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .border_1()
                        .border_color(border)
                        .rounded(px(4.))
                        .bg(raised)
                        .child(
                            crate::ui::sidebar_brand::provider_brand_mark(
                                &provider.icon,
                                16.,
                                surface,
                                edge,
                            )
                            .unwrap_or_else(|| {
                                div()
                                    .text_color(accent)
                                    .text_size(px(8.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .font_family(mono.clone())
                                    .child(provider.mark.clone())
                                    .into_any_element()
                            }),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(0.75 * rem))
                        .text_color(muted)
                        .child(provider.name.clone()),
                )
                // The disclosure arrow rotates through the turn rather than
                // swapping glyphs: the motion itself says which way the group
                // went, and the rotation is what the demo does for the same
                // control.
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(12.))
                        .text_color(if open { muted } else { dim })
                        .with_animation(
                            (
                                SharedString::from(format!("model-provider-chevron-{reveal_gen}")),
                                pi,
                            ),
                            sticky_animation(MOVE),
                            move |icon, delta| {
                                let turn = if open { delta } else { 1. - delta };
                                icon.rotate(radians(std::f32::consts::FRAC_PI_2 * turn))
                            },
                        ),
                );
            let header = header
                .cursor_pointer()
                .hover(|s| s.bg(hover))
                .on_click(cx.listener({
                    let id = provider.id;
                    move |this, _, _window, cx| {
                        cx.stop_propagation();
                        let mut set = this.model_open_providers.borrow_mut();
                        if !set.remove(&id) {
                            set.insert(id);
                        }
                        drop(set);
                        // The toggle doubles as the generation bump that
                        // restarts this group's reveal and chevron turn.
                        *this.model_open_gens.borrow_mut().entry(id).or_insert(0) += 1;
                        cx.notify();
                    }
                }));
            body = body.child(header);

            if !open {
                continue;
            }

            let mut list = v_flex().relative().w_full().child(
                // The trunk, dropped from the centre of the 18px provider mark
                // (6px of card padding + 4px of row margin + 9px to its middle)
                // and stopped short of the last row's own tick.
                div()
                    .absolute()
                    .left(px(19.))
                    .top_0()
                    .bottom(px(6.))
                    .w(px(1.))
                    .bg(line)
                    // The trunk grows in with the rows it carries.
                    .with_animation(
                        (SharedString::from(format!("model-trunk-{reveal_gen}")), pi),
                        sticky_animation(MOVE),
                        |el, delta| el.opacity(delta),
                    ),
            );
            for (mi, model) in models.into_iter().enumerate() {
                let is_current = current
                    .as_ref()
                    .is_some_and(|(r, m)| r.id == provider.id && *m == model);
                let pick = model.clone();
                let from = provider.id;
                row += 1;
                let model_row = h_flex()
                    .id(("model-menu-model", row))
                    .relative()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .pl(px(40.))
                    .pr(px(10.))
                    .text_size(px(0.75 * rem))
                    .text_color(if is_current { text } else { muted })
                    // The branch: a tick from the trunk across to this
                    // row's dot, vertically centred by a flex box rather
                    // than a 50% offset so it stays put if the row grows.
                    .child(
                        div()
                            .absolute()
                            .left(px(19.))
                            .top_0()
                            .bottom_0()
                            .w(px(21.))
                            .flex()
                            .items_center()
                            .child(div().w_full().h(px(1.)).bg(line)),
                    )
                    // Unselected models carry a hollow ring so the list
                    // reads as a radio group: one filled dot marks the
                    // route, the rest are stops on the tree.
                    .child(if is_current {
                        div().flex_shrink_0().size(px(8.)).rounded_full().bg(accent)
                    } else {
                        div()
                            .flex_shrink_0()
                            .size(px(8.))
                            .rounded_full()
                            .border_1()
                            .border_color(muted.opacity(0.75))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(model));
                let model_row = model_row
                    .cursor_pointer()
                    .hover(|s| s.bg(hover).text_color(text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        // Capture the real process before save/publication, not its
                        // possibly unavailable route. Never retarget after this click.
                        let captured =
                            crate::core::provider_runtime::control_dir().and_then(|directory| {
                                let target = this.model_instance_target_at(&directory, cx)?;
                                Ok((directory, target))
                            });
                        this.close_model_menu(cx);
                        use gpui_component::WindowExt as _;
                        let result = captured.and_then(|(directory, target)| {
                            this.save_model_selection_at(
                                from,
                                &pick,
                                target.as_ref(),
                                &directory,
                                cx,
                            )
                        });
                        match result {
                            Ok(true) => {}
                            Ok(false) => window.push_notification(
                                t(if this.active_agent_session(cx).is_some() {
                                    L10nKey::ModelRouteUnmanaged
                                } else {
                                    L10nKey::ModelDefaultSaved
                                }),
                                cx,
                            ),
                            Err(error) => {
                                let saved = cx.global::<Config>().agent_provider == Some(from)
                                    && cx.global::<Config>().agent_model.as_deref()
                                        == Some(pick.as_str());
                                // A replaced Pi instance or a barrier swap means the
                                // config is fine but this session never adopted it;
                                // "sync failed" would send the user rescrambling
                                // through provider settings for a non-problem.
                                let stale_session = error
                                    .to_string()
                                    .contains("Pi instance changed")
                                    || error.to_string().contains("Pi selection barrier changed");
                                window.push_notification(
                                    t(if stale_session {
                                        L10nKey::ModelRouteStaleSession
                                    } else if saved {
                                        L10nKey::ProvidersSyncFailed
                                    } else {
                                        L10nKey::ProvidersSaveFailed
                                    }),
                                    cx,
                                )
                            }
                        }
                        cx.notify();
                    }))
                    // Rows emerge from the trunk they hang off — a 6px slide
                    // out of it plus the fade, one MOVE, staggered
                    // ~12ms a row so a long group cascades rather than
                    // flashes. Collapsing stays instant: the reveal is the
                    // gesture's answer, and un-mounting rows have nowhere
                    // to go.
                    //
                    // The identity is the group and the row's place in it —
                    // deliberately NOT the strip-wide row counter the
                    // element ids use: collapsing a group above, or a slow
                    // `/models` answer landing in one, renumbers every row
                    // below it, and ids that moved would replay this
                    // group's cascade for something it did not do.
                    .with_animation(
                        (
                            SharedString::from(format!("model-row-{reveal_gen}-{pi}")),
                            mi,
                        ),
                        crate::ui::motion::animation(MOVE).with_easing(move |t| {
                            let stagger = (mi as f32 * 0.05).min(0.15);
                            sticky(((t - stagger) / (1. - stagger)).max(0.))
                        }),
                        move |el, delta| el.opacity(delta).ml(px(-6. * (1. - delta))),
                    );
                list = list.child(model_row);
            }
            body = body.child(list);
        }

        let card = v_flex()
            .bg(raised)
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .shadow_lg()
            .overflow_hidden()
            .child(body);

        let motion = if self.model_menu_open {
            MenuMotion {
                entering: true,
                generation: self.model_menu_gen,
                from: 0.,
            }
        } else {
            MenuMotion {
                entering: false,
                generation: self.menu_fade_gen("model-menu-overlay").unwrap_or(0),
                from: self.menu_fade_from("model-menu-overlay").unwrap_or(1.),
            }
        };
        Some(self.menu_overlay(
            "model-menu-overlay",
            card.into_any_element(),
            anchor,
            false,
            motion,
            window,
            cx,
            |this, cx| this.close_model_menu(cx),
        ))
    }

    /// The thinking-strength dropdown: the ladder, one row per rung.
    pub(crate) fn render_think_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.think_menu_open && !self.fading_visible("think-menu-overlay") {
            return None;
        }
        let anchor = self.think_trigger_bounds.get()?;

        let raised = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().popover.base);
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let border: gpui::Hsla = cx.theme().border;
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let accent: gpui::Hsla =
            gpui::rgb(cx.global::<crate::ui::presets::ActiveAccent>().0).into();
        let mono = self.font_family.clone();
        let rem = window.rem_size().as_f32();
        let current = self.current_effort(cx).id;

        let mut body = v_flex().min_w(px(170.)).py(px(4.)).child(
            div()
                .px(px(10.))
                .pt(px(4.))
                .pb(px(4.))
                .text_size(px(0.59375 * rem))
                .text_color(dim)
                .font_family(mono.clone())
                .child(t(L10nKey::SidebarThinkingStrength).to_uppercase()),
        );

        let toggle_only = self
            .confirmed_thinking(cx)
            .is_some_and(|thinking| thinking.toggle_only);
        let no_control = self
            .confirmed_thinking(cx)
            .is_some_and(|thinking| thinking.supported.iter().all(|level| level == "off"));
        for (ei, effort) in EFFORTS.iter().enumerate() {
            let is_current = effort.id == current;
            let available = self.effort_available(effort.id, cx);
            body = body.child(
                h_flex()
                    .id(("think-menu-item", ei))
                    .role(gpui::Role::Button)
                    .aria_label(effort.label)
                    .when(available, |el| el.cursor_pointer().focusable())
                    .items_center()
                    .gap(px(8.))
                    .mx(px(4.))
                    .min_h(px(30.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .text_size(px(0.75 * rem))
                    .text_color(if !available {
                        dim
                    } else if is_current {
                        text
                    } else {
                        muted
                    })
                    .when(available, |el| el.hover(|s| s.bg(hover).text_color(text)))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(t(if !available {
                            L10nKey::ModelThinkingUnsupported
                        } else if no_control && effort.id == "off" {
                            L10nKey::ModelThinkingNoControl
                        } else if toggle_only && effort.id == "high" {
                            L10nKey::ModelThinkingToggle
                        } else {
                            L10nKey::SidebarThinkingStrength
                        }))
                        .build(window, cx)
                    })
                    // The dot always sits in the same 14px slot whether or not
                    // it is wearing the selection halo, so picking a rung does
                    // not shift every label one pixel sideways.
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .size(px(14.))
                            .rounded_full()
                            .when(is_current, |d| {
                                d.border_1().border_color(accent.opacity(0.55))
                            })
                            .child(div().size(px(8.)).rounded_full().bg(gpui::rgb(effort.rgb))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(effort.label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if !available || !this.effort_available(effort.id, cx) {
                            return;
                        }
                        let captured =
                            crate::core::provider_runtime::control_dir().and_then(|directory| {
                                let target = this.model_instance_target_at(&directory, cx)?;
                                Ok((directory, target))
                            });
                        this.close_think_menu(cx);
                        let result = captured.and_then(|(directory, target)| {
                            this.save_effort_selection_at(effort, target.as_ref(), &directory, cx)
                        });
                        if result.is_err() {
                            use gpui_component::WindowExt as _;
                            window.push_notification(t(L10nKey::ModelThinkingSaveFailed), cx);
                        }
                        cx.notify();
                    })),
            );
        }

        let card = v_flex()
            .bg(raised)
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .shadow_lg()
            .overflow_hidden()
            .child(body);

        let motion = if self.think_menu_open {
            MenuMotion {
                entering: true,
                generation: self.think_menu_gen,
                from: 0.,
            }
        } else {
            MenuMotion {
                entering: false,
                generation: self.menu_fade_gen("think-menu-overlay").unwrap_or(0),
                from: self.menu_fade_from("think-menu-overlay").unwrap_or(1.),
            }
        };
        Some(self.menu_overlay(
            "think-menu-overlay",
            card.into_any_element(),
            anchor,
            true,
            motion,
            window,
            cx,
            |this, cx| this.close_think_menu(cx),
        ))
    }

    /// The scrim and the card's placement, shared by both footer menus.
    ///
    /// Both open upward from a trigger on the rail's bottom edge, so the card
    /// is positioned by its *bottom* against the trigger's top rather than the
    /// other way round. `align_right` hangs it off the trigger's right edge —
    /// the thinking pill is narrow and sits in the corner, so a left-aligned
    /// card would run off the rail.
    #[allow(clippy::too_many_arguments)]
    fn menu_overlay(
        &self,
        id: &'static str,
        card: AnyElement,
        anchor: gpui::Bounds<gpui::Pixels>,
        align_right: bool,
        motion: MenuMotion,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        // The card's resting bottom inset, hovering just above its trigger.
        let rest_bottom = viewport.height - anchor.origin.y + px(4.);
        let mut placed = div()
            .occlude()
            .absolute()
            .bottom(rest_bottom)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card);
        placed = if align_right {
            placed.right(viewport.width - (anchor.origin.x + anchor.size.width))
        } else {
            placed
                .left(anchor.origin.x)
                .w(anchor.size.width.max(px(240.)))
        };
        // Materialize, don't just fade: the card rises 4px out of its
        // trigger on the way in and sinks those 4px back on the way out —
        // the same path both directions, MOVE in and STATE out, restarted per
        // generation so a reopen replays it.
        let entering = motion.entering;
        let exit_from = motion.from;
        let placed = placed.with_animation(
            (
                SharedString::from(format!("{id}-{}", if entering { "in" } else { "out" })),
                motion.generation as usize,
            ),
            sticky_animation(if entering { MOVE } else { STATE }),
            move |el, delta| {
                let alpha = if entering {
                    delta
                } else {
                    exit_from * (1. - delta)
                };
                el.opacity(alpha)
                    .bottom(rest_bottom - px(4. * (1. - alpha)))
            },
        );
        div()
            .id(id)
            .absolute()
            .inset_0()
            // Click-away close: the scrim is the overlay itself, and the
            // occluded card above it keeps its own clicks.
            .on_mouse_down(MouseButton::Left, {
                let close = close.clone();
                cx.listener(move |this, _, _, cx| {
                    close(this, cx);
                    cx.notify();
                })
            })
            .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    close(this, cx);
                    cx.notify();
                }
            }))
            .child(placed)
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "model_bar_runtime_tests.rs"]
mod runtime_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn model_menu_hides_incomplete_providers(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        app.update(&mut vcx, |app, cx| {
            let provider = |base: &str, key: &str| AgentProvider {
                base_url: base.into(),
                api_key: key.into(),
                context: "200k".into(),
                models: vec!["model".into()],
                ..Default::default()
            };
            let valid = provider("https://api.test/v1", "key");
            let empty = AgentProvider {
                models: Vec::new(),
                ..provider("https://api.test/v1", "key")
            };
            let providers = vec![
                provider("https://api.test/v1", ""),
                provider("https://api.test/v1", " \t"),
                provider("", "key"),
                provider(" \t", "key"),
                empty,
                valid.clone(),
            ];
            cx.global_mut::<Config>().agent_providers = providers.clone();
            let rows = app.provider_rows(cx);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, valid.id);
            assert_eq!(rows[0].models, ["model"]);
            assert_eq!(cx.global::<Config>().agent_providers, providers);

            // The picker always reads the saved curation, not a network probe.
            assert_eq!(app.provider_rows(cx)[0].models, ["model"]);

            // The curation narrows what the menu offers — hand-checked ids
            // the fallback never carried included — and checking nothing
            // hides the provider's group entirely rather than falling back.
            let curated = AgentProvider {
                visible_models: Some(vec![" model ".into(), "extra".into()]),
                ..valid.clone()
            };
            let unchecked = AgentProvider {
                visible_models: Some(Vec::new()),
                ..valid.clone()
            };
            cx.global_mut::<Config>().agent_providers = vec![curated, unchecked.clone()];
            let rows = app.provider_rows(cx);
            assert_eq!(rows.len(), 1, "a checked-empty provider hides");
            assert_eq!(rows[0].models, ["model", "extra"]);

            cx.global_mut::<Config>().agent_providers = vec![unchecked];
            assert!(app.provider_rows(cx).is_empty());
            assert_eq!(app.current_model(cx), None);
        });
    }

    #[gpui::test]
    fn picking_a_model_inside_the_menu_reaches_the_row(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, point};

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let provider = AgentProvider {
            name: "Test provider".into(),
            base_url: "https://example.test/v1".into(),
            api_key: "test-key".into(),
            context: "200k".into(),
            models: vec!["first".into(), "second".into()],
            ..Default::default()
        };
        let id = provider.id;
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().agent_providers = vec![provider];
            cx.notify();
        });
        vcx.run_until_parked();

        let anchor = app.update(&mut vcx, |app, _| {
            app.model_trigger_bounds
                .get()
                .expect("model trigger painted")
        });
        vcx.simulate_click(
            point(anchor.origin.x + px(28.), anchor.origin.y + px(8.)),
            Modifiers::none(),
        );
        app.update(&mut vcx, |app, _| assert!(app.model_menu_open));
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        // The final 28px row ends above the trigger's 4px gap and the
        // menu's 4px inner padding; it is the second model in this fixture.
        vcx.simulate_click(
            point(anchor.origin.x + px(90.), anchor.origin.y - px(24.)),
            Modifiers::none(),
        );

        app.update(&mut vcx, |app, cx| {
            assert!(!app.model_menu_open);
            assert_eq!(cx.global::<Config>().agent_provider, Some(id));
            assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("second"));
        });
        let directory = crate::core::provider_runtime::control_dir().unwrap();
        assert_ne!(
            directory,
            tty7_core::core::managed_pi::control_dir().unwrap()
        );
        let selection: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join("model-1")).unwrap()).unwrap();
        assert_eq!(selection["providerUuid"], id.to_string());
        assert_eq!(selection["id"], "second");
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join("providers.json")).unwrap())
                .unwrap();
        assert_eq!(snapshot["providers"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["providers"][0]["providerUuid"], id.to_string());
    }

    #[gpui::test]
    fn model_menu_marker_is_provider_scoped(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        app.update(&mut vcx, |app, cx| {
            let a = AgentProvider {
                name: "Relay A".into(),
                base_url: "https://a.test/v1".into(),
                api_key: "key-a".into(),
                context: "200k".into(),
                models: vec!["gpt-5.6-sol".into()],
                ..Default::default()
            };
            let b = AgentProvider {
                name: "Relay B".into(),
                base_url: "https://b.test/v1".into(),
                api_key: "key-b".into(),
                context: "200k".into(),
                models: vec!["gpt-5.6-sol".into()],
                ..Default::default()
            };
            cx.global_mut::<Config>().agent_providers = vec![a.clone(), b.clone()];
            // The stored selection is B's copy of the shared id: the
            // marker must sit on B's row alone, not on every row serving
            // the id.
            cx.global_mut::<Config>().agent_provider = Some(b.id);
            cx.global_mut::<Config>().agent_model = Some("gpt-5.6-sol".into());
            let rows = app.provider_rows(cx);
            let (row, model) = app.current_route(&rows, cx).expect("routable selection");
            assert_eq!(row.id, b.id);
            assert_eq!(model, "gpt-5.6-sol");

            // Nothing stored: the stand-in is the first row's first model,
            // on that row alone.
            let cfg = cx.global_mut::<Config>();
            cfg.agent_provider = None;
            cfg.agent_model = None;
            let (row, model) = app.current_route(&rows, cx).expect("stand-in");
            assert_eq!(row.id, a.id);
            assert_eq!(model, "gpt-5.6-sol");
        });
    }
}
