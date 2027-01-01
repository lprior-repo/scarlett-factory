use sqlparser::ast::{
    BinaryOperator, CaseWhen, CastKind, CeilFloorKind, DateTimeField, DuplicateTreatment, Expr,
    Function, FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, Ident,
    Interval, TrimWhereField, TypedString, UnaryOperator, Value, WindowFrame, WindowFrameBound,
    WindowFrameUnits, WindowSpec, WindowType,
};

use super::compile::{Compiler, Refusal};
use super::names::{
    Kind, bare_keyword, extract_field, function_rule, identifier, interval_unit, object_name,
    quote_identifier, quote_literal, sql_type,
};

const MAX_NUMBER_LENGTH: usize = 40;
const UNNAMED: &str = "?column?";

impl Compiler<'_> {
    pub(super) fn expression(&mut self, expression: &Expr) -> Result<String, Refusal> {
        self.nested(|compiler| compiler.any_expression(expression))
    }

    fn any_expression(&mut self, expression: &Expr) -> Result<String, Refusal> {
        match expression {
            Expr::Identifier(ident) => self.column(ident),
            Expr::CompoundIdentifier(parts) => self.compound(parts),
            Expr::Value(value) => literal(&value.value),
            Expr::Nested(inner) => self.expression(inner),
            Expr::BinaryOp { .. } => self.binary(expression),
            Expr::UnaryOp { op, expr } => self.unary(*op, expr),
            Expr::Function(function) => self.function(function),
            Expr::Case {
                case_token: _,
                end_token: _,
                operand,
                conditions,
                else_result,
            } => self.case(operand.as_deref(), conditions, else_result.as_deref()),
            Expr::Subquery(query) => Ok(format!("({})", self.query(query)?.0)),
            Expr::Exists { subquery, negated } => {
                Ok(format!("({}EXISTS ({}))", not(*negated), self.query(subquery)?.0))
            }
            _ => self.predicate(expression),
        }
    }

    fn predicate(&mut self, expression: &Expr) -> Result<String, Refusal> {
        match expression {
            Expr::IsFalse(inner) => self.suffix(inner, "IS FALSE"),
            Expr::IsNotFalse(inner) => self.suffix(inner, "IS NOT FALSE"),
            Expr::IsTrue(inner) => self.suffix(inner, "IS TRUE"),
            Expr::IsNotTrue(inner) => self.suffix(inner, "IS NOT TRUE"),
            Expr::IsNull(inner) => self.suffix(inner, "IS NULL"),
            Expr::IsNotNull(inner) => self.suffix(inner, "IS NOT NULL"),
            Expr::IsUnknown(inner) => self.suffix(inner, "IS UNKNOWN"),
            Expr::IsNotUnknown(inner) => self.suffix(inner, "IS NOT UNKNOWN"),
            Expr::IsDistinctFrom(left, right) => self.infix(left, "IS DISTINCT FROM", right),
            Expr::IsNotDistinctFrom(left, right) => {
                self.infix(left, "IS NOT DISTINCT FROM", right)
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                let subject = self.expression(expr)?;
                let list = self.list(list)?;
                Ok(format!("({subject} {}IN ({list}))", not(*negated)))
            }
            Expr::InSubquery {
                expr,
                subquery,
                negated,
            } => {
                let subject = self.expression(expr)?;
                let query = self.query(subquery)?.0;
                Ok(format!("({subject} {}IN ({query}))", not(*negated)))
            }
            Expr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                let subject = self.expression(expr)?;
                let low = self.expression(low)?;
                let high = self.expression(high)?;
                Ok(format!(
                    "({subject} {}BETWEEN {low} AND {high})",
                    not(*negated)
                ))
            }
            Expr::Like {
                negated,
                any: false,
                expr,
                pattern,
                escape_char,
            } => self.like(expr, *negated, "LIKE", pattern, escape_char.as_ref()),
            Expr::ILike {
                negated,
                any: false,
                expr,
                pattern,
                escape_char,
            } => self.like(expr, *negated, "ILIKE", pattern, escape_char.as_ref()),
            Expr::AnyOp {
                left,
                compare_op,
                right,
                is_some: _,
            } => self.quantified(left, compare_op, "ANY", right),
            Expr::AllOp {
                left,
                compare_op,
                right,
            } => self.quantified(left, compare_op, "ALL", right),
            _ => self.conversion(expression),
        }
    }

    fn conversion(&mut self, expression: &Expr) -> Result<String, Refusal> {
        match expression {
            Expr::Cast {
                kind: CastKind::Cast | CastKind::DoubleColon,
                expr,
                data_type,
                array: false,
                format: None,
            } => {
                let value = self.expression(expr)?;
                Ok(format!("CAST({value} AS {})", sql_type(data_type)?.sql))
            }
            Expr::TypedString(TypedString {
                data_type,
                value,
                uses_odbc_syntax: false,
            }) => Ok(format!(
                "CAST({} AS {})",
                literal(&value.value)?,
                sql_type(data_type)?.sql
            )),
            Expr::Interval(interval) => interval_literal(interval),
            Expr::AtTimeZone {
                timestamp,
                time_zone,
            } => self.infix(timestamp, "AT TIME ZONE", time_zone),
            Expr::Extract {
                field,
                syntax: _,
                expr,
            } => {
                let field = extract_field(field)?;
                Ok(format!("EXTRACT({field} FROM {})", self.expression(expr)?))
            }
            Expr::Ceil { expr, field } => self.rounding("ceil", expr, field),
            Expr::Floor { expr, field } => self.rounding("floor", expr, field),
            Expr::Position { expr, r#in } => {
                let part = self.expression(expr)?;
                let whole = self.expression(r#in)?;
                Ok(format!("pg_catalog.\"strpos\"({whole}, {part})"))
            }
            Expr::Substring {
                expr,
                substring_from: Some(from),
                substring_for,
                special: _,
                shorthand: _,
            } => {
                let text = self.expression(expr)?;
                let from = self.expression(from)?;
                let length = match substring_for {
                    Some(length) => {
                        format!(", CAST({} AS pg_catalog.int4)", self.expression(length)?)
                    }
                    None => String::new(),
                };
                Ok(format!(
                    "pg_catalog.\"substr\"({text}, CAST({from} AS pg_catalog.int4){length})"
                ))
            }
            Expr::Trim {
                expr,
                trim_where,
                trim_what,
                trim_characters,
            } => self.trim(
                expr,
                trim_where.as_ref(),
                trim_what.as_deref(),
                trim_characters.as_deref(),
            ),
            _ => Err(Refusal::not_allowed("This expression")),
        }
    }

    fn column(&self, ident: &Ident) -> Result<String, Refusal> {
        let name = identifier(ident)?;
        if !self.has_column(&name) {
            return Err(Refusal::syntax(format!("there is no column {name}")));
        }
        Ok(quote_identifier(&name))
    }

    fn compound(&self, parts: &[Ident]) -> Result<String, Refusal> {
        let [relation, column] = parts else {
            return Err(Refusal::not_allowed("A schema-qualified column"));
        };
        self.qualified_column(&identifier(relation)?, &identifier(column)?)
    }

    fn list(&mut self, expressions: &[Expr]) -> Result<String, Refusal> {
        let mut parts = Vec::with_capacity(expressions.len());
        for expression in expressions {
            parts.push(self.expression(expression)?);
        }
        Ok(parts.join(", "))
    }

    fn suffix(&mut self, inner: &Expr, suffix: &str) -> Result<String, Refusal> {
        Ok(format!("({} {suffix})", self.expression(inner)?))
    }

    fn infix(&mut self, left: &Expr, operator: &str, right: &Expr) -> Result<String, Refusal> {
        let left = self.expression(left)?;
        let right = self.expression(right)?;
        Ok(format!("({left} {operator} {right})"))
    }

    fn binary(&mut self, expression: &Expr) -> Result<String, Refusal> {
        let mut chain = Vec::new();
        let mut first = expression;
        while let Expr::BinaryOp { left, op, right } = first {
            chain.push((op, right));
            first = left;
        }
        let mut sql = self.expression(first)?;
        for (operator, right) in chain.into_iter().rev() {
            let right = self.expression(right)?;
            sql = match operator {
                BinaryOperator::And => format!("({sql} AND {right})"),
                BinaryOperator::Or => format!("({sql} OR {right})"),
                BinaryOperator::StringConcat => {
                    bounded(&format!("({sql} OPERATOR(pg_catalog.||) {right})"))
                }
                BinaryOperator::PGExp | BinaryOperator::BitwiseXor => format!(
                    "pg_catalog.\"power\"({}, {})",
                    as_float(&sql),
                    as_float(&right)
                ),
                operator => format!("({sql} {} {right})", symbol(operator)?),
            };
        }
        Ok(sql)
    }

    fn unary(&mut self, operator: UnaryOperator, inner: &Expr) -> Result<String, Refusal> {
        let inner = self.expression(inner)?;
        match operator {
            UnaryOperator::Not => Ok(format!("(NOT {inner})")),
            UnaryOperator::Minus => Ok(format!("(OPERATOR(pg_catalog.-) {inner})")),
            UnaryOperator::Plus => Ok(format!("(OPERATOR(pg_catalog.+) {inner})")),
            _ => Err(Refusal::not_allowed(format!("The operator {operator}"))),
        }
    }

    fn like(
        &mut self,
        subject: &Expr,
        negated: bool,
        operator: &str,
        pattern: &Expr,
        escape: Option<&Value>,
    ) -> Result<String, Refusal> {
        let subject = self.expression(subject)?;
        let pattern = self.expression(pattern)?;
        let escape = match escape {
            Some(value) => format!(" ESCAPE {}", literal(value)?),
            None => String::new(),
        };
        Ok(format!(
            "({subject} {}{operator} {pattern}{escape})",
            not(negated)
        ))
    }

    fn quantified(
        &mut self,
        left: &Expr,
        operator: &BinaryOperator,
        quantifier: &str,
        right: &Expr,
    ) -> Result<String, Refusal> {
        let Expr::Subquery(query) = right else {
            return Err(Refusal::not_allowed("ANY or ALL without a subquery"));
        };
        let left = self.expression(left)?;
        let operator = comparison(operator)
            .ok_or_else(|| Refusal::not_allowed(format!("The operator {operator}")))?;
        let query = self.query(query)?.0;
        Ok(format!("({left} {operator} {quantifier} ({query}))"))
    }

    fn rounding(
        &mut self,
        name: &str,
        inner: &Expr,
        field: &CeilFloorKind,
    ) -> Result<String, Refusal> {
        if !matches!(
            field,
            CeilFloorKind::DateTimeField(DateTimeField::NoDateTime)
        ) {
            return Err(Refusal::not_allowed("This rounding form"));
        }
        Ok(format!(
            "pg_catalog.\"{name}\"({})",
            self.expression(inner)?
        ))
    }

    fn trim(
        &mut self,
        subject: &Expr,
        side: Option<&TrimWhereField>,
        what: Option<&Expr>,
        characters: Option<&[Expr]>,
    ) -> Result<String, Refusal> {
        let what = match (what, characters) {
            (what, None) => what,
            (None, Some([what])) => Some(what),
            _ => return Err(Refusal::not_allowed("This TRIM form")),
        };
        let mut arguments = self.expression(subject)?;
        if let Some(what) = what {
            arguments.push_str(", ");
            arguments.push_str(&self.expression(what)?);
        }
        Ok(format!("pg_catalog.\"{}\"({arguments})", trim_name(side)))
    }

    fn case(
        &mut self,
        operand: Option<&Expr>,
        conditions: &[CaseWhen],
        otherwise: Option<&Expr>,
    ) -> Result<String, Refusal> {
        let mut sql = String::from("(CASE");
        if let Some(operand) = operand {
            sql.push(' ');
            sql.push_str(&self.expression(operand)?);
        }
        for CaseWhen { condition, result } in conditions {
            let condition = self.expression(condition)?;
            let result = self.expression(result)?;
            sql.push_str(&format!(" WHEN {condition} THEN {result}"));
        }
        if let Some(otherwise) = otherwise {
            sql.push_str(" ELSE ");
            sql.push_str(&self.expression(otherwise)?);
        }
        sql.push_str(" END)");
        Ok(sql)
    }

    fn function(&mut self, function: &Function) -> Result<String, Refusal> {
        let Function {
            name,
            uses_odbc_syntax,
            parameters,
            args,
            filter,
            null_treatment,
            over,
            within_group,
        } = function;
        let name = function_name(object_name(name)?)?;
        if *uses_odbc_syntax
            || !matches!(parameters, FunctionArguments::None)
            || null_treatment.is_some()
        {
            return Err(Refusal::not_allowed("This function form"));
        }
        let arguments = match args {
            FunctionArguments::List(arguments) => arguments,
            FunctionArguments::None => {
                if filter.is_some() || over.is_some() || !within_group.is_empty() {
                    return Err(Refusal::not_allowed("This function form"));
                }
                return bare_keyword(&name)
                    .map(str::to_owned)
                    .ok_or_else(|| unknown_function(&name));
            }
            FunctionArguments::Subquery(_) => {
                return Err(Refusal::not_allowed("A query as a function argument"));
            }
        };
        let rule = function_rule(&name).ok_or_else(|| unknown_function(&name))?;
        let (count, arguments) = self.arguments(&name, rule.kind, arguments)?;
        if !(rule.least..=rule.most).contains(&count) {
            return Err(Refusal::syntax(format!(
                "{name} was given {count} arguments"
            )));
        }
        let aggregate = matches!(rule.kind, Kind::Aggregate | Kind::OrderedSet);
        if filter.is_some() && !aggregate {
            return Err(Refusal::not_allowed(format!("FILTER on {name}")));
        }
        if within_group.is_empty() == (rule.kind == Kind::OrderedSet) {
            return Err(Refusal::syntax(format!(
                "WITHIN GROUP does not fit {name}"
            )));
        }
        let mut sql = match rule.kind {
            Kind::Keyword => format!("{}({arguments})", name.to_ascii_uppercase()),
            _ => format!("pg_catalog.{}({arguments})", quote_identifier(&name)),
        };
        if rule.kind == Kind::GrowingText {
            sql = bounded(&sql);
        }
        if !within_group.is_empty() {
            let order = self.plain_ordering(within_group)?;
            sql.push_str(&format!(" WITHIN GROUP (ORDER BY {order})"));
        }
        if let Some(condition) = filter {
            let condition = self.expression(condition)?;
            sql.push_str(&format!(" FILTER (WHERE {condition})"));
        }
        match (over, rule.kind) {
            (Some(WindowType::WindowSpec(window)), Kind::Aggregate | Kind::Window) => {
                sql.push_str(&self.window(window)?);
            }
            (None, Kind::Window) => {
                return Err(Refusal::syntax(format!("{name} needs an OVER clause")));
            }
            (None, _) => {}
            (Some(_), _) => return Err(Refusal::not_allowed("This OVER clause")),
        }
        Ok(format!("({sql})"))
    }

    fn arguments(
        &mut self,
        name: &str,
        kind: Kind,
        arguments: &FunctionArgumentList,
    ) -> Result<(usize, String), Refusal> {
        let FunctionArgumentList {
            duplicate_treatment,
            args,
            clauses,
        } = arguments;
        if !clauses.is_empty() {
            return Err(Refusal::not_allowed("A clause inside a function call"));
        }
        let distinct = match duplicate_treatment {
            None => "",
            Some(_) if kind != Kind::Aggregate => {
                return Err(Refusal::not_allowed(format!("DISTINCT in {name}")));
            }
            Some(DuplicateTreatment::All) => "ALL ",
            Some(DuplicateTreatment::Distinct) => "DISTINCT ",
        };
        let mut parts = Vec::with_capacity(args.len());
        for argument in args {
            let sql = match argument {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(expression)) => {
                    self.expression(expression)?
                }
                FunctionArg::Unnamed(FunctionArgExpr::Wildcard)
                    if name == "count" && args.len() == 1 && distinct.is_empty() =>
                {
                    "*".to_owned()
                }
                _ => return Err(Refusal::not_allowed("This function argument")),
            };
            parts.push(if kind == Kind::FloatScalar {
                as_float(&sql)
            } else {
                sql
            });
        }
        Ok((parts.len(), format!("{distinct}{}", parts.join(", "))))
    }

    fn window(&mut self, window: &WindowSpec) -> Result<String, Refusal> {
        let WindowSpec {
            window_name,
            partition_by,
            order_by,
            window_frame,
        } = window;
        if window_name.is_some() {
            return Err(Refusal::not_allowed("A named window"));
        }
        let mut parts = Vec::new();
        if !partition_by.is_empty() {
            parts.push(format!("PARTITION BY {}", self.list(partition_by)?));
        }
        if !order_by.is_empty() {
            parts.push(format!("ORDER BY {}", self.plain_ordering(order_by)?));
        }
        if let Some(frame) = window_frame {
            parts.push(self.frame(frame)?);
        }
        Ok(format!(" OVER ({})", parts.join(" ")))
    }

    fn frame(&mut self, frame: &WindowFrame) -> Result<String, Refusal> {
        let WindowFrame {
            units,
            start_bound,
            end_bound,
        } = frame;
        let units = match units {
            WindowFrameUnits::Rows => "ROWS",
            WindowFrameUnits::Range => "RANGE",
            WindowFrameUnits::Groups => "GROUPS",
        };
        let start = self.bound(start_bound)?;
        Ok(match end_bound {
            Some(end) => format!("{units} BETWEEN {start} AND {}", self.bound(end)?),
            None => format!("{units} {start}"),
        })
    }

    fn bound(&mut self, bound: &WindowFrameBound) -> Result<String, Refusal> {
        Ok(match bound {
            WindowFrameBound::CurrentRow => "CURRENT ROW".to_owned(),
            WindowFrameBound::Preceding(None) => "UNBOUNDED PRECEDING".to_owned(),
            WindowFrameBound::Following(None) => "UNBOUNDED FOLLOWING".to_owned(),
            WindowFrameBound::Preceding(Some(distance)) => {
                format!("{} PRECEDING", self.expression(distance)?)
            }
            WindowFrameBound::Following(Some(distance)) => {
                format!("{} FOLLOWING", self.expression(distance)?)
            }
        })
    }

    pub(super) fn default_name(&self, expression: &Expr) -> Result<String, Refusal> {
        Ok(strong_name(expression)?.unwrap_or_else(|| weak_name(expression).to_owned()))
    }
}

fn strong_name(expression: &Expr) -> Result<Option<String>, Refusal> {
    let fixed = match expression {
        Expr::Identifier(ident) => return identifier(ident).map(Some),
        Expr::CompoundIdentifier(parts) => return parts.last().map(identifier).transpose(),
        Expr::Function(function) => return Ok(object_name(&function.name)?.pop()),
        Expr::Nested(inner) => return strong_name(inner),
        Expr::Cast { expr, .. } => return strong_name(expr),
        Expr::Case {
            else_result: Some(otherwise),
            ..
        } => return strong_name(otherwise),
        Expr::Extract { .. } => "extract",
        Expr::Position { .. } => "position",
        Expr::Substring { .. } => "substring",
        Expr::Ceil { .. } => "ceil",
        Expr::Floor { .. } => "floor",
        Expr::AtTimeZone { .. } => "timezone",
        Expr::Exists { negated: false, .. } => "exists",
        Expr::Trim { trim_where, .. } => trim_name(trim_where.as_ref()),
        _ => return Ok(None),
    };
    Ok(Some(fixed.to_owned()))
}

fn weak_name(expression: &Expr) -> &'static str {
    match expression {
        Expr::Nested(inner) => weak_name(inner),
        Expr::Case { .. } => "case",
        Expr::Interval(_) => "interval",
        Expr::Cast { data_type, .. } | Expr::TypedString(TypedString { data_type, .. }) => {
            sql_type(data_type).map_or(UNNAMED, |found| found.name)
        }
        _ => UNNAMED,
    }
}

fn function_name(parts: Vec<String>) -> Result<String, Refusal> {
    let shown = parts.join(".");
    match <[String; 1]>::try_from(parts) {
        Ok([name]) => Ok(name),
        Err(parts) => match <[String; 2]>::try_from(parts) {
            Ok([schema, name]) if schema == "pg_catalog" => Ok(name),
            _ => Err(unknown_function(&shown)),
        },
    }
}

fn unknown_function(name: &str) -> Refusal {
    Refusal::NotAllowed(format!(
        "The function {name} is not available to insight queries"
    ))
}

fn trim_name(side: Option<&TrimWhereField>) -> &'static str {
    match side {
        None | Some(TrimWhereField::Both) => "btrim",
        Some(TrimWhereField::Leading) => "ltrim",
        Some(TrimWhereField::Trailing) => "rtrim",
    }
}

fn not(negated: bool) -> &'static str {
    if negated { "NOT " } else { "" }
}

fn bounded(sql: &str) -> String {
    format!("scarlett_insights.bounded_text({sql})")
}

fn as_float(sql: &str) -> String {
    format!("CAST({sql} AS pg_catalog.float8)")
}

fn comparison(operator: &BinaryOperator) -> Option<&'static str> {
    Some(match operator {
        BinaryOperator::Eq => "OPERATOR(pg_catalog.=)",
        BinaryOperator::NotEq => "OPERATOR(pg_catalog.<>)",
        BinaryOperator::Lt => "OPERATOR(pg_catalog.<)",
        BinaryOperator::LtEq => "OPERATOR(pg_catalog.<=)",
        BinaryOperator::Gt => "OPERATOR(pg_catalog.>)",
        BinaryOperator::GtEq => "OPERATOR(pg_catalog.>=)",
        _ => return None,
    })
}

fn symbol(operator: &BinaryOperator) -> Result<&'static str, Refusal> {
    if let Some(found) = comparison(operator) {
        return Ok(found);
    }
    Ok(match operator {
        BinaryOperator::Plus => "OPERATOR(pg_catalog.+)",
        BinaryOperator::Minus => "OPERATOR(pg_catalog.-)",
        BinaryOperator::Multiply => "OPERATOR(pg_catalog.*)",
        BinaryOperator::Divide => "OPERATOR(pg_catalog./)",
        BinaryOperator::Modulo => "OPERATOR(pg_catalog.%)",
        _ => return Err(Refusal::not_allowed(format!("The operator {operator}"))),
    })
}

fn literal(value: &Value) -> Result<String, Refusal> {
    match value {
        Value::Number(digits, false) => number(digits),
        Value::SingleQuotedString(text) | Value::EscapedStringLiteral(text) => quote_literal(text),
        Value::Boolean(true) => Ok("TRUE".to_owned()),
        Value::Boolean(false) => Ok("FALSE".to_owned()),
        Value::Null => Ok("NULL".to_owned()),
        _ => Err(Refusal::not_allowed("This kind of literal")),
    }
}

fn number(digits: &str) -> Result<String, Refusal> {
    let plain = digits
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.');
    if !plain || digits.len() > MAX_NUMBER_LENGTH || digits.parse::<f64>().is_err() {
        return Err(Refusal::not_allowed(
            "A number with an exponent or more than 40 digits",
        ));
    }
    Ok(digits.to_owned())
}

fn interval_literal(interval: &Interval) -> Result<String, Refusal> {
    let Interval {
        value,
        leading_field,
        leading_precision: None,
        last_field: None,
        fractional_seconds_precision: None,
    } = interval
    else {
        return Err(Refusal::not_allowed("This interval form"));
    };
    let Expr::Value(value) = value.as_ref() else {
        return Err(Refusal::not_allowed("An interval without a quoted value"));
    };
    let Value::SingleQuotedString(text) = &value.value else {
        return Err(Refusal::not_allowed("An interval without a quoted value"));
    };
    let text = quote_literal(text)?;
    Ok(match leading_field {
        Some(field) => format!("(INTERVAL {text} {})", interval_unit(field)?),
        None => format!("CAST({text} AS pg_catalog.interval)"),
    })
}
