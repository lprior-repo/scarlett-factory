//! Observational-memory (OM) model choice for a turn. Port of
//! `resolveOmRoleModelForRequest`, `resolveRouteMemoryModels` and
//! `getMainModelId` in `@mastra/code-sdk` `agents/memory.js`, and of
//! `resolveAutoOMModelId` and `MASTRACODE_AUTO_OM_MODELS` in
//! `onboarding/packs.js`, with `resolveAutoModelId` and `AUTO_MODEL_BY_PROVIDER`
//! from `@mastra/memory`.
//!
//! Pure decisions only. The caller reads the controller state, the Factory
//! memory-settings row, the route entries and the credential store, then passes
//! them in. Model construction (`resolveModel`) is a dependency and is not
//! done here: a route entry the caller cannot resolve is reported as
//! unresolvable through the `resolves` predicate, and the walk stops there as
//! the original's `try/catch` does.

use serde_json::Value;

/// `process.env.DEFAULT_OM_MODEL_ID ?? "google/gemini-3.5-flash"`. An empty
/// variable is set, so it wins, as `??` keeps `""`.
pub const FALLBACK_OM_MODEL_ID: &str = "google/gemini-3.5-flash";
pub const OM_MODEL_ENV: &str = "DEFAULT_OM_MODEL_ID";

/// Route prefix kept on the auto pick so it travels the same gateway as the main model.
const ROUTE_PREFIX: &str = "mastra/";
/// Custom-provider prefix stripped before Memory sees a model ID.
const CUSTOM_PROVIDER_PREFIX: &str = "mastracode/";

/// `DEFAULT_OM_MODEL_ID` from the environment value, or the fallback when unset.
pub fn default_om_model_id(env_value: Option<&str>) -> String {
    env_value.unwrap_or(FALLBACK_OM_MODEL_ID).to_owned()
}

/// `AUTO_MODEL_BY_PROVIDER` from `@mastra/memory`. `google` is absent here:
/// it is `MASTRACODE_AUTO_OM_MODELS.google`, which the caller supplies as the
/// default OM model (see [`resolve_auto_model_id`]).
fn auto_model_for_provider(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("anthropic/claude-haiku-4-5"),
        "openai" | "openai-codex" => Some("openai/gpt-6-luna"),
        "deepseek" => Some("deepseek/deepseek-v4-flash"),
        _ => None,
    }
}

/// `resolveAutoModelId(mainModelId, { autoModels: { google: google_model }, canUseProvider })`.
///
/// Gemini wins when Google is usable. Otherwise the main provider's cheap model
/// keeps the `mastra/` prefix. Otherwise the main model ID itself. `None` only
/// when Google is unusable and there is no main model ID. With no
/// `canUseProvider` the JS checks `GOOGLE_GENERATIVE_AI_API_KEY`; the caller
/// passes that answer as `can_use_provider` to keep this pure.
pub fn resolve_auto_model_id(
    main_model_id: Option<&str>,
    google_model: &str,
    can_use_provider: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if can_use_provider("google") {
        return Some(google_model.to_owned());
    }
    let main = main_model_id.filter(|id| !id.is_empty())?;
    let prefix = if main.starts_with(ROUTE_PREFIX) {
        ROUTE_PREFIX
    } else {
        ""
    };
    let rest = &main[prefix.len()..];
    let provider = rest.split('/').next().unwrap_or("");
    match auto_model_for_provider(provider) {
        Some(pick) => Some(format!("{prefix}{pick}")),
        None => Some(main.to_owned()),
    }
}

/// `toMemoryModelId`: the model ID Memory reports for a main-session model ID.
pub fn to_memory_model_id(model_id: &str) -> &str {
    model_id
        .strip_prefix(CUSTOM_PROVIDER_PREFIX)
        .unwrap_or(model_id)
}

/// `resolveAutoOMModelId(currentModelId, canUseProvider)` from `onboarding/packs.js`.
///
/// An empty or missing main model ID resolves to Google's model when usable,
/// else `default_om`. A main model ID the auto policy leaves unchanged is
/// returned as given, `mastracode/` prefix and all.
pub fn resolve_auto_om_model_id(
    current_model_id: Option<&str>,
    default_om: &str,
    can_use_provider: &dyn Fn(&str) -> bool,
) -> String {
    let current = current_model_id.filter(|id| !id.is_empty());
    let Some(current) = current else {
        return resolve_auto_model_id(None, default_om, can_use_provider)
            .unwrap_or_else(|| default_om.to_owned());
    };
    let memory_id = to_memory_model_id(current);
    match resolve_auto_model_id(Some(memory_id), default_om, can_use_provider) {
        Some(picked) if picked != memory_id => picked,
        _ => current.to_owned(),
    }
}

/// `getMainModelId`: `controller.session.modelId || controller.getState().currentModelId`.
/// Empty strings are falsy in the JS `||`, so they fall through.
pub fn main_model_id<'a>(
    session_model_id: Option<&'a str>,
    state_model_id: Option<&'a str>,
) -> Option<&'a str> {
    session_model_id
        .filter(|id| !id.is_empty())
        .or_else(|| state_model_id.filter(|id| !id.is_empty()))
}

/// Which OM role a choice is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmRole {
    Observer,
    Reflector,
}

/// The Factory memory-settings context for a request, `requestContext.get("mastra__factoryMemorySettings")`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactorySettings {
    /// `undefined`: no Factory settings were attached to the request.
    Absent,
    /// `{ status: "unavailable" }`: the row could not be read.
    Unavailable,
    /// An object (or `null`, which reads as no model): the role's model ID, if set.
    Present(Option<String>),
}

/// The route memory state for the active route, as `getActiveMemoryRoute` yields it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteMemory<'a> {
    /// No active route entries carry a memory model.
    None,
    /// The active route's memory model IDs, in route order (may include `auto`, empty, or repeats).
    Ids(Vec<Option<&'a str>>),
}

/// A per-role selection read from state: `observerModelSelection` / `reflectorModelSelection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Auto,
    Model(String),
}

/// Parse the `${role}ModelSelection` state field the way `resolveOmRoleModelForRequest` reads it:
/// the string `"auto"`, a non-empty string model ID, or an object with a non-empty `modelId`.
pub fn parse_selection(value: Option<&Value>) -> Option<Selection> {
    match value? {
        Value::String(text) if text == "auto" => Some(Selection::Auto),
        Value::String(text) if !text.is_empty() => Some(Selection::Model(text.clone())),
        Value::Object(object) => match object.get("modelId") {
            Some(Value::String(text)) if !text.is_empty() => Some(Selection::Model(text.clone())),
            _ => None,
        },
        _ => None,
    }
}

/// Everything the role choice reads, gathered by the caller.
pub struct OmRoleInput<'a> {
    pub role: OmRole,
    /// `typeof state.factoryProjectId === "string"`.
    pub is_factory: bool,
    pub factory_settings: FactorySettings,
    pub route_memory: RouteMemory<'a>,
    /// `state[`${role}ModelSelection`]`, parsed with [`parse_selection`].
    pub selection: Option<Selection>,
    /// `settings.models.<role>ModelOverride`, a non-empty string when set.
    pub settings_override: Option<&'a str>,
    /// `state[`${role}ModelId`]`, the legacy field, when non-empty.
    pub legacy_model_id: Option<&'a str>,
    /// `getMainModelId(requestContext)`, already through [`main_model_id`].
    pub main_model_id: Option<&'a str>,
    /// The OM default for Google (`DEFAULT_OM_MODEL_ID`).
    pub default_om: &'a str,
    pub can_use_provider: &'a dyn Fn(&str) -> bool,
    /// Whether the caller can build the model for an ID, as `resolveModel` succeeds.
    pub resolves: &'a dyn Fn(&str) -> bool,
}

/// `selectionMode` the request context records for the role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OmSelectionMode {
    Auto,
    Model,
}

/// The role's choice: the `selectionMode` and the `effectiveModelId` the request context records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmRoleChoice {
    pub mode: OmSelectionMode,
    pub effective_model_id: String,
}

/// `resolveRouteMemoryModels`: the first concrete route memory model, or `None`.
/// Returns `auto` when the route's first entry is `auto`; otherwise the first
/// concrete ID that resolves. Skipped entries are empty, `auto`, or already seen.
fn route_memory_first(ids: &[Option<&str>], resolves: &dyn Fn(&str) -> bool) -> RouteMemoryOutcome {
    if ids.first().copied().flatten() == Some("auto") {
        return RouteMemoryOutcome::Auto;
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut first: Option<String> = None;
    for id in ids.iter().copied().flatten() {
        if id.is_empty() || id == "auto" || seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if !resolves(id) {
            break;
        }
        first.get_or_insert_with(|| id.to_owned());
    }
    match first {
        Some(id) => RouteMemoryOutcome::Model(id),
        None => RouteMemoryOutcome::None,
    }
}

enum RouteMemoryOutcome {
    Auto,
    Model(String),
    None,
}

/// `resolveOmRoleModelForRequest`: choose a role's model. Order, as the original:
/// Factory settings (authoritative for Factory sessions), the active route's
/// memory model, the per-role selection, the `/om` settings override, the
/// legacy state field, then auto.
pub fn resolve_om_role_model(input: &OmRoleInput<'_>) -> OmRoleChoice {
    let auto = || OmRoleChoice {
        mode: OmSelectionMode::Auto,
        effective_model_id: resolve_auto_om_model_id(
            input.main_model_id,
            input.default_om,
            input.can_use_provider,
        ),
    };
    let model = |id: String| OmRoleChoice {
        mode: OmSelectionMode::Model,
        effective_model_id: id,
    };

    match &input.factory_settings {
        FactorySettings::Unavailable => return auto(),
        FactorySettings::Absent if input.is_factory => return auto(),
        FactorySettings::Present(factory_model) => {
            return match factory_model.as_deref().filter(|id| !id.is_empty()) {
                Some(id) => model(id.to_owned()),
                None => auto(),
            };
        }
        FactorySettings::Absent => {}
    }

    match route_memory_outcome(input) {
        RouteMemoryOutcome::Auto => return auto(),
        RouteMemoryOutcome::Model(id) => return model(id),
        RouteMemoryOutcome::None => {}
    }

    match &input.selection {
        Some(Selection::Auto) => return auto(),
        Some(Selection::Model(id)) => return model(id.clone()),
        None => {}
    }

    if let Some(id) = input.settings_override.filter(|id| !id.is_empty()) {
        return model(id.to_owned());
    }
    if let Some(id) = input.legacy_model_id.filter(|id| !id.is_empty()) {
        return model(id.to_owned());
    }
    auto()
}

fn route_memory_outcome(input: &OmRoleInput<'_>) -> RouteMemoryOutcome {
    match &input.route_memory {
        RouteMemory::None => RouteMemoryOutcome::None,
        RouteMemory::Ids(ids) => route_memory_first(ids, input.resolves),
    }
}

/// `MASTRA_GATEWAY_PREFIX` from `@mastra/core/llm/reasoning`.
const GATEWAY_PREFIX: &str = "mastra/";
const OPENAI_PREFIX: &str = "openai/";

/// `remapOpenAIModelForCodexOAuth`: the Codex ChatGPT-account endpoint serves
/// some OpenAI models only under a `-codex` ID, so `openai/gpt-5.1` goes out as
/// `openai/gpt-5.1-codex`. The gateway prefix is kept when present.
pub fn remap_openai_model_for_codex_oauth(model_id: &str) -> String {
    let normalized = model_id.strip_prefix(GATEWAY_PREFIX).unwrap_or(model_id);
    let Some(openai_id) = normalized.strip_prefix(OPENAI_PREFIX) else {
        return model_id.to_owned();
    };
    if openai_id.contains("-codex") {
        return model_id.to_owned();
    }
    let Some(codex_id) = codex_model_remap(openai_id) else {
        return model_id.to_owned();
    };
    let remapped = format!("{OPENAI_PREFIX}{codex_id}");
    if model_id.starts_with(GATEWAY_PREFIX) {
        format!("{GATEWAY_PREFIX}{remapped}")
    } else {
        remapped
    }
}

/// `CODEX_OPENAI_MODEL_REMAPS`.
fn codex_model_remap(openai_model_id: &str) -> Option<&'static str> {
    match openai_model_id {
        "gpt-5.3" => Some("gpt-5.3-codex"),
        "gpt-5.2" => Some("gpt-5.2-codex"),
        "gpt-5.1" => Some("gpt-5.1-codex"),
        "gpt-5.1-mini" => Some("gpt-5.1-codex-mini"),
        "gpt-5" => Some("gpt-5-codex"),
        _ => None,
    }
}

/// The model ID the title generator sends (`getDynamicMemory`'s `generateTitle.model`).
/// It takes the observer role's choice. Both the chosen model and the auto
/// branch's `resolveMemoryModel` go through `resolveModel` with
/// remap-for-Codex, so the remap applies in every mode. `input.role` must be
/// [`OmRole::Observer`].
pub fn resolve_title_model_id(input: &OmRoleInput<'_>) -> String {
    remap_openai_model_for_codex_oauth(&resolve_om_role_model(input).effective_model_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none_usable(_: &str) -> bool {
        false
    }
    fn google_usable(provider: &str) -> bool {
        provider == "google"
    }
    fn resolves_all(_: &str) -> bool {
        true
    }

    // Vectors generated by running `resolveAutoOMModelId` from
    // `@mastra/code-sdk/dist/onboarding/packs.js` with `DEFAULT_OM_MODEL_ID` unset.
    #[test]
    fn auto_om_model_matches_js_vectors() {
        let default_om = FALLBACK_OM_MODEL_ID;
        type Case<'a> = (Option<&'a str>, &'a dyn Fn(&str) -> bool, &'a str);
        let cases: &[Case<'_>] = &[
            (
                Some("google/gemini-3.5-flash"),
                &none_usable,
                "google/gemini-3.5-flash",
            ),
            (
                Some("anthropic/claude-sonnet-4-5"),
                &none_usable,
                "anthropic/claude-haiku-4-5",
            ),
            (Some("openai/gpt-6-luna"), &none_usable, "openai/gpt-6-luna"),
            (
                Some("openai-codex/gpt-6-luna"),
                &none_usable,
                "openai/gpt-6-luna",
            ),
            (
                Some("deepseek/deepseek-v4-pro"),
                &none_usable,
                "deepseek/deepseek-v4-flash",
            ),
            (
                Some("mastracode/anthropic/claude-opus-4-5"),
                &none_usable,
                "anthropic/claude-haiku-4-5",
            ),
            (Some("xai/grok-4"), &none_usable, "xai/grok-4"),
            (
                Some("mastra/anthropic/claude-sonnet-4-5"),
                &none_usable,
                "mastra/anthropic/claude-haiku-4-5",
            ),
            (
                Some("anthropic/claude-sonnet-4-5"),
                &google_usable,
                "google/gemini-3.5-flash",
            ),
            (None, &none_usable, "google/gemini-3.5-flash"),
            (Some(""), &none_usable, "google/gemini-3.5-flash"),
        ];
        for (current, usable, expected) in cases {
            assert_eq!(
                resolve_auto_om_model_id(*current, default_om, *usable),
                *expected,
                "current={current:?}"
            );
        }
    }

    #[test]
    fn default_om_model_id_honours_env_even_when_empty() {
        assert_eq!(default_om_model_id(None), FALLBACK_OM_MODEL_ID);
        assert_eq!(default_om_model_id(Some("openai/x")), "openai/x");
        assert_eq!(default_om_model_id(Some("")), "");
    }

    fn base<'a>(
        role: OmRole,
        usable: &'a dyn Fn(&str) -> bool,
        resolves: &'a dyn Fn(&str) -> bool,
    ) -> OmRoleInput<'a> {
        OmRoleInput {
            role,
            is_factory: false,
            factory_settings: FactorySettings::Absent,
            route_memory: RouteMemory::None,
            selection: None,
            settings_override: None,
            legacy_model_id: None,
            main_model_id: Some("anthropic/claude-sonnet-4-5"),
            default_om: FALLBACK_OM_MODEL_ID,
            can_use_provider: usable,
            resolves,
        }
    }

    fn model(id: &str) -> OmRoleChoice {
        OmRoleChoice {
            mode: OmSelectionMode::Model,
            effective_model_id: id.to_owned(),
        }
    }

    fn auto_to(id: &str) -> OmRoleChoice {
        OmRoleChoice {
            mode: OmSelectionMode::Auto,
            effective_model_id: id.to_owned(),
        }
    }

    #[test]
    fn factory_settings_are_authoritative_when_present() {
        let mut input = base(OmRole::Observer, &none_usable, &resolves_all);
        input.factory_settings = FactorySettings::Present(Some("openai/gpt-x".into()));
        input.selection = Some(Selection::Model("anthropic/other".into()));
        assert_eq!(resolve_om_role_model(&input), model("openai/gpt-x"));
    }

    #[test]
    fn unavailable_or_missing_factory_row_on_factory_session_is_auto() {
        let mut input = base(OmRole::Reflector, &none_usable, &resolves_all);
        input.factory_settings = FactorySettings::Unavailable;
        input.selection = Some(Selection::Model("openai/x".into()));
        assert_eq!(
            resolve_om_role_model(&input),
            auto_to("anthropic/claude-haiku-4-5")
        );

        let mut absent = base(OmRole::Reflector, &none_usable, &resolves_all);
        absent.is_factory = true;
        absent.selection = Some(Selection::Model("openai/x".into()));
        assert_eq!(
            resolve_om_role_model(&absent),
            auto_to("anthropic/claude-haiku-4-5")
        );
    }

    #[test]
    fn factory_present_without_role_model_is_auto() {
        let mut input = base(OmRole::Observer, &google_usable, &resolves_all);
        input.factory_settings = FactorySettings::Present(None);
        assert_eq!(resolve_om_role_model(&input), auto_to(FALLBACK_OM_MODEL_ID));
    }

    #[test]
    fn route_auto_then_first_concrete_route_model() {
        let mut input = base(OmRole::Observer, &none_usable, &resolves_all);
        input.route_memory = RouteMemory::Ids(vec![Some("auto"), Some("openai/x")]);
        assert_eq!(
            resolve_om_role_model(&input),
            auto_to("anthropic/claude-haiku-4-5")
        );

        let mut concrete = base(OmRole::Observer, &none_usable, &resolves_all);
        concrete.route_memory =
            RouteMemory::Ids(vec![None, Some(""), Some("openai/x"), Some("openai/y")]);
        assert_eq!(resolve_om_role_model(&concrete), model("openai/x"));
    }

    #[test]
    fn route_walk_stops_at_first_unresolvable_entry() {
        let never: &dyn Fn(&str) -> bool = &|id| id != "bad/one";
        let mut input = base(OmRole::Observer, &none_usable, never);
        input.route_memory = RouteMemory::Ids(vec![Some("bad/one"), Some("openai/x")]);
        input.legacy_model_id = Some("openai/legacy");
        // The first concrete entry does not resolve, so the walk yields nothing
        // and the role falls through to the legacy field.
        assert_eq!(resolve_om_role_model(&input), model("openai/legacy"));
    }

    #[test]
    fn selection_then_override_then_legacy_then_auto() {
        let mut input = base(OmRole::Observer, &none_usable, &resolves_all);
        input.selection = Some(Selection::Auto);
        input.settings_override = Some("openai/over");
        assert_eq!(
            resolve_om_role_model(&input),
            auto_to("anthropic/claude-haiku-4-5")
        );

        input.selection = None;
        assert_eq!(resolve_om_role_model(&input), model("openai/over"));

        input.settings_override = Some("");
        input.legacy_model_id = Some("openai/legacy");
        assert_eq!(resolve_om_role_model(&input), model("openai/legacy"));

        input.legacy_model_id = None;
        assert_eq!(
            resolve_om_role_model(&input),
            auto_to("anthropic/claude-haiku-4-5")
        );
    }

    #[test]
    fn parse_selection_reads_string_and_object_forms() {
        assert_eq!(
            parse_selection(Some(&Value::String("auto".into()))),
            Some(Selection::Auto)
        );
        assert_eq!(
            parse_selection(Some(&Value::String("openai/x".into()))),
            Some(Selection::Model("openai/x".into()))
        );
        assert_eq!(
            parse_selection(Some(&serde_json::json!({ "modelId": "openai/y" }))),
            Some(Selection::Model("openai/y".into()))
        );
        assert_eq!(
            parse_selection(Some(&serde_json::json!({ "modelId": "" }))),
            None
        );
        assert_eq!(parse_selection(Some(&Value::String(String::new()))), None);
        assert_eq!(parse_selection(None), None);
    }

    #[test]
    fn main_model_id_falls_through_empty_session_id() {
        assert_eq!(main_model_id(Some(""), Some("openai/s")), Some("openai/s"));
        assert_eq!(
            main_model_id(Some("openai/a"), Some("openai/s")),
            Some("openai/a")
        );
        assert_eq!(main_model_id(None, None), None);
    }

    // Vectors from `remapOpenAIModelForCodexOAuth` in
    // `@mastra/code-sdk/dist/providers/model-ids.js`.
    #[test]
    fn codex_oauth_remap_matches_js_vectors() {
        let cases = [
            ("openai/gpt-5", "openai/gpt-5-codex"),
            ("openai/gpt-5.1", "openai/gpt-5.1-codex"),
            ("openai/gpt-5.1-mini", "openai/gpt-5.1-codex-mini"),
            ("openai/gpt-5.2", "openai/gpt-5.2-codex"),
            ("openai/gpt-5.3", "openai/gpt-5.3-codex"),
            ("openai/gpt-5.4", "openai/gpt-5.4"),
            ("openai/gpt-5-codex", "openai/gpt-5-codex"),
            ("openai/gpt-5.3-codex", "openai/gpt-5.3-codex"),
            ("mastra/openai/gpt-5", "mastra/openai/gpt-5-codex"),
            (
                "mastra/openai/gpt-5.1-mini",
                "mastra/openai/gpt-5.1-codex-mini",
            ),
            ("mastra/openai/gpt-6-luna", "mastra/openai/gpt-6-luna"),
            ("openai-codex/gpt-5", "openai-codex/gpt-5"),
            ("anthropic/claude-haiku-4-5", "anthropic/claude-haiku-4-5"),
            ("openai/gpt-5.1-mini:fast", "openai/gpt-5.1-mini:fast"),
            (
                "mastra/anthropic/claude-haiku-4-5",
                "mastra/anthropic/claude-haiku-4-5",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                remap_openai_model_for_codex_oauth(input),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn title_model_is_observer_choice_remapped_for_codex() {
        let usable = none_usable;
        let resolves = resolves_all;
        // Auto: main anthropic model -> anthropic cheap model.
        let input = base(OmRole::Observer, &usable, &resolves);
        assert_eq!(resolve_title_model_id(&input), "anthropic/claude-haiku-4-5");
        // Explicit observer selection goes through the Codex remap.
        let mut input = base(OmRole::Observer, &usable, &resolves);
        input.selection = Some(Selection::Model("openai/gpt-5.1-mini".to_owned()));
        assert_eq!(resolve_title_model_id(&input), "openai/gpt-5.1-codex-mini");
    }
}
