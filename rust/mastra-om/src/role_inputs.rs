//! Production readers of the observational-memory role inputs, and the per-role resolution
//! over them. Ports `resolveOmRoleModelForRequest` (`@mastra/code-sdk` `agents/memory.js`
//! L68-108) together with the inputs it reads:
//!
//! - the controller's per-role selection, restored from thread metadata
//!   (`@mastra/core` `agent-controller-uT4kW9LT.js` L2593-2607);
//! - the role override in the boot settings snapshot (`memory.js` L104-105);
//! - the active model route's memory models (`memory.js` L14-30, `model.js` L345-355 and
//!   L425-441);
//! - the factory memory settings request context, read from the `memory_settings` row
//!   (`memory.js` L52 and L69-74).

use mastra_memory::om::config::StoredOmRecord;
use mastra_memory::om::config_routes::OmSettingsStore;
use mastra_settings::Settings;
use serde_json::{Map, Value};

/// `sessionModelRoute` keeps at most this many route entries (`route.slice(0, 32)`).
const ROUTE_ENTRY_CAP: usize = 32;

/// One of the two observational-memory roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmRole {
    Observer,
    Reflector,
}

impl OmRole {
    fn selection_key(self) -> &'static str {
        match self {
            Self::Observer => "observerModelSelection",
            Self::Reflector => "reflectorModelSelection",
        }
    }

    fn legacy_model_id_key(self) -> &'static str {
        match self {
            Self::Observer => "observerModelId",
            Self::Reflector => "reflectorModelId",
        }
    }

    fn override_key(self) -> &'static str {
        match self {
            Self::Observer => "observerModelOverride",
            Self::Reflector => "reflectorModelOverride",
        }
    }
}

/// A role's selection as the controller restores it from thread metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControllerRoleState {
    /// `state.<role>ModelSelection` or the legacy `state.<role>ModelId`: the model id, or absent.
    /// An object `modelId` of `auto` stays an ordinary id that fails to resolve.
    pub selection: Option<String>,
    /// `true` only for the string selection `"auto"` (`memory.js` L102), which means Memory's
    /// auto policy.
    pub auto: bool,
    /// `state.<role>ModelId`: the legacy concrete id; `None` for the string selection `"auto"`.
    pub legacy_model_id: Option<String>,
}

/// The controller's restore of one role from `thread.metadata` (`agent-controller-uT4kW9LT.js`
/// L2593-2607), read the way memory reads the selection (`memory.js` L100-104): a non-empty string
/// selection, or a `{modelId}` object with a non-empty string `modelId`, wins. Otherwise a
/// non-empty string legacy id seeds both fields. A concrete selection is also its legacy id.
pub fn controller_role_state(meta: &Map<String, Value>, role: OmRole) -> ControllerRoleState {
    let (selection, auto) = match meta.get(role.selection_key()) {
        Some(Value::String(selection)) if !selection.is_empty() => {
            (Some(selection.clone()), selection == "auto")
        }
        Some(Value::Object(object)) => (
            object
                .get("modelId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            false,
        ),
        _ => (None, false),
    };
    if let Some(selection) = selection {
        let legacy_model_id = (!auto).then(|| selection.clone());
        return ControllerRoleState {
            selection: Some(selection),
            auto,
            legacy_model_id,
        };
    }
    match meta
        .get(role.legacy_model_id_key())
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        Some(model_id) => ControllerRoleState {
            selection: Some(model_id.to_owned()),
            auto: false,
            legacy_model_id: Some(model_id.to_owned()),
        },
        None => ControllerRoleState::default(),
    }
}

/// `settings.models.<role>ModelOverride` from the boot settings snapshot, when truthy.
pub fn settings_role_override(settings: &Settings, role: OmRole) -> Option<String> {
    settings
        .doc
        .get("models")
        .and_then(Value::as_object)
        .and_then(|models| models.get(role.override_key()))
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// One entry of the session's `modelRoute.entries`, reduced to what memory reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteEntry {
    pub id: String,
    pub memory_model_id: Option<String>,
}

/// `sessionModelRoute` (`model.js` L345-355) and `getActiveMemoryRoute` (L425-428): the route
/// entries capped at 32, read from the first entry of a pending fallback hop onward. The caller
/// parses the pending fallback and passes its `toEntryId` only when the pending `threadId` is
/// absent or equals this thread; `None` means no pending hop for this thread.
pub fn session_route<'a>(
    entries: &'a [RouteEntry],
    pending_to_entry: Option<&str>,
) -> &'a [RouteEntry] {
    let entries = &entries[..entries.len().min(ROUTE_ENTRY_CAP)];
    let start = pending_to_entry.and_then(|id| entries.iter().position(|entry| entry.id == id));
    start.map_or(entries, |index| &entries[index..])
}

/// One concrete memory model of the active route, named as memory names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteMemoryModel {
    /// `<entry id>:memory`, with `#n` for the n-th model an entry contributes.
    pub id: String,
    pub model_id: String,
}

/// The active route's memory models (`resolveRouteMemoryModels`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteMemory {
    /// The route's first memory model is `auto`.
    Auto,
    /// The concrete memory models, in route order, each distinct model once.
    Models(Vec<RouteMemoryModel>),
    /// The route sets no memory model.
    None,
}

/// `resolveRouteMemoryModels` over an active route. `resolves` reports whether a model id
/// resolves; the first id that does not ends the list, as the original's `break` does.
pub fn route_memory(route: &[RouteEntry], mut resolves: impl FnMut(&str) -> bool) -> RouteMemory {
    if route
        .first()
        .and_then(|entry| entry.memory_model_id.as_deref())
        == Some("auto")
    {
        return RouteMemory::Auto;
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut models: Vec<RouteMemoryModel> = Vec::new();
    let mut appearances: Vec<(&str, usize)> = Vec::new();
    for entry in route {
        let Some(model_id) = entry.memory_model_id.as_deref() else {
            continue;
        };
        if model_id.is_empty() || model_id == "auto" || seen.contains(&model_id) {
            continue;
        }
        seen.push(model_id);
        if !resolves(model_id) {
            break;
        }
        let occurrence = match appearances.iter_mut().find(|(id, _)| *id == entry.id) {
            Some((_, count)) => {
                *count += 1;
                *count
            }
            None => {
                appearances.push((&entry.id, 1));
                1
            }
        };
        let id = if occurrence == 1 {
            format!("{}:memory", entry.id)
        } else {
            format!("{}:memory#{occurrence}", entry.id)
        };
        models.push(RouteMemoryModel {
            id,
            model_id: model_id.to_owned(),
        });
    }
    if models.is_empty() {
        RouteMemory::None
    } else {
        RouteMemory::Models(models)
    }
}

/// The factory memory settings request context (`mastra__factoryMemorySettings`).
///
/// Set by the Factory's `loadMemorySettings` (`@mastra/factory` dist/factory.js L1054-1057):
/// `requestContext.set("mastra__factoryMemorySettings", await memorySettingsStorage.get(rowKey))`.
/// The value is the raw PG row or `null` when no row exists, so a `Settings` value with no ids is
/// normal and resolves to `auto`. It is loaded per request from `factory.js` L1280 (no Factory
/// processor) and from `rules/processor.js` L248-263 (prepare, processInput, processInputStep).
/// A failed load stores the sentinel `{status: "unavailable"}` (`rules/processor.js` L202-208).
/// The row key is built by `factory.js` L1025-1052; `factory_project_settings_user_id` gives its user part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactoryMemory {
    /// The load failed; memory falls back to `auto` (`rules/processor.js` L202-208).
    Unavailable,
    /// The org/user row, read as `{observerModelId, reflectorModelId}`.
    Settings(FactoryMemorySettings),
}

/// The role model ids of a factory memory settings row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FactoryMemorySettings {
    pub observer_model_id: Option<String>,
    pub reflector_model_id: Option<String>,
}

/// The memory-settings user id for a factory project: `factory-project:<id>`
/// (`@mastra/factory` dist/storage/domains/projects/base.js L27, `factoryProjectSettingsUserId`).
pub fn factory_project_settings_user_id(factory_project_id: &str) -> String {
    format!("factory-project:{factory_project_id}")
}

/// The user id used when no factory project or tenant scope applies.
pub const LOCAL_SCOPE: &str = "local";

/// Reads the factory memory settings row for one org and user (`memorySettingsStorage.get`).
/// A store error is `Unavailable`; a missing row (`null` in the dist) carries no role ids.
/// The caller passes the user id from `factory_project_settings_user_id`, or `LOCAL_SCOPE`.
pub fn factory_memory(store: &impl OmSettingsStore, org_id: &str, user_id: &str) -> FactoryMemory {
    match store.get(org_id, user_id) {
        Ok(record) => {
            let stored = StoredOmRecord::from_json(record.as_ref());
            FactoryMemory::Settings(FactoryMemorySettings {
                observer_model_id: stored.observer_model_id,
                reflector_model_id: stored.reflector_model_id,
            })
        }
        Err(_) => FactoryMemory::Unavailable,
    }
}

/// Everything one role's model resolution reads, gathered once per request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmRoleInput {
    pub role: OmRole,
    /// `state.factoryProjectId` is a string.
    pub is_factory: bool,
    /// `None` when the request carries no factory memory settings context.
    pub factory_memory: Option<FactoryMemory>,
    pub route_memory: RouteMemory,
    pub controller: ControllerRoleState,
    pub settings_override: Option<String>,
}

/// A role's resolved model: Memory's `auto` policy, one concrete model id, or the whole route
/// memory model list when the active route names more than one (`memory.js` L94-99).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleModel<'a> {
    /// Memory's `auto` policy, from the string selection `"auto"` only.
    Auto,
    /// A concrete id. An object selection `{modelId: "auto"}` lands here as `Model("auto")`, and
    /// the resolver must throw `Invalid model id: auto` for it (`agents/model.js:135`).
    Model(String),
    Route(&'a [RouteMemoryModel]),
}

/// `resolveOmRoleModelForRequest`'s order: factory settings, then the route's memory models,
/// then the controller selection, the settings override, and the legacy id. Anything not
/// concrete falls back to `auto`.
pub fn resolve_om_role_model(input: &OmRoleInput) -> RoleModel<'_> {
    match &input.factory_memory {
        Some(FactoryMemory::Unavailable) => return RoleModel::Auto,
        None if input.is_factory => return RoleModel::Auto,
        Some(FactoryMemory::Settings(settings)) => {
            let model = match input.role {
                OmRole::Observer => &settings.observer_model_id,
                OmRole::Reflector => &settings.reflector_model_id,
            };
            return model
                .as_deref()
                .filter(|id| !id.is_empty())
                .map_or(RoleModel::Auto, |id| RoleModel::Model(id.to_owned()));
        }
        None => {}
    }
    match &input.route_memory {
        RouteMemory::Auto => return RoleModel::Auto,
        RouteMemory::Models(models) => match models.as_slice() {
            [only] => return RoleModel::Model(only.model_id.clone()),
            [_, _, ..] => return RoleModel::Route(models),
            [] => {}
        },
        RouteMemory::None => {}
    }
    if input.controller.auto {
        return RoleModel::Auto;
    }
    if let Some(selection) = input.controller.selection.as_deref() {
        if !selection.is_empty() {
            return RoleModel::Model(selection.to_owned());
        }
    }
    let concrete = input
        .settings_override
        .as_deref()
        .or(input.controller.legacy_model_id.as_deref())
        .filter(|id| !id.is_empty());
    concrete.map_or(RoleModel::Auto, |id| RoleModel::Model(id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn entry(id: &str, memory: Option<&str>) -> RouteEntry {
        RouteEntry {
            id: id.to_owned(),
            memory_model_id: memory.map(str::to_owned),
        }
    }

    fn base(role: OmRole) -> OmRoleInput {
        OmRoleInput {
            role,
            is_factory: false,
            factory_memory: None,
            route_memory: RouteMemory::None,
            controller: ControllerRoleState::default(),
            settings_override: None,
        }
    }

    #[test]
    fn controller_selection_wins_over_legacy_id() {
        let state = controller_role_state(
            &meta(json!({"observerModelSelection": "openai/a", "observerModelId": "x"})),
            OmRole::Observer,
        );
        assert_eq!(state.selection.as_deref(), Some("openai/a"));
        assert_eq!(state.legacy_model_id.as_deref(), Some("openai/a"));
    }

    #[test]
    fn controller_auto_selection_has_no_legacy_id() {
        let state = controller_role_state(
            &meta(json!({"reflectorModelSelection": "auto"})),
            OmRole::Reflector,
        );
        assert_eq!(state.selection.as_deref(), Some("auto"));
        assert_eq!(state.legacy_model_id, None);
        assert!(state.auto);
    }

    #[test]
    fn controller_legacy_id_seeds_both_fields() {
        let state = controller_role_state(&meta(json!({"observerModelId": "m"})), OmRole::Observer);
        assert_eq!(
            state,
            ControllerRoleState {
                selection: Some("m".to_owned()),
                auto: false,
                legacy_model_id: Some("m".to_owned()),
            }
        );
    }

    #[test]
    fn controller_non_string_metadata_is_ignored() {
        let state = controller_role_state(
            &meta(json!({"observerModelSelection": 3})),
            OmRole::Observer,
        );
        assert_eq!(state, ControllerRoleState::default());
    }

    #[test]
    fn controller_object_selection_reads_its_model_id() {
        let state = controller_role_state(
            &meta(
                json!({"observerModelSelection": {"modelId": "openai/o"}, "observerModelId": "x"}),
            ),
            OmRole::Observer,
        );
        assert_eq!(
            state,
            ControllerRoleState {
                selection: Some("openai/o".to_owned()),
                auto: false,
                legacy_model_id: Some("openai/o".to_owned()),
            }
        );
    }

    #[test]
    fn controller_object_selection_without_model_id_falls_back_to_legacy() {
        let state = controller_role_state(
            &meta(json!({"observerModelSelection": {"modelId": ""}, "observerModelId": "m"})),
            OmRole::Observer,
        );
        assert_eq!(state.selection.as_deref(), Some("m"));
        assert_eq!(state.legacy_model_id.as_deref(), Some("m"));
    }

    #[test]
    fn controller_object_auto_is_an_ordinary_id() {
        let state = controller_role_state(
            &meta(json!({"observerModelSelection": {"modelId": "auto"}})),
            OmRole::Observer,
        );
        assert!(!state.auto);
        assert_eq!(state.selection.as_deref(), Some("auto"));
    }

    #[test]
    fn object_auto_selection_is_not_the_auto_policy() {
        let mut input = base(OmRole::Observer);
        input.controller = ControllerRoleState {
            selection: Some("auto".to_owned()),
            auto: false,
            legacy_model_id: Some("auto".to_owned()),
        };
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("auto".to_owned())
        );
    }

    #[test]
    fn string_auto_selection_beats_settings_override() {
        let mut input = base(OmRole::Observer);
        input.controller = ControllerRoleState {
            selection: Some("auto".to_owned()),
            auto: true,
            legacy_model_id: None,
        };
        input.settings_override = Some("ovr".to_owned());
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn session_route_caps_and_starts_at_pending_hop() {
        let entries: Vec<RouteEntry> = (0..40).map(|i| entry(&format!("e{i}"), None)).collect();
        assert_eq!(session_route(&entries, None).len(), 32);
        let from = session_route(&entries, Some("e5"));
        assert_eq!(from.first().map(|e| e.id.as_str()), Some("e5"));
        assert_eq!(from.len(), 27);
    }

    #[test]
    fn session_route_unknown_pending_target_keeps_whole_route() {
        let entries = vec![entry("a", None), entry("b", None)];
        assert_eq!(session_route(&entries, Some("zz")).len(), 2);
    }

    #[test]
    fn route_memory_auto_first_entry_wins() {
        let route = vec![entry("a", Some("auto")), entry("b", Some("m"))];
        assert_eq!(route_memory(&route, |_| true), RouteMemory::Auto);
    }

    #[test]
    fn route_memory_names_repeated_entry_occurrences() {
        let route = vec![
            entry("a", Some("m1")),
            entry("a", Some("m2")),
            entry("a", Some("m1")),
        ];
        assert_eq!(
            route_memory(&route, |_| true),
            RouteMemory::Models(vec![
                RouteMemoryModel {
                    id: "a:memory".to_owned(),
                    model_id: "m1".to_owned()
                },
                RouteMemoryModel {
                    id: "a:memory#2".to_owned(),
                    model_id: "m2".to_owned()
                },
            ])
        );
    }

    #[test]
    fn route_memory_stops_at_first_unresolvable_model() {
        let route = vec![entry("a", Some("bad")), entry("b", Some("good"))];
        assert_eq!(route_memory(&route, |id| id != "bad"), RouteMemory::None);
    }

    #[test]
    fn factory_unavailable_store_forces_auto() {
        let mut input = base(OmRole::Observer);
        input.factory_memory = Some(FactoryMemory::Unavailable);
        input.route_memory = RouteMemory::Models(vec![RouteMemoryModel {
            id: "a:memory".to_owned(),
            model_id: "m".to_owned(),
        }]);
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn factory_session_without_context_is_auto() {
        let mut input = base(OmRole::Reflector);
        input.is_factory = true;
        input.controller.selection = Some("m".to_owned());
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn factory_row_beats_route_and_selection() {
        let mut input = base(OmRole::Observer);
        input.factory_memory = Some(FactoryMemory::Settings(FactoryMemorySettings {
            observer_model_id: Some("row".to_owned()),
            reflector_model_id: None,
        }));
        input.controller.selection = Some("sel".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("row".to_owned())
        );
    }

    #[test]
    fn factory_row_without_role_model_is_auto() {
        let mut input = base(OmRole::Reflector);
        input.factory_memory = Some(FactoryMemory::Settings(FactoryMemorySettings::default()));
        input.controller.selection = Some("sel".to_owned());
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn route_with_several_models_returns_the_whole_list() {
        let mut input = base(OmRole::Observer);
        let models = vec![
            RouteMemoryModel {
                id: "a:memory".to_owned(),
                model_id: "first".to_owned(),
            },
            RouteMemoryModel {
                id: "b:memory".to_owned(),
                model_id: "second".to_owned(),
            },
        ];
        input.route_memory = RouteMemory::Models(models.clone());
        input.controller.selection = Some("sel".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Route(models.as_slice())
        );
    }

    #[test]
    fn route_with_one_model_is_that_concrete_id() {
        let mut input = base(OmRole::Observer);
        input.route_memory = RouteMemory::Models(vec![RouteMemoryModel {
            id: "a:memory".to_owned(),
            model_id: "only".to_owned(),
        }]);
        input.controller.selection = Some("sel".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("only".to_owned())
        );
    }

    #[test]
    fn route_auto_beats_controller_selection() {
        let mut input = base(OmRole::Observer);
        input.route_memory = RouteMemory::Auto;
        input.controller.selection = Some("sel".to_owned());
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn selection_auto_is_auto_and_beats_override() {
        let mut input = base(OmRole::Observer);
        input.controller = controller_role_state(
            &meta(json!({"observerModelSelection": "auto"})),
            OmRole::Observer,
        );
        input.settings_override = Some("ovr".to_owned());
        assert_eq!(resolve_om_role_model(&input), RoleModel::Auto);
    }

    #[test]
    fn selection_beats_settings_override_and_legacy() {
        let mut input = base(OmRole::Observer);
        input.controller = ControllerRoleState {
            selection: Some("sel".to_owned()),
            auto: false,
            legacy_model_id: Some("legacy".to_owned()),
        };
        input.settings_override = Some("ovr".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("sel".to_owned())
        );
    }

    #[test]
    fn settings_override_beats_legacy() {
        let mut input = base(OmRole::Observer);
        input.controller.legacy_model_id = Some("legacy".to_owned());
        input.settings_override = Some("ovr".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("ovr".to_owned())
        );
    }

    #[test]
    fn legacy_id_then_auto_when_nothing_set() {
        let mut input = base(OmRole::Reflector);
        input.controller.legacy_model_id = Some("legacy".to_owned());
        assert_eq!(
            resolve_om_role_model(&input),
            RoleModel::Model("legacy".to_owned())
        );
        assert_eq!(
            resolve_om_role_model(&base(OmRole::Reflector)),
            RoleModel::Auto
        );
    }

    #[test]
    fn settings_override_reads_only_truthy_strings() {
        let settings = Settings {
            doc: meta(
                json!({"models": {"observerModelOverride": "ovr", "reflectorModelOverride": ""}}),
            ),
            experimental_agent_settings_path: None,
            loaded_signals: None,
        };
        assert_eq!(
            settings_role_override(&settings, OmRole::Observer).as_deref(),
            Some("ovr")
        );
        assert_eq!(settings_role_override(&settings, OmRole::Reflector), None);
    }

    struct FakeStore(Result<Option<Value>, String>);

    impl OmSettingsStore for FakeStore {
        fn ensure_ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn get(&self, _org: &str, _user: &str) -> Result<Option<Value>, String> {
            self.0.clone()
        }
        fn patch(&self, _org: &str, _user: &str, _patch: Map<String, Value>) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn factory_store_error_is_unavailable() {
        let store = FakeStore(Err("down".to_owned()));
        assert_eq!(factory_memory(&store, "o", "u"), FactoryMemory::Unavailable);
    }

    #[test]
    fn factory_store_row_yields_role_model_ids() {
        let store = FakeStore(Ok(Some(
            json!({"observerModelId": "obs", "reflectorModelId": null}),
        )));
        assert_eq!(
            factory_memory(&store, "o", "u"),
            FactoryMemory::Settings(FactoryMemorySettings {
                observer_model_id: Some("obs".to_owned()),
                reflector_model_id: None,
            })
        );
    }
}
