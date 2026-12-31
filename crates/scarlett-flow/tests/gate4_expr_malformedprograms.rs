use scarlett_flow::{
    expr::{self, Expr},
    program::Program,
};
use serde_json::json;

#[test]
fn public_ast_unknown_root_is_rejected_at_compile() {
    let malformed = Expr::Name("not_a_context_name".to_owned());
    assert!(Program::compile(&malformed).is_err());
}

#[test]
fn public_ast_unsupported_operator_is_rejected_at_compile() {
    let malformed = Expr::Binary(
        "^".to_owned(),
        Box::new(Expr::Literal(json!(2))),
        Box::new(Expr::Literal(json!(3))),
    );
    assert!(Program::compile(&malformed).is_err());
}

#[test]
fn dead_short_circuit_branch_still_rejects_bad_arity() {
    let malformed = Expr::Binary(
        "&&".to_owned(),
        Box::new(Expr::Literal(json!(false))),
        Box::new(Expr::Call("len".to_owned(), Vec::new())),
    );
    assert!(Program::compile(&malformed).is_err());
}

#[test]
fn oversized_public_ast_is_rejected_before_evaluation() {
    let malformed = (0..4097).fold(Expr::Literal(json!(0)), |left, _| {
        Expr::Binary(
            "+".to_owned(),
            Box::new(left),
            Box::new(Expr::Literal(json!(0))),
        )
    });
    assert!(Program::compile(&malformed).is_err());
}

#[test]
fn parsed_expression_uses_public_evaluation_path() {
    let parsed = expr::parse("false && (1 / 0)");
    assert_eq!(
        parsed.and_then(|expression| expr::evaluate(&expression, &json!({}))),
        Ok(json!(false))
    );
}


#[test]
fn empty_expression_is_rejected_at_parse() {
    assert!(expr::parse("").is_err());
}
