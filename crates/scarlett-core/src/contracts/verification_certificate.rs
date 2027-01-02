use serde::Deserialize;
use serde_json::Value;

pub const EXPECTED_REVIEWERS: usize = 9;
pub const ROLES: [&str; EXPECTED_REVIEWERS] = [
    "SpecFidelityReviewer",
    "ProofIntegrityAuditor",
    "DeterminismPurityValidator",
    "BareMetalPerfReviewer",
    "SecurityRbacReviewer",
    "ProtocolFuzzValidator",
    "MutationTestAuditor",
    "ChaosCoverageReviewer",
    "ToolchainBuildValidator",
];
pub const ISSUED_BY: &str = "ReleaseQuorumJudge";
pub const INCONSISTENT: &str = "Incomplete or inconsistent review certificate";

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Certificate {
    pub issued_by: String,
    pub approved: bool,
    pub unanimous_required: bool,
    pub evidence_complete: bool,
    pub reviewers_approved: usize,
    pub reviewers_total: usize,
    pub critical_count: usize,
    pub high_count: usize,
    pub workspace_fnv1a_digest: String,
    pub verdicts: Vec<Verdict>,
    pub remediation_tickets: Vec<Ticket>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Verdict {
    pub reviewer: String,
    pub approved: bool,
    pub llm_audited: bool,
    pub cross_model_isolated: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Finding {
    pub severity: String,
    pub message: String,
    pub file: String,
    pub remediation: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Ticket {
    pub severity: String,
    pub file: String,
    pub summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn certificate(approved: bool) -> Value {
        let verdicts: Vec<Value> = ROLES
            .iter()
            .enumerate()
            .map(|(index, role)| {
                json!({
                    "reviewer": role,
                    "approved": approved,
                    "llm_audited": index % 2 == 0,
                    "cross_model_isolated": true,
                    "findings": if approved { json!([]) } else { json!([{
                        "severity": "Critical",
                        "message": "missing guard",
                        "file": "src/lib.rs",
                        "remediation": "add the guard",
                    }]) },
                })
            })
            .collect();
        json!({
            "issued_by": ISSUED_BY,
            "approved": approved,
            "unanimous_required": true,
            "evidence_complete": approved,
            "reviewers_approved": if approved { EXPECTED_REVIEWERS } else { 0 },
            "reviewers_total": EXPECTED_REVIEWERS,
            "critical_count": if approved { 0 } else { EXPECTED_REVIEWERS },
            "high_count": 0,
            "workspace_fnv1a_digest": "abc123",
            "verdicts": verdicts,
            "remediation_tickets": [],
        })
    }

    fn bytes(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    #[test]
    fn approval_rule_and_outcome_agree_for_edge_verdicts() {
        let clean = certificate(true);
        let parsed: Certificate = serde_json::from_value(clean.clone()).unwrap();
        assert!(parsed.is_approved());
        assert_eq!(parsed.outcome(), Outcome::Approved);
        assert!(validate_bytes(&bytes(&clean), Some(0)).is_ok());

        let mut incomplete = clean.clone();
        incomplete["evidence_complete"] = json!(false);
        let parsed: Certificate = serde_json::from_value(incomplete).unwrap();
        assert_eq!(parsed.outcome(), Outcome::IncompleteEvidence);
        assert!(!parsed.is_approved());

        let mut high = clean.clone();
        high["high_count"] = json!(1);
        let parsed: Certificate = serde_json::from_value(high.clone()).unwrap();
        assert_eq!(parsed.outcome(), Outcome::IssuesFound);
        assert!(!parsed.is_approved());
        assert!(validate_bytes(&bytes(&high), Some(0)).is_err());

        let rejected = certificate(false);
        assert!(validate_bytes(&bytes(&rejected), Some(1)).is_ok());
        assert!(validate_bytes(&bytes(&rejected), Some(0)).is_err());
        assert!(validate_bytes(&bytes(&clean), Some(1)).is_err());

        let mutators: [fn(&mut Value); 8] = [
            |c| c["issued_by"] = json!("Other"),
            |c| c["unanimous_required"] = json!(false),
            |c| c["workspace_fnv1a_digest"] = json!(""),
            |c| c["reviewers_total"] = json!(8),
            |c| c["reviewers_approved"] = json!(8),
            |c| c["verdicts"][3]["reviewer"] = json!("GhostReviewer"),
            |c| c["verdicts"][2]["reviewer"] = json!(ROLES[0]),
            |c| c["critical_count"] = json!(1),
        ];
        for mutate in mutators {
            let mut bad = certificate(false);
            mutate(&mut bad);
            assert!(validate_bytes(&bytes(&bad), Some(1)).is_err());
        }
        assert!(validate_bytes(b"not json", Some(0)).is_err());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Approved,
    IncompleteEvidence,
    IssuesFound,
}

impl Outcome {
    pub fn heading(self) -> &'static str {
        match self {
            Self::Approved => "Approved",
            Self::IncompleteEvidence => "Review evidence incomplete",
            Self::IssuesFound => "Review found issues",
        }
    }
}

impl Certificate {
    pub fn ai_review_count(&self) -> usize {
        self.verdicts
            .iter()
            .filter(|verdict| verdict.llm_audited)
            .count()
    }

    pub fn outcome(&self) -> Outcome {
        if !self.evidence_complete {
            Outcome::IncompleteEvidence
        } else if self.is_approved() {
            Outcome::Approved
        } else {
            Outcome::IssuesFound
        }
    }

    pub fn is_approved(&self) -> bool {
        self.approved
            && self.unanimous_required
            && self.evidence_complete
            && self.reviewers_total > 0
            && self.reviewers_approved == self.reviewers_total
            && self.critical_count == 0
            && self.high_count == 0
    }

    pub fn validate(&self, exit: Option<i32>) -> Result<(), &'static str> {
        if self.verdicts.len() != EXPECTED_REVIEWERS {
            return Err(INCONSISTENT);
        }
        let mut role_seen = [false; EXPECTED_REVIEWERS];
        let mut approved_verdicts = 0usize;
        let mut critical_findings = 0usize;
        let mut high_findings = 0usize;
        for verdict in &self.verdicts {
            let slot = ROLES
                .iter()
                .position(|known| *known == verdict.reviewer)
                .ok_or(INCONSISTENT)?;
            let Some(seen) = role_seen.get_mut(slot) else {
                return Err(INCONSISTENT);
            };
            if *seen {
                return Err(INCONSISTENT);
            }
            *seen = true;
            if verdict.approved {
                approved_verdicts += 1;
            }
            for finding in &verdict.findings {
                if finding.severity.eq_ignore_ascii_case("critical") {
                    critical_findings += 1;
                } else if finding.severity.eq_ignore_ascii_case("high") {
                    high_findings += 1;
                }
            }
        }
        if self.issued_by != ISSUED_BY {
            return Err(INCONSISTENT);
        }
        if !self.unanimous_required {
            return Err(INCONSISTENT);
        }
        if self.workspace_fnv1a_digest.is_empty() {
            return Err(INCONSISTENT);
        }
        if self.reviewers_approved != approved_verdicts {
            return Err(INCONSISTENT);
        }
        if self.reviewers_total != EXPECTED_REVIEWERS {
            return Err(INCONSISTENT);
        }
        if self.critical_count != critical_findings || self.high_count != high_findings {
            return Err(INCONSISTENT);
        }
        let unanimous_clean = self.evidence_complete
            && approved_verdicts == EXPECTED_REVIEWERS
            && self.critical_count == 0
            && self.high_count == 0;
        let exit_agrees = match exit {
            Some(0) => self.approved,
            Some(1) => !self.approved,
            _ => false,
        };
        if self.approved != unanimous_clean || !exit_agrees {
            return Err(INCONSISTENT);
        }
        Ok(())
    }
}

pub fn parse_certificate(bytes: &[u8], exit: Option<i32>) -> Result<Certificate, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid review output")?;
    let certificate = Certificate::deserialize(value).map_err(|_| INCONSISTENT)?;
    certificate.validate(exit)?;
    Ok(certificate)
}

pub fn validate_value(value: &Value, exit: Option<i32>) -> Result<(), &'static str> {
    let certificate = Certificate::deserialize(value).map_err(|_| INCONSISTENT)?;
    certificate.validate(exit)
}

pub fn validate_bytes(bytes: &[u8], exit: Option<i32>) -> Result<Value, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid review output")?;
    validate_value(&value, exit)?;
    Ok(value)
}
