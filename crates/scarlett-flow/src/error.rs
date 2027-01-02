#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("parse error: {0}")]
    Parse(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub fn parse_expression(source: &str) -> Result<crate::expr::Expr> {
    crate::expr::parse(source).map_err(Error::Parse)
}
