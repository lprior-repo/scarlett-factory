use ai_deals_core::book::Route;
use ai_deals_core::domain::SellerId;
use axum::http::HeaderMap;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs::File, io::Read, path::Path, sync::Arc};

const MAX_BYTES: u64 = 512 * 1024;
const MAX_RECORDS: usize = 1024;
const MAX_SELLERS: usize = 128;
const MAX_KEY_BYTES: usize = 4096;
pub const SCOPE_HEADER: &str = "x-scarlett-router-scope";

#[derive(Clone, Default)]
pub struct DestinationApprovals(Arc<HashMap<[u8; 32], Approval>>);

struct Approval {
    organization: String,
    project: String,
    principal: String,
    gateway: String,
    sellers: Vec<SellerId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredApproval {
    credential_sha256: String,
    organization: String,
    project: String,
    principal: String,
    gateway: String,
    sellers: Vec<SellerId>,
}

#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    #[error("cannot read destination approvals: {0}")]
    Read(#[from] std::io::Error),
    #[error("destination approvals file exceeds its size limit")]
    Size,
    #[error("invalid destination approvals JSON at line {line}, column {column}")]
    Json { line: usize, column: usize },
    #[error("invalid destination approval")]
    Invalid,
    #[error("a destination approval credential is assigned more than once")]
    DuplicateCredential,
}

impl DestinationApprovals {
    pub fn load(path: &Path) -> Result<Self, ApprovalError> {
        let mut data = Vec::new();
        File::open(path)?.take(MAX_BYTES + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_BYTES {
            return Err(ApprovalError::Size);
        }
        Self::from_json(&data)
    }

    pub fn from_json(data: &[u8]) -> Result<Self, ApprovalError> {
        if data.len() as u64 > MAX_BYTES {
            return Err(ApprovalError::Size);
        }
        let records: Vec<StoredApproval> = serde_json::from_slice(data).map_err(|error| {
            ApprovalError::Json { line: error.line(), column: error.column() }
        })?;
        if records.len() > MAX_RECORDS {
            return Err(ApprovalError::Size);
        }
        let mut approvals = HashMap::with_capacity(records.len());
        for record in records {
            let mut fingerprint = [0; 32];
            hex::decode_to_slice(record.credential_sha256, &mut fingerprint)
                .map_err(|_| ApprovalError::Invalid)?;
            let mut approval = Approval {
                organization: record.organization,
                project: record.project,
                principal: record.principal,
                gateway: record.gateway,
                sellers: record.sellers,
            };
            approval.validate()?;
            if approvals.insert(fingerprint, approval).is_some() {
                return Err(ApprovalError::DuplicateCredential);
            }
        }
        Ok(Self(Arc::new(approvals)))
    }

    pub(crate) fn permits(&self, headers: &HeaderMap, gateway: &str, route: &Route) -> bool {
        if self.0.is_empty() || route.sellers.is_empty() {
            return false;
        }
        let Some(key) = crate::plan::bearer(headers).filter(|key| key.len() <= MAX_KEY_BYTES) else {
            return false;
        };
        let fingerprint: [u8; 32] = Sha256::digest(key).into();
        self.0.get(&fingerprint).is_some_and(|approval| {
            approval.gateway == gateway
                && approval.matches_scope(headers)
                && route.ids().all(|seller| approval.sellers.binary_search(seller).is_ok())
        })
    }
}

impl Approval {
    fn validate(&mut self) -> Result<(), ApprovalError> {
        if ![self.organization.as_str(), &self.project, &self.principal]
            .into_iter()
            .all(|id| !id.trim().is_empty() && id.len() <= 256)
            || self.gateway.len() > 2048
            || self.sellers.is_empty()
            || self.sellers.len() > MAX_SELLERS
        {
            return Err(ApprovalError::Invalid);
        }
        let url = reqwest::Url::parse(&self.gateway).map_err(|_| ApprovalError::Invalid)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(ApprovalError::Invalid);
        }
        self.sellers.sort_unstable();
        self.sellers.dedup();
        Ok(())
    }

    fn matches_scope(&self, headers: &HeaderMap) -> bool {
        let mut scopes = headers.get_all(SCOPE_HEADER).iter();
        let Some(scope) = scopes.next() else {
            return false;
        };
        if scopes.next().is_some() || scope.len() > 8192 {
            return false;
        }
        serde_json::from_slice::<[std::borrow::Cow<'_, str>; 3]>(scope.as_bytes())
            .is_ok_and(|[org, project, principal]| {
                org == self.organization && project == self.project && principal == self.principal
            })
    }
}
