use crate::domain::Spend;
use std::fmt;

pub const HEADER: &str = "x-ai-deals-requests";
const MAX_ID: usize = 128;

#[derive(Debug, Default)]
pub struct Receipt(Vec<Sent>);

#[derive(Debug, Default)]
struct Sent {
    local: bool,
    id: Option<String>,
    refused: bool,
    charged: Option<Spend>,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id != "local"
        && id != "none"
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Receipt {
    pub fn sent_to_cloud(&mut self) {
        self.0.push(Sent {
            local: false,
            id: None,
            refused: false,
            charged: None,
        });
    }

    pub fn sent_to_local(&mut self) {
        self.0.push(Sent {
            local: true,
            id: None,
            refused: false,
            charged: Some(Spend::new(0)),
        });
    }

    pub fn answered(&mut self, id: Option<&str>, refused: bool) {
        if let Some(sent) = self.0.last_mut() {
            sent.id = id.filter(|id| valid_id(id)).map(str::to_owned);
            sent.refused = refused;
        }
    }

    pub fn charged(&mut self, charge: Spend) {
        if let Some(sent) = self.0.last_mut().filter(|sent| !sent.local) {
            sent.charged = Some(charge);
        }
    }
}

impl fmt::Display for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        for (index, sent) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            match &sent.id {
                _ if sent.local => f.write_str("local")?,
                Some(id) => f.write_str(id)?,
                None => f.write_str("?")?,
            }
            if sent.refused && sent.id.is_some() && !sent.local {
                f.write_str("!")?;
            }
            if let Some(charge) = sent.charged {
                write!(f, "={}", charge.get())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_attempt_is_listed_with_what_is_known_of_it() {
        let mut receipt = Receipt::default();
        assert_eq!(receipt.to_string(), "none");
        receipt.sent_to_cloud();
        assert_eq!(receipt.to_string(), "?");
        receipt.answered(Some("a-1"), true);
        receipt.sent_to_local();
        receipt.answered(Some("ignored"), true);
        receipt.charged(Spend::new(9));
        receipt.sent_to_cloud();
        receipt.answered(Some("b_2"), false);
        receipt.charged(Spend::new(7));
        receipt.sent_to_cloud();
        receipt.answered(Some("bad,id=0"), true);
        assert_eq!(receipt.to_string(), "a-1!,local=0,b_2=7,?");
    }
}
