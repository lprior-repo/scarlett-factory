pub struct SttModel {
    pub provider: &'static str,
    pub model: &'static str,
}

const DEFAULT_STT_MODEL_VALUE: SttModel = SttModel {
    provider: "openai",
    model: "whisper-1",
};

pub const STT_MODELS: [SttModel; 15] = [
    DEFAULT_STT_MODEL_VALUE,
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

pub const DEFAULT_STT_MODEL: &SttModel = &DEFAULT_STT_MODEL_VALUE;
pub const DEFAULT_STT_PROVIDER: &str = DEFAULT_STT_MODEL.provider;

fn find_stt_model(provider: &str, model: &str) -> Option<&'static SttModel> {
    STT_MODELS
        .iter()
        .find(|m| m.provider == provider && m.model == model)
}

fn default_model_for_provider(provider: &str) -> Option<&'static SttModel> {
    STT_MODELS.iter().find(|m| m.provider == provider)
}

pub fn resolve_stt_model(provider: &str, model: Option<&str>) -> &'static SttModel {
    if provider.is_empty() {
        return DEFAULT_STT_MODEL;
    }
    let resolved = model
        .filter(|m| !m.is_empty())
        .and_then(|m| find_stt_model(provider, m))
        .or_else(|| default_model_for_provider(provider));
    match resolved {
        Some(model) => model,
        None => DEFAULT_STT_MODEL,
    }
}
