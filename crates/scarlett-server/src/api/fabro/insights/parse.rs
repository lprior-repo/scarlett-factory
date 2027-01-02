use std::any::TypeId;
use std::cell::Cell;

use sqlparser::ast::{Expr, Query};
use sqlparser::dialect::{Dialect, PostgreSqlDialect, Precedence};
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Token, Tokenizer};

use super::compile::Refusal;

const MAX_TOKENS: usize = 4_000;
const MAX_NESTING: usize = 24;
const MAX_PARSE_STEPS: usize = 40_000;
const RECURSION_LIMIT: usize = 48;
const PARSE_STACK_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
struct InsightDialect {
    postgres: PostgreSqlDialect,
    steps: Cell<usize>,
}

impl Dialect for InsightDialect {
    fn dialect(&self) -> TypeId {
        self.postgres.dialect()
    }

    fn identifier_quote_style(&self, identifier: &str) -> Option<char> {
        self.postgres.identifier_quote_style(identifier)
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        self.postgres.is_delimited_identifier_start(ch)
    }

    fn is_identifier_start(&self, ch: char) -> bool {
        self.postgres.is_identifier_start(ch)
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        self.postgres.is_identifier_part(ch)
    }

    fn is_custom_operator_part(&self, ch: char) -> bool {
        self.postgres.is_custom_operator_part(ch)
    }

    fn get_next_precedence(&self, parser: &Parser) -> Option<Result<u8, ParserError>> {
        self.postgres.get_next_precedence(parser)
    }

    fn prec_value(&self, prec: Precedence) -> u8 {
        self.postgres.prec_value(prec)
    }

    fn supports_filter_during_aggregation(&self) -> bool {
        true
    }

    fn supports_nested_comments(&self) -> bool {
        true
    }

    fn supports_string_escape_constant(&self) -> bool {
        true
    }

    fn supports_interval_options(&self) -> bool {
        true
    }

    fn parse_prefix(&self, _: &mut Parser) -> Option<Result<Expr, ParserError>> {
        match self.steps.get().checked_sub(1) {
            Some(left) => {
                self.steps.set(left);
                None
            }
            None => Some(Err(ParserError::RecursionLimitExceeded)),
        }
    }
}

pub(super) fn parse(sql: &str) -> Result<Box<Query>, Refusal> {
    std::thread::scope(|scope| {
        let parsing = std::thread::Builder::new()
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || parse_bounded(sql))
            .map_err(|_| Refusal::syntax("the query could not be checked"))?;
        parsing
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn parse_bounded(sql: &str) -> Result<Box<Query>, Refusal> {
    let dialect = InsightDialect {
        postgres: PostgreSqlDialect {},
        steps: Cell::new(MAX_PARSE_STEPS),
    };
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize_with_location()
        .map_err(|error| Refusal::syntax(error.to_string()))?;
    let mut nesting = 0_usize;
    let mut count = 0_usize;
    let mut after_interval = false;
    for token in &tokens {
        match &token.token {
            Token::Whitespace(_) => continue,
            Token::LParen => nesting += 1,
            Token::RParen => nesting = nesting.saturating_sub(1),
            Token::LBracket | Token::RBracket | Token::LBrace | Token::RBrace => {
                return Err(Refusal::not_allowed("Arrays and brackets"));
            }
            Token::Placeholder(_) => return Err(Refusal::not_allowed("Query parameters")),
            Token::Word(word) if count == 0 => {
                if !matches!(word.keyword, Keyword::SELECT | Keyword::WITH) {
                    return Err(Refusal::single_select());
                }
            }
            _ if count == 0 => return Err(Refusal::single_select()),
            _ => {}
        }
        count += 1;
        let interval =
            matches!(&token.token, Token::Word(word) if word.keyword == Keyword::INTERVAL);
        if interval && after_interval {
            return Err(Refusal::syntax("INTERVAL cannot be repeated"));
        }
        after_interval = interval;
        if nesting > MAX_NESTING {
            return Err(Refusal::syntax("the query is nested too deeply"));
        }
        if count > MAX_TOKENS {
            return Err(Refusal::syntax("the query has too many parts"));
        }
    }
    let mut parser = Parser::new(&dialect)
        .with_recursion_limit(RECURSION_LIMIT)
        .with_tokens_with_locations(tokens);
    let query = parser.parse_query().map_err(|error| match error {
        ParserError::RecursionLimitExceeded => Refusal::syntax("the query is too complex to check"),
        error => Refusal::syntax(error.to_string()),
    })?;
    while parser.consume_token(&Token::SemiColon) {}
    if parser.peek_token_ref().token != Token::EOF {
        return Err(Refusal::single_select());
    }
    Ok(query)
}
