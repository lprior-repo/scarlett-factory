use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::controller_chat::{AsyncChatProvider, AsyncChatReply, CancelFlag, TurnFuture};

use super::call_costs::{CallReceipt, CapturedReceipt, RequestCosts};
use super::{CompletedUsage, PartialUsage};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ProviderUsageOutcome {
    #[default]
    Pending,
    Completed(CompletedUsage),
    Partial(PartialUsage),
    Missing,
    /// The provider answered with this non-success HTTP status, so it produced
    /// no completion.
    HttpFailure(u16),
    /// The call was cancelled before a request was sent.
    NotSent,
}

#[derive(Clone, Default)]
pub struct UsageHandle {
    outcome: Arc<Mutex<ProviderUsageOutcome>>,
    receipt: CapturedReceipt,
}

impl UsageHandle {
    pub(super) fn with_receipt(receipt: CapturedReceipt) -> Self {
        Self {
            receipt,
            ..Self::default()
        }
    }

    pub(super) fn receipt(&self) -> Option<CallReceipt> {
        self.receipt.get()
    }

    pub fn snapshot(&self) -> ProviderUsageOutcome {
        self.outcome
            .lock()
            .map(|outcome| outcome.clone())
            .unwrap_or(ProviderUsageOutcome::Missing)
    }

    pub fn take_terminal(&self) -> Option<ProviderUsageOutcome> {
        match self.snapshot() {
            ProviderUsageOutcome::Pending => None,
            outcome => Some(outcome),
        }
    }

    pub(super) fn completed(&self, usage: CompletedUsage) {
        self.set_terminal(ProviderUsageOutcome::Completed(usage));
    }

    pub(super) fn partial(&self, usage: PartialUsage) {
        self.set_terminal(ProviderUsageOutcome::Partial(usage));
    }

    pub(super) fn missing(&self) {
        self.set_terminal(ProviderUsageOutcome::Missing);
    }

    pub(super) fn http_failure(&self, status: u16) {
        self.set_terminal(ProviderUsageOutcome::HttpFailure(status));
    }

    pub(super) fn not_sent(&self) {
        self.set_terminal(ProviderUsageOutcome::NotSent);
    }

    fn set_terminal(&self, terminal: ProviderUsageOutcome) {
        if let Ok(mut outcome) = self.outcome.lock()
            && matches!(*outcome, ProviderUsageOutcome::Pending)
        {
            *outcome = terminal;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_usage_is_scoped_and_only_set_once() {
        let first = UsageHandle::default();
        let second = UsageHandle::default();
        assert_eq!(first.take_terminal(), None);
        first.missing();
        first.partial(PartialUsage {
            provider: None,
            model: None,
            started_at: std::time::SystemTime::UNIX_EPOCH,
            interrupted_at: std::time::SystemTime::UNIX_EPOCH,
            usage: Default::default(),
        });
        assert_eq!(first.take_terminal(), Some(ProviderUsageOutcome::Missing));
        assert_eq!(second.take_terminal(), None);
    }
}

pub trait FundableAsyncChatProvider: AsyncChatProvider {
    fn stream_with_usage<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<(AsyncChatReply, UsageHandle), FactoryError>>;

    fn request_costs(&self) -> Option<RequestCosts> {
        None
    }
}
