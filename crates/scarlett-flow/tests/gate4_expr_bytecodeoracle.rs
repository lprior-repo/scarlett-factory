use proptest::test_runner::{Config, TestRng, TestRunner};
use proptest::{
    prop_oneof,
    strategy::{Strategy, ValueTree},
};
use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
enum Num {
    Lit(i64),
    Add(Box<Num>, Box<Num>),
    Sub(Box<Num>, Box<Num>),
    Mul(Box<Num>, Box<Num>),
}

#[derive(Clone, Debug)]
enum Pred {
    Eq(Num, Num),
    Lt(Num, Num),
    And(Box<Pred>, Box<Pred>),
    Or(Box<Pred>, Box<Pred>),
    Not(Box<Pred>),
}

impl Num {
    fn source(&self) -> String {
        match self {
            Self::Lit(value) => value.to_string(),
            Self::Add(left, right) => format!("({}+{})", left.source(), right.source()),
            Self::Sub(left, right) => format!("({}-{})", left.source(), right.source()),
            Self::Mul(left, right) => format!("({}*{})", left.source(), right.source()),
        }
    }

    fn expected(&self) -> i64 {
        match self {
            Self::Lit(value) => *value,
            Self::Add(left, right) => left.expected() + right.expected(),
            Self::Sub(left, right) => left.expected() - right.expected(),
            Self::Mul(left, right) => left.expected() * right.expected(),
        }
    }
}

impl Pred {
    fn source(&self) -> String {
        match self {
            Self::Eq(left, right) => format!("({}=={})", left.source(), right.source()),
            Self::Lt(left, right) => format!("({}<{})", left.source(), right.source()),
            Self::And(left, right) => format!("({}&&{})", left.source(), right.source()),
            Self::Or(left, right) => format!("({}||{})", left.source(), right.source()),
            Self::Not(value) => format!("!{}", value.source()),
        }
    }

    fn expected(&self) -> bool {
        match self {
            Self::Eq(left, right) => left.expected() == right.expected(),
            Self::Lt(left, right) => left.expected() < right.expected(),
            Self::And(left, right) => left.expected() && right.expected(),
            Self::Or(left, right) => left.expected() || right.expected(),
            Self::Not(value) => !value.expected(),
        }
    }
}

fn nums(depth: u32) -> impl Strategy<Value = Num> {
    let leaf = (-32_i64..=32).prop_map(Num::Lit);
    leaf.prop_recursive(depth, 8, 3, |inner| {
        prop_oneof![
            (proptest::collection::vec(inner, 2), 0_u8..3).prop_map(|(values, which)| {
                let mut values = values.into_iter();
                match (values.next(), values.next(), which) {
                    (Some(a), Some(b), 0) => Num::Add(Box::new(a), Box::new(b)),
                    (Some(a), Some(b), 1) => Num::Sub(Box::new(a), Box::new(b)),
                    (Some(a), Some(b), _) => Num::Mul(Box::new(a), Box::new(b)),
                    _ => Num::Lit(0),
                }
            }),
        ]
    })
}

fn predicates() -> impl Strategy<Value = Pred> {
    let leaves = (nums(2), nums(2), 0_u8..2).prop_map(|(a, b, which)| match which {
        0 => Pred::Eq(a, b),
        _ => Pred::Lt(a, b),
    });
    leaves.prop_recursive(3, 16, 3, |inner| {
        prop_oneof![
            (proptest::collection::vec(inner, 2), 0_u8..3).prop_map(|(values, which)| {
                let mut values = values.into_iter();
                match (values.next(), values.next(), which) {
                    (Some(a), Some(b), 0) => Pred::And(Box::new(a), Box::new(b)),
                    (Some(a), Some(b), 1) => Pred::Or(Box::new(a), Box::new(b)),
                    (Some(a), _, _) => Pred::Not(Box::new(a)),
                    _ => Pred::Not(Box::new(Pred::Eq(Num::Lit(0), Num::Lit(0)))),
                }
            }),
        ]
    })
}

#[test]
fn deterministic_expression_oracle_covers_numeric_exactness_and_boolean_jumps() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: Config::default().cases.max(1_000),
            ..Config::default()
        },
        TestRng::deterministic_rng(Config::default().rng_algorithm),
    );
    let numeric = nums(4);
    for _ in 0..80 {
        let tree = numeric
            .new_tree(&mut runner)
            .unwrap_or_else(|error| panic!("numeric case: {error}"));
        let expression = tree.current();
        let source = expression.source();
        let expected = expression.expected();
        let parsed = parse(&source).unwrap_or_else(|error| panic!("parse {source}: {error}"));
        assert_eq!(
            evaluate(&parsed, &json!({})).as_ref(),
            Ok(&json!(expected)),
            "{source}"
        );
        let program =
            Program::compile(&parsed).unwrap_or_else(|error| panic!("compile {source}: {error}"));
        assert_eq!(program.evaluate(&json!({})).as_ref(), Ok(&json!(expected)), "{source}");
    }

    let predicates = predicates();
    for _ in 0..80 {
        let tree = predicates
            .new_tree(&mut runner)
            .unwrap_or_else(|error| panic!("predicate case: {error}"));
        let expression = tree.current();
        let source = expression.source();
        let expected = expression.expected();
        let parsed = parse(&source).unwrap_or_else(|error| panic!("parse {source}: {error}"));
        assert_eq!(
            evaluate(&parsed, &json!({})).as_ref(),
            Ok(&Value::Bool(expected)),
            "{source}"
        );
        let program =
            Program::compile(&parsed).unwrap_or_else(|error| panic!("compile {source}: {error}"));
        assert_eq!(program.evaluate(&json!({})).as_ref(), Ok(&Value::Bool(expected)), "{source}");
    }
}

#[test]
fn short_circuit_bytecode_does_not_evaluate_unreachable_arithmetic() {
    let context = json!({});
    for (source, expected) in [
        ("false && (1 / 0)", json!(false)),
        ("true || (1 / 0)", json!(true)),
    ] {
        let parsed = parse(source).unwrap_or_else(|error| panic!("parse {source}: {error}"));
        let program =
            Program::compile(&parsed).unwrap_or_else(|error| panic!("compile {source}: {error}"));
        assert_eq!(evaluate(&parsed, &context).as_ref(), Ok(&expected), "{source}");
        assert_eq!(program.evaluate(&context), Ok(expected), "{source}");
    }
}
