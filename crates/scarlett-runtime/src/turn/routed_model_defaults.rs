use serde_json::json;

use crate::turn::FactoryError;
use crate::turn::credential_policy::{
    is_factory_project_uuid, resolve_factory_model_policy, routed_personal_defaults,
};
use crate::turn::model_packs::{
    DEFAULT_THINKING_LEVEL, FACTORY_MODEL_SELECTION_SETTING, ModelPackSet, PackModel,
    parse_stored_model_selection, resolve_model_selection,
};
use crate::turn::ports::{CredentialScope, Deps};
use crate::turn::request::{Controller, RequestContext};

const PERSONAL_DEFAULTS_READ_FAILED: &str =
    "[factory] Could not read the personal model defaults; using medium and no model packs.";
const MODEL_DEFAULTS_READ_FAILED: &str =
    "[factory] Could not read the model defaults; using medium and no model packs.";
const SELECTION_RECORD_FAILED: &str = "[factory] Could not record the session model selection.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedModelDefaults {
    pub thinking_level: String,
    pub model_pack_set: ModelPackSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedWarning {
    pub message: &'static str,
    pub error: FactoryError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedRead {
    pub defaults: RoutedModelDefaults,
    pub warnings: Vec<RoutedWarning>,
}

pub fn unrouted_defaults() -> RoutedModelDefaults {
    RoutedModelDefaults {
        thinking_level: DEFAULT_THINKING_LEVEL.to_owned(),
        model_pack_set: ModelPackSet::empty(),
    }
}

fn sessionless_factory_project_id(controller: &dyn Controller) -> Option<String> {
    if let Some(state_project) = controller
        .state_factory_project_id()
        .filter(|id| !id.is_empty())
    {
        return Some(state_project.to_owned());
    }
    controller
        .resource_id()
        .filter(|resource| is_factory_project_uuid(resource))
        .map(str::to_owned)
}

fn unsigned_factory_project_id(
    controller: &dyn Controller,
    deps: &Deps<'_>,
) -> Result<Option<String>, FactoryError> {
    let source = match controller.session_id().filter(|id| !id.is_empty()) {
        Some(session_id) => deps.source_control.get_by_session_id(session_id)?,
        None => None,
    };
    Ok(source
        .and_then(|session| session.factory_project_id)
        .or_else(|| sessionless_factory_project_id(controller)))
}

pub fn resolve_routed_model_defaults(
    ctx: Option<&RequestContext<'_>>,
    deps: &Deps<'_>,
) -> RoutedRead {
    let unrouted = || RoutedRead {
        defaults: unrouted_defaults(),
        warnings: Vec::new(),
    };
    let Some(ctx) = ctx else {
        return unrouted();
    };
    let Some(controller) = ctx.controller else {
        return unrouted();
    };
    let mut performed = false;
    let memo = ctx.routed_read.get_or_init(|| {
        performed = true;
        read_routed_model_defaults(ctx, controller, deps)
    });
    RoutedRead {
        defaults: memo.defaults.clone(),
        warnings: if performed {
            memo.warnings.clone()
        } else {
            Vec::new()
        },
    }
}

fn read_routed_model_defaults(
    ctx: &RequestContext<'_>,
    controller: &dyn Controller,
    deps: &Deps<'_>,
) -> RoutedRead {
    let mut warnings = Vec::new();
    match read_policy_defaults(ctx, controller, deps, &mut warnings) {
        Ok(defaults) => RoutedRead { defaults, warnings },
        Err(error) => {
            warnings.push(RoutedWarning {
                message: MODEL_DEFAULTS_READ_FAILED,
                error,
            });
            RoutedRead {
                defaults: unrouted_defaults(),
                warnings,
            }
        }
    }
}

fn read_policy_defaults(
    ctx: &RequestContext<'_>,
    controller: &dyn Controller,
    deps: &Deps<'_>,
    warnings: &mut Vec<RoutedWarning>,
) -> Result<RoutedModelDefaults, FactoryError> {
    let policy = resolve_factory_model_policy(ctx, deps)?;
    if let Some(policy) = policy
        .as_ref()
        .filter(|p| p.tenant.credential_scope != CredentialScope::Factory)
    {
        let personal = match routed_personal_defaults(&policy.tenant, deps) {
            Ok(found) => found,
            Err(error) => {
                warnings.push(RoutedWarning {
                    message: PERSONAL_DEFAULTS_READ_FAILED,
                    error,
                });
                None
            }
        };
        return Ok(match personal {
            Some(personal) => RoutedModelDefaults {
                thinking_level: personal
                    .thinking_level
                    .unwrap_or_else(|| DEFAULT_THINKING_LEVEL.to_owned()),
                model_pack_set: ModelPackSet {
                    model_packs: personal.model_packs,
                    default_model_pack_id: personal.default_model_pack_id,
                },
            },
            None => unrouted_defaults(),
        });
    }
    let factory_project_id = match &policy {
        Some(policy) => policy
            .factory_project_id
            .clone()
            .or_else(|| sessionless_factory_project_id(controller)),
        None => unsigned_factory_project_id(controller, deps)?,
    };
    let project = match factory_project_id.filter(|id| !id.is_empty()) {
        Some(id) => deps.projects.get_by_id(&id)?,
        None => None,
    };
    Ok(match project {
        Some(project) => RoutedModelDefaults {
            thinking_level: project.default_thinking_level,
            model_pack_set: ModelPackSet {
                model_packs: project.model_packs,
                default_model_pack_id: project.default_model_pack_id,
            },
        },
        None => unrouted_defaults(),
    })
}

pub fn resolve_session_model_route(
    ctx: Option<&RequestContext<'_>>,
    deps: &Deps<'_>,
) -> Result<SessionModelRoute, FactoryError> {
    let Some(controller) = ctx.and_then(|ctx| ctx.controller) else {
        return Ok(SessionModelRoute::default());
    };
    let stored = controller
        .thread_setting(FACTORY_MODEL_SELECTION_SETTING)?
        .as_ref()
        .and_then(parse_stored_model_selection);
    let RoutedRead {
        defaults,
        mut warnings,
    } = resolve_routed_model_defaults(ctx, deps);
    let pack = resolve_model_selection(
        &defaults.model_pack_set,
        stored.as_ref(),
        controller.session_model_id(),
    );
    if stored.is_none() && !defaults.model_pack_set.model_packs.is_empty() {
        let value = if pack.is_some() {
            json!({ "kind": "default" })
        } else {
            json!({ "kind": "model" })
        };
        if let Err(error) = controller.set_thread_setting(FACTORY_MODEL_SELECTION_SETTING, value) {
            warnings.push(RoutedWarning {
                message: SELECTION_RECORD_FAILED,
                error,
            });
        }
    }
    Ok(SessionModelRoute {
        models: pack.map(|pack| pack.models.clone()).unwrap_or_default(),
        warnings,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionModelRoute {
    pub models: Vec<PackModel>,
    pub warnings: Vec<RoutedWarning>,
}
