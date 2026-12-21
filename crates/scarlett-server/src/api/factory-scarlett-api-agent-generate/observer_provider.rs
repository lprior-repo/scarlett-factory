use std::borrow::Cow;

use scarlett_runtime::observation::observe::request::ObserverTextRequest;
use scarlett_runtime::turn::{
    FactoryError,
    complete_text::anthropic_content,
    provider::WireRequest,
    reply_source::{ReplySource, Streamed},
    rig_http::RigHttp,
    step_observer::NoObserver,
    turn_wire::WireKind,
};

use super::request::{Part, Turn, provider_request};

pub(super) async fn observe(
    http: &RigHttp,
    main: &WireRequest,
    provider: WireKind,
    model_id: &str,
    request: ObserverTextRequest,
) -> Result<String, FactoryError> {
    let turn = Turn {
        role: "user",
        parts: request
            .user_content
            .iter()
            .map(|text| Part::Text(Cow::Borrowed(text)))
            .collect(),
    };
    let mut wire = provider_request(
        provider,
        model_id,
        &[&request.system],
        &[turn],
        true,
        &[],
        None,
    )?;
    wire.headers.clone_from(&main.headers);
    wire.path.clone_from(&main.path);
    let reply = Streamed {
        provider: http,
        kind: provider,
        observer: &NoObserver,
    }
    .reply(&wire)
    .await?;
    if !(200..300).contains(&reply.status) {
        return Err(FactoryError::new(format!(
            "observer provider returned HTTP {}",
            reply.status
        )));
    }
    let body = reply.body;
    let text = match provider {
        WireKind::OpenAi => super::openai::output_text(&body).map(str::to_owned),
        WireKind::Anthropic => Some(anthropic_content(&body)),
    };
    text.filter(|text| !text.is_empty())
        .ok_or_else(|| FactoryError::new("observer provider returned no text"))
}
