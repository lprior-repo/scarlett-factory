use serde::{Deserialize, Serialize};

pub const MAX_REASON_BYTES: usize = 300;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewAnswer {
    pub yes: bool,
    #[serde(deserialize_with = "read_reason")]
    reason: String,
}

impl ReviewAnswer {
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

fn read_reason<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let reason = String::deserialize(input)?;
    let trimmed = reason.trim();
    if trimmed.is_empty()
        || reason.len() > MAX_REASON_BYTES
        || reason
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(serde::de::Error::custom(
            "each review reason must be one nonblank line of at most 300 bytes",
        ));
    }
    Ok(reason)
}

macro_rules! review_rubric {
    ($($field:ident => $question:literal),+ $(,)?) => {
        #[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct ReviewRubric {
            $($field: ReviewAnswer),+
        }

        impl ReviewRubric {
            pub const QUESTIONS: [(&'static str, &'static str); 8] = [
                $((stringify!($field), $question)),+
            ];

            pub fn answers(&self) -> impl Iterator<Item = (&'static str, &ReviewAnswer)> {
                [$( &self.$field ),+]
                    .into_iter()
                    .zip(Self::QUESTIONS)
                    .map(|(answer, (_, question))| (question, answer))
            }

            pub fn permits_approval(&self) -> bool {
                self.answers().all(|(_, answer)| answer.yes)
            }
        }
    };
}

review_rubric! {
    exact_scope => "Does the change implement exactly the requested behavior?",
    tests_preserved => "Were all acceptance tests kept strong, run, and free of special cases?",
    minimal_change => "Is this the smallest readable change, without unused generics, one-implementation traits or unneeded configuration, preferring std and justifying each new dependency by a clause or measured win?",
    typed_errors => "Are errors typed, with no panics on error paths?",
    efficient_ownership => "Does the change avoid needless clones, shared ownership, boxes, and hot-path allocations?",
    unsafe_reviewed => "Is every unsafe block justified and covered by Miri, or is there no unsafe code?",
    public_docs => "Are public items documented, with doctests where useful?",
    ready_unchanged => "Would a strong Rust engineer approve this change as written, with readability preserved or improved?",
}
