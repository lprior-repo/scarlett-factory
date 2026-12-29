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
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Num::Add(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Num::Sub(Box::new(a), Box::new(b))),
            (inner.clone(), inner).prop_map(|(a, b)| Num::Mul(Box::new(a), Box::new(b))),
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
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Pred::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Pred::Or(Box::new(a), Box::new(b))),
            inner.prop_map(|value| Pred::Not(Box::new(value))),
        ]
    })
}

#[test]
fn deterministic_expression_oracle_covers_numeric_exactness_and_boolean_jumps() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 160,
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
        let expected = json!(expression.expected());
        let parsed = parse(&source).unwrap_or_else(|error| panic!("parse {source}: {error}"));
        assert_eq!(
            evaluate(&parsed, &json!({})),
            Ok(expected.clone()),
            "{source}"
        );
        let program =
            Program::compile(&parsed).unwrap_or_else(|error| panic!("compile {source}: {error}"));
        assert_eq!(program.evaluate(&json!({})), Ok(expected), "{source}");
    }

    let predicates = predicates();
    for _ in 0..80 {
        let tree = predicates
            .new_tree(&mut runner)
            .unwrap_or_else(|error| panic!("predicate case: {error}"));
        let expression = tree.current();
        let source = expression.source();
        let expected = Value::Bool(expression.expected());
        let parsed = parse(&source).unwrap_or_else(|error| panic!("parse {source}: {error}"));
        assert_eq!(
            evaluate(&parsed, &json!({})),
            Ok(expected.clone()),
            "{source}"
        );
        let program =
            Program::compile(&parsed).unwrap_or_else(|error| panic!("compile {source}: {error}"));
        assert_eq!(program.evaluate(&json!({})), Ok(expected), "{source}");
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
        assert_eq!(
            evaluate(&parsed, &context),
            Ok(expected.clone()),
            "{source}"
        );
        assert_eq!(program.evaluate(&context), Ok(expected), "{source}");
    }
}
