//! The curated STT catalog and provider/model resolution (`voice/stt-registry.ts`).
//! Only the `provider`/`model` pairs are kept: settings never reads the resolver fields.

/// A `(provider, model)` pair of the STT catalog. Order matters: the first entry for a
/// provider is its default model, and the first overall entry is the global default.
pub struct SttModel {
    pub provider: &'static str,
    pub model: &'static str,
}

pub const STT_MODELS: [SttModel; 15] = [
    SttModel {
        provider: "openai",
        model: "whisper-1",
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-transcribe",
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-mini-transcribe",
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3-turbo",
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3",
    },
    SttModel {
        provider: "deepgram",
        model: "nova-3",
    },
    SttModel {
        provider: "mistral",
        model: "voxtral-mini-latest",
    },
    SttModel {
        provider: "alibaba",
        model: "qwen3-asr-flash",
    },
    SttModel {
        provider: "alibaba-cn",
        model: "qwen3-asr-flash",
    },
    SttModel {
        provider: "scaleway",
        model: "whisper-large-v3",
    },
    SttModel {
        provider: "nvidia",
        model: "openai/whisper-large-v3",
    },
    SttModel {
        provider: "nearai",
        model: "openai/whisper-large-v3",
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3-turbo",
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3",
    },
    SttModel {
        provider: "evroc",
        model: "KBLab/kb-whisper-large",
    },
];

/// The global default STT model (first registry entry).
pub const DEFAULT_STT_MODEL: &SttModel = &STT_MODELS[0];
/// The default STT provider when none is configured.
pub const DEFAULT_STT_PROVIDER: &str = DEFAULT_STT_MODEL.provider;

fn find_stt_model(provider: &str, model: &str) -> Option<&'static SttModel> {
    STT_MODELS
        .iter()
        .find(|m| m.provider == provider && m.model == model)
}

fn default_model_for_provider(provider: &str) -> Option<&'static SttModel> {
    STT_MODELS.iter().find(|m| m.provider == provider)
}

/// Resolve a provider/model pair. Falls back to the provider default, then the global
/// default, so settings naming an unknown model still get a usable entry. An empty
/// provider or model is treated as absent, as JavaScript's falsy check does.
pub fn resolve_stt_model(provider: &str, model: Option<&str>) -> &'static SttModel {
    if provider.is_empty() {
        return DEFAULT_STT_MODEL;
    }
    model
        .filter(|m| !m.is_empty())
        .and_then(|m| find_stt_model(provider, m))
        .or_else(|| default_model_for_provider(provider))
        .unwrap_or(DEFAULT_STT_MODEL)
}
