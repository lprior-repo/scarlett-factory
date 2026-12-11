//! Native port of `onboarding/settings.ts` (Scarlett/Mastra Code settings load and save).

pub mod build;
pub mod defaults;
pub mod headers;
/// `initialState` assembly for the agent controller (`createMastraCodeAgentController`).
pub mod initial_state;
pub mod js;
pub mod load;
pub mod migrate;
pub mod model;
<<<<<<< HEAD
=======
pub mod node_builtins;
pub mod node_host;
>>>>>>> origin/main
pub mod om_packs;
/// Model-pack resolution and activation for `--pack` and /models → Activate (`pack-activation.js`).
pub mod pack_activation;
pub mod packs;
pub mod parse;
<<<<<<< HEAD
=======
/// Plugin registry parsing and global/project merge (`plugins/registry.js`).
pub mod plugin_driver;
pub mod plugin_entry;
pub mod plugin_modules;
pub mod plugin_registry;
pub mod plugin_transform;
pub mod plugin_url;
>>>>>>> origin/main
pub mod providers;
pub mod save;
pub mod sections;
pub mod stt;
<<<<<<< HEAD
=======
/// Thread-create request normalization shared with the factory memory API (`create_thread`).
pub mod thread_create;
>>>>>>> origin/main

pub use load::load_settings;
pub use model::{Settings, SettingsError};
pub use save::save_settings;
