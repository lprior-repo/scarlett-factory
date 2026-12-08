//! Native port of `onboarding/settings.ts` (Scarlett/Mastra Code settings load and save).

pub mod build;
pub mod defaults;
pub mod headers;
pub mod js;
pub mod load;
pub mod migrate;
pub mod model;
pub mod om_packs;
pub mod packs;
pub mod parse;
pub mod providers;
pub mod save;
pub mod sections;
pub mod stt;

pub use load::load_settings;
pub use model::{Settings, SettingsError};
pub use save::save_settings;
