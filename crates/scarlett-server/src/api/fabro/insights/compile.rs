use sqlparser::ast::{
    Cte, CteAsMaterialized, Distinct, Expr, GroupByExpr, Join, JoinConstraint, JoinOperator,
    LimitClause, Offset, OrderBy, OrderByExpr, OrderByKind, OrderByOptions, Query, Select,
    SelectFlavor, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, SetOperator, SetQuantifier,
    TableAlias, TableFactor, TableWithJoins, Value, WildcardAdditionalOptions, With,
};

use super::Scope;
use super::names::{identifier, object_name, quote_identifier, quote_literal};

const MAX_DEPTH: usize = 64;
const SCOPED_RELATIONS: &[(&str, &[&str])] = &[
    (
        "scarlett_api_saved_queries",
        &["id", "name", "sql", "created_at", "updated_at"],
    ),
    (
        "scarlett_api_query_history",
        &["id", "sql", "timestamp", "elapsed", "row_count"],
    ),
];
const RUNS: &str = "runs";
const RUN_COLUMNS: &[(&str, &str)] = &[
    ("id", "text"),
    ("workflow_name", "text"),
    ("status", "text"),
    ("repo", "text"),
    ("additions", "int8"),
    ("deletions", "int8"),
    ("duration_seconds", "numeric"),
    ("created_at", "timestamptz"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refusal {
    Unreadable(String),
    NotAllowed(String),
}

impl Refusal {
    pub(super) fn syntax(detail: impl std::fmt::Display) -> Self {
        Self::Unreadable(format!("Bad SQL or query error: {detail}"))
    }

    pub(super) fn single_select() -> Self {
        Self::Unreadable("Only one SELECT statement can be run".into())
    }

    pub(super) fn not_allowed(what: impl std::fmt::Display) -> Self {
        Self::NotAllowed(format!("{what} cannot be used in an insight query"))
    }
}

#[derive(Debug)]
pub(super) struct Compiled {
    pub sql: String,
    pub reads_runs: bool,
}

pub(super) fn compile(sql: &str, scope: &Scope) -> Result<Compiled, Refusal> {
    let query = super::parse::parse(sql)?;
    let mut compiler = Compiler {
        scope,
        relations: 0,
        reads_runs: false,
        depth: 0,
        levels: Vec::new(),
        ctes: Vec::new(),
    };
    let (sql, _) = compiler.query(&query)?;
    Ok(Compiled {
        sql,
        reads_runs: compiler.reads_runs,
    })
}

struct Relation {
    name: String,
    emitted: String,
    columns: Vec<String>,
}

struct NamedQuery {
    name: String,
    emitted: String,
    columns: Vec<String>,
}

type Columns = Vec<String>;

pub(super) struct Compiler<'a> {
    scope: &'a Scope,
    relations: usize,
    reads_runs: bool,
    depth: usize,
    levels: Vec<Vec<Relation>>,
    ctes: Vec<NamedQuery>,
}

impl Compiler<'_> {
    pub(super) fn nested<T>(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        if self.depth == MAX_DEPTH {
            return Err(Refusal::syntax("the query is nested too deeply"));
        }
        self.depth += 1;
        let result = work(self);
        self.depth -= 1;
        result
    }

    fn next_name(&mut self) -> String {
        self.relations += 1;
        quote_identifier(&format!("r{}", self.relations))
    }

    pub(super) fn has_column(&self, column: &str) -> bool {
        self.levels
            .iter()
            .flatten()
            .any(|relation| relation.columns.iter().any(|name| name == column))
    }

    pub(super) fn qualified_column(
        &self,
        relation: &str,
        column: &str,
    ) -> Result<String, Refusal> {
        let found = self.relation(relation)?;
        if !found.columns.iter().any(|name| name == column) {
            return Err(Refusal::syntax(format!(
                "{relation} has no column {column}"
            )));
        }
        Ok(format!("{}.{}", found.emitted, quote_identifier(column)))
    }

    fn relation(&self, name: &str) -> Result<&Relation, Refusal> {
        self.levels
            .iter()
            .rev()
            .find_map(|level| level.iter().find(|relation| relation.name == name))
            .ok_or_else(|| Refusal::syntax(format!("{name} is not in the FROM list")))
    }

    pub(super) fn query(&mut self, query: &Query) -> Result<(String, Columns), Refusal> {
        self.nested(|compiler| {
            let named = compiler.ctes.len();
            let result = compiler.query_body(query);
            compiler.ctes.truncate(named);
            result
        })
    }

    fn query_body(&mut self, query: &Query) -> Result<(String, Columns), Refusal> {
        let Query {
            with,
            body,
            order_by,
            limit_clause,
            fetch,
            locks,
            for_clause,
            settings,
            format_clause,
            pipe_operators,
        } = query;
        if fetch.is_some()
            || !locks.is_empty()
            || for_clause.is_some()
            || settings.is_some()
            || format_clause.is_some()
            || !pipe_operators.is_empty()
        {
            return Err(Refusal::not_allowed(
                "FETCH, row locks and other trailing clauses",
            ));
        }
        let mut sql = match with {
            Some(with) => self.with(with)?,
            None => String::new(),
        };
        let order = match order_by {
            Some(order) => order_expressions(order)?,
            None => &[],
        };
        let (body, columns) = match body.as_ref() {
            SetExpr::Select(select) => self.select(select, order)?,
            other => {
                let (mut body, columns) = self.set_expression(other)?;
                if !order.is_empty() {
                    self.levels.push(Vec::new());
                    let ordering = self.ordering(order, &columns, false);
                    self.levels.pop();
                    body.push_str(" ORDER BY ");
                    body.push_str(&ordering?);
                }
                (body, columns)
            }
        };
        sql.push_str(&body);
        if let Some(limit) = limit_clause {
            sql.push_str(&limits(limit)?);
        }
        Ok((sql, columns))
    }

    fn with(&mut self, with: &With) -> Result<String, Refusal> {
        let With {
            with_token: _,
            recursive,
            cte_tables,
        } = with;
        if *recursive {
            return Err(Refusal::not_allowed("WITH RECURSIVE"));
        }
        let mut parts = Vec::with_capacity(cte_tables.len());
        let first = self.ctes.len();
        for cte in cte_tables {
            let Cte {
                alias,
                query,
                from,
                materialized,
                closing_paren_token: _,
            } = cte;
            if from.is_some() {
                return Err(Refusal::not_allowed("This WITH form"));
            }
            let (name, renamed) = table_alias(alias)?;
            if self.ctes[first..].iter().any(|known| known.name == name) {
                return Err(Refusal::syntax(format!("{name} is defined twice")));
            }
            let (sql, columns) = self.query(query)?;
            let (columns, list) = rename(columns, &renamed)?;
            let emitted = self.next_name();
            let hint = match materialized {
                None => "",
                Some(CteAsMaterialized::Materialized) => "MATERIALIZED ",
                Some(CteAsMaterialized::NotMaterialized) => "NOT MATERIALIZED ",
            };
            parts.push(format!("{emitted}{list} AS {hint}({sql})"));
            self.ctes.push(NamedQuery {
                name,
                emitted,
                columns,
            });
        }
        Ok(format!("WITH {} ", parts.join(", ")))
    }

    fn set_expression(&mut self, body: &SetExpr) -> Result<(String, Columns), Refusal> {
        self.nested(|compiler| match body {
            SetExpr::Select(select) => compiler.select(select, &[]),
            SetExpr::Query(query) => {
                let (sql, columns) = compiler.query(query)?;
                Ok((format!("({sql})"), columns))
            }
            SetExpr::SetOperation {
                op,
                set_quantifier,
                left,
                right,
            } => {
                let operator = match op {
                    SetOperator::Union => "UNION",
                    SetOperator::Except => "EXCEPT",
                    SetOperator::Intersect => "INTERSECT",
                    SetOperator::Minus => return Err(Refusal::not_allowed("MINUS")),
                };
                let quantifier = match set_quantifier {
                    SetQuantifier::All => " ALL",
                    SetQuantifier::Distinct | SetQuantifier::None => "",
                    _ => return Err(Refusal::not_allowed("This set operation")),
                };
                let (left, columns) = compiler.set_expression(left)?;
                let (right, _) = compiler.set_expression(right)?;
                Ok((
                    format!("({left}) {operator}{quantifier} ({right})"),
                    columns,
                ))
            }
            SetExpr::Values(_)
            | SetExpr::Insert(_)
            | SetExpr::Update(_)
            | SetExpr::Delete(_)
            | SetExpr::Merge(_)
            | SetExpr::Table(_) => Err(Refusal::single_select()),
        })
    }

    fn select(
        &mut self,
        select: &Select,
        order: &[OrderByExpr],
    ) -> Result<(String, Columns), Refusal> {
        let Select {
            select_token: _,
            optimizer_hint,
            distinct,
            select_modifiers,
            top,
            top_before_distinct: _,
            projection,
            exclude,
            into,
            from,
            lateral_views,
            prewhere,
            selection,
            connect_by,
            group_by,
            cluster_by,
            distribute_by,
            sort_by,
            having,
            named_window,
            qualify,
            window_before_qualify: _,
            value_table_mode,
            flavor,
        } = select;
        if into.is_some() {
            return Err(Refusal::not_allowed("SELECT INTO"));
        }
        if optimizer_hint.is_some()
            || select_modifiers.is_some()
            || top.is_some()
            || exclude.is_some()
            || !lateral_views.is_empty()
            || prewhere.is_some()
            || !connect_by.is_empty()
            || !cluster_by.is_empty()
            || !distribute_by.is_empty()
            || !sort_by.is_empty()
            || !named_window.is_empty()
            || qualify.is_some()
            || value_table_mode.is_some()
            || *flavor != SelectFlavor::Standard
        {
            return Err(Refusal::not_allowed("This SELECT clause"));
        }
        let (tables, level) = self.from_list(from)?;
        self.levels.push(level);
        let (items, columns) = self.projection(projection)?;
        let mut sql = String::from("SELECT ");
        match distinct {
            None | Some(Distinct::All) => {}
            Some(Distinct::Distinct) => sql.push_str("DISTINCT "),
            Some(Distinct::On(expressions)) => {
                let keys = self.keys(expressions, &columns)?;
                sql.push_str(&format!("DISTINCT ON ({keys}) "));
            }
        }
        sql.push_str(&items);
        sql.push_str(&tables);
        if let Some(condition) = selection {
            sql.push_str(" WHERE ");
            sql.push_str(&self.expression(condition)?);
        }
        match group_by {
            GroupByExpr::Expressions(expressions, modifiers) if modifiers.is_empty() => {
                if !expressions.is_empty() {
                    sql.push_str(" GROUP BY ");
                    sql.push_str(&self.keys(expressions, &columns)?);
                }
            }
            _ => return Err(Refusal::not_allowed("GROUP BY ALL and grouping modifiers")),
        }
        if let Some(condition) = having {
            sql.push_str(" HAVING ");
            sql.push_str(&self.expression(condition)?);
        }
        if !order.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&self.ordering(order, &columns, true)?);
        }
        self.levels.pop();
        Ok((sql, columns))
    }

    fn projection(&mut self, items: &[SelectItem]) -> Result<(String, Columns), Refusal> {
        if items.is_empty() {
            return Err(Refusal::syntax("the SELECT list is empty"));
        }
        let mut parts = Vec::with_capacity(items.len());
        let mut columns = Vec::with_capacity(items.len());
        for item in items {
            match item {
                SelectItem::UnnamedExpr(expression) => {
                    let name = self.default_name(expression)?;
                    let sql = self.expression(expression)?;
                    parts.push(format!("{sql} AS {}", quote_identifier(&name)));
                    columns.push(name);
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    let name = identifier(alias)?;
                    let sql = self.expression(expr)?;
                    parts.push(format!("{sql} AS {}", quote_identifier(&name)));
                    columns.push(name);
                }
                SelectItem::Wildcard(options) => {
                    plain_wildcard(options)?;
                    let level = self.levels.last().map_or(&[][..], Vec::as_slice);
                    if level.is_empty() {
                        return Err(Refusal::syntax("SELECT * needs a FROM list"));
                    }
                    columns.extend(level.iter().flat_map(|found| found.columns.iter().cloned()));
                    parts.push("*".into());
                }
                SelectItem::QualifiedWildcard(kind, options) => {
                    plain_wildcard(options)?;
                    let SelectItemQualifiedWildcardKind::ObjectName(name) = kind else {
                        return Err(Refusal::not_allowed("Expanding an expression"));
                    };
                    let [name]: [String; 1] = object_name(name)?
                        .try_into()
                        .map_err(|_| Refusal::not_allowed("A schema-qualified column"))?;
                    let found = self.relation(&name)?;
                    parts.push(format!("{}.*", found.emitted));
                    columns.extend(found.columns.iter().cloned());
                }
            }
        }
        Ok((parts.join(", "), columns))
    }

    fn keys(&mut self, expressions: &[Expr], outputs: &[String]) -> Result<String, Refusal> {
        let mut parts = Vec::with_capacity(expressions.len());
        for expression in expressions {
            parts.push(self.key(expression, outputs, true)?);
        }
        Ok(parts.join(", "))
    }

    fn key(
        &mut self,
        expression: &Expr,
        outputs: &[String],
        computed: bool,
    ) -> Result<String, Refusal> {
        if let Expr::Identifier(ident) = expression {
            let name = identifier(ident)?;
            if outputs.contains(&name) {
                return Ok(quote_identifier(&name));
            }
        }
        if !computed && !is_position(expression) {
            return Err(Refusal::syntax(
                "a combined query can only be ordered by an output column",
            ));
        }
        self.expression(expression)
    }

    fn ordering(
        &mut self,
        order: &[OrderByExpr],
        outputs: &[String],
        computed: bool,
    ) -> Result<String, Refusal> {
        let mut parts = Vec::with_capacity(order.len());
        for item in order {
            let OrderByExpr {
                expr,
                options,
                with_fill,
            } = item;
            if with_fill.is_some() {
                return Err(Refusal::not_allowed("WITH FILL"));
            }
            let mut part = self.key(expr, outputs, computed)?;
            part.push_str(order_options(options));
            parts.push(part);
        }
        Ok(parts.join(", "))
    }

    pub(super) fn plain_ordering(&mut self, order: &[OrderByExpr]) -> Result<String, Refusal> {
        self.ordering(order, &[], true)
    }

    fn from_list(
        &mut self,
        from: &[TableWithJoins],
    ) -> Result<(String, Vec<Relation>), Refusal> {
        let mut parts = Vec::with_capacity(from.len());
        let mut level = Vec::new();
        for item in from {
            let (sql, relations) = self.joined(item)?;
            parts.push(sql);
            merge(&mut level, relations)?;
        }
        if parts.is_empty() {
            return Ok((String::new(), level));
        }
        Ok((format!(" FROM {}", parts.join(", ")), level))
    }

    fn joined(&mut self, item: &TableWithJoins) -> Result<(String, Vec<Relation>), Refusal> {
        self.nested(|compiler| {
            let TableWithJoins { relation, joins } = item;
            let (mut sql, mut level) = compiler.table(relation)?;
            for join in joins {
                let Join {
                    relation,
                    global,
                    join_operator,
                } = join;
                if *global {
                    return Err(Refusal::not_allowed("GLOBAL JOIN"));
                }
                let (right, relations) = compiler.table(relation)?;
                merge(&mut level, relations)?;
                let (kind, constraint) = join_kind(join_operator)?;
                match constraint {
                    JoinConstraint::On(condition) => {
                        compiler.levels.push(level);
                        let condition = compiler.expression(condition)?;
                        level = compiler.levels.pop().unwrap_or_default();
                        sql = format!("({sql} {kind} {right} ON {condition})");
                    }
                    JoinConstraint::Using(names) => {
                        let mut shared = Vec::with_capacity(names.len());
                        for name in names {
                            let [name]: [String; 1] = object_name(name)?
                                .try_into()
                                .map_err(|_| Refusal::syntax("USING needs a column name"))?;
                            shared.push(quote_identifier(&name));
                        }
                        sql = format!("({sql} {kind} {right} USING ({}))", shared.join(", "));
                    }
                    JoinConstraint::Natural => {
                        sql = format!("({sql} NATURAL {kind} {right})");
                    }
                    JoinConstraint::None if kind == "CROSS JOIN" => {
                        sql = format!("({sql} {kind} {right})");
                    }
                    JoinConstraint::None => {
                        return Err(Refusal::syntax("a join needs ON or USING"));
                    }
                }
            }
            Ok((sql, level))
        })
    }

    fn table(&mut self, table: &TableFactor) -> Result<(String, Vec<Relation>), Refusal> {
        match table {
            TableFactor::Table {
                name,
                alias,
                args,
                with_hints,
                version,
                with_ordinality,
                partitions,
                json_path,
                sample,
                index_hints,
            } => {
                if args.is_some() {
                    return Err(Refusal::not_allowed("A function in the FROM list"));
                }
                if !with_hints.is_empty()
                    || version.is_some()
                    || *with_ordinality
                    || !partitions.is_empty()
                    || json_path.is_some()
                    || sample.is_some()
                    || !index_hints.is_empty()
                {
                    return Err(Refusal::not_allowed("This table option"));
                }
                let (sql, name, columns) = self.named_table(object_name(name)?)?;
                self.aliased(sql, Some(name), columns, alias.as_ref())
            }
            TableFactor::Derived {
                lateral,
                subquery,
                alias,
                sample,
            } => {
                if *lateral || sample.is_some() {
                    return Err(Refusal::not_allowed("LATERAL and TABLESAMPLE"));
                }
                let (sql, columns) = self.query(subquery)?;
                self.aliased(format!("({sql})"), None, columns, alias.as_ref())
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias: None,
            } => self.joined(table_with_joins),
            _ => Err(Refusal::not_allowed("This FROM item")),
        }
    }

    fn aliased(
        &mut self,
        sql: String,
        name: Option<String>,
        columns: Columns,
        alias: Option<&TableAlias>,
    ) -> Result<(String, Vec<Relation>), Refusal> {
        let (name, renamed) = match (alias, name) {
            (Some(alias), _) => table_alias(alias)?,
            (None, Some(name)) => (name, Vec::new()),
            (None, None) => (String::new(), Vec::new()),
        };
        let (columns, list) = rename(columns, &renamed)?;
        let emitted = self.next_name();
        Ok((
            format!("{sql} AS {emitted}{list}"),
            vec![Relation {
                name,
                emitted,
                columns,
            }],
        ))
    }

    fn named_table(&mut self, parts: Vec<String>) -> Result<(String, String, Columns), Refusal> {
        let shown = parts.join(".");
        let (public, name) = match <[String; 1]>::try_from(parts) {
            Ok([name]) => (false, name),
            Err(parts) => match <[String; 2]>::try_from(parts) {
                Ok([schema, name]) if schema == "public" => (true, name),
                _ => return Err(unknown_relation(&shown)),
            },
        };
        if !public && let Some(known) = self.ctes.iter().rev().find(|known| known.name == name) {
            return Ok((known.emitted.clone(), name, known.columns.clone()));
        }
        if name == RUNS {
            self.reads_runs = true;
            let definition = RUN_COLUMNS
                .iter()
                .map(|(column, kind)| format!("{} pg_catalog.{kind}", quote_identifier(column)))
                .collect::<Vec<_>>()
                .join(", ");
            let columns = RUN_COLUMNS
                .iter()
                .map(|(column, _)| (*column).to_owned())
                .collect();
            return Ok((
                format!(
                    "(SELECT * FROM pg_catalog.jsonb_to_recordset($1::pg_catalog.jsonb) AS runs({definition}))"
                ),
                name,
                columns,
            ));
        }
        let Some((table, columns)) = SCOPED_RELATIONS.iter().find(|(table, _)| *table == name)
        else {
            return Err(unknown_relation(&shown));
        };
        let list = columns
            .iter()
            .map(|column| quote_identifier(column))
            .collect::<Vec<_>>()
            .join(", ");
        let org = quote_literal(&self.scope.org_id)?;
        let project = quote_literal(&self.scope.project_id.to_string())?;
        Ok((
            format!(
                "(SELECT {list} FROM public.{table} WHERE org = {org} AND project = {project} OFFSET 0)"
            ),
            name,
            columns.iter().map(|column| (*column).to_owned()).collect(),
        ))
    }
}

fn unknown_relation(name: &str) -> Refusal {
    Refusal::NotAllowed(format!("The relation {name} is not available to insight queries"))
}

fn merge(level: &mut Vec<Relation>, added: Vec<Relation>) -> Result<(), Refusal> {
    for relation in added {
        if !relation.name.is_empty() && level.iter().any(|known| known.name == relation.name) {
            return Err(Refusal::syntax(format!(
                "{} is named twice in the FROM list",
                relation.name
            )));
        }
        level.push(relation);
    }
    Ok(())
}

fn table_alias(alias: &TableAlias) -> Result<(String, Vec<String>), Refusal> {
    let TableAlias {
        explicit: _,
        name,
        columns,
    } = alias;
    let mut renamed = Vec::with_capacity(columns.len());
    for column in columns {
        if column.data_type.is_some() {
            return Err(Refusal::not_allowed("A typed column alias"));
        }
        renamed.push(identifier(&column.name)?);
    }
    Ok((identifier(name)?, renamed))
}

fn rename(mut columns: Columns, renamed: &[String]) -> Result<(Columns, String), Refusal> {
    if renamed.is_empty() {
        return Ok((columns, String::new()));
    }
    if renamed.len() > columns.len() {
        return Err(Refusal::syntax("an alias names more columns than exist"));
    }
    for (column, name) in columns.iter_mut().zip(renamed) {
        column.clone_from(name);
    }
    let list = renamed
        .iter()
        .map(|name| quote_identifier(name))
        .collect::<Vec<_>>()
        .join(", ");
    Ok((columns, format!("({list})")))
}

fn join_kind(operator: &JoinOperator) -> Result<(&'static str, &JoinConstraint), Refusal> {
    Ok(match operator {
        JoinOperator::Join(constraint) | JoinOperator::Inner(constraint) => {
            ("INNER JOIN", constraint)
        }
        JoinOperator::Left(constraint) | JoinOperator::LeftOuter(constraint) => {
            ("LEFT JOIN", constraint)
        }
        JoinOperator::Right(constraint) | JoinOperator::RightOuter(constraint) => {
            ("RIGHT JOIN", constraint)
        }
        JoinOperator::FullOuter(constraint) => ("FULL JOIN", constraint),
        JoinOperator::CrossJoin(constraint @ JoinConstraint::None) => ("CROSS JOIN", constraint),
        _ => return Err(Refusal::not_allowed("This join")),
    })
}

fn plain_wildcard(options: &WildcardAdditionalOptions) -> Result<(), Refusal> {
    let WildcardAdditionalOptions {
        wildcard_token: _,
        opt_ilike,
        opt_exclude,
        opt_except,
        opt_replace,
        opt_rename,
    } = options;
    if opt_ilike.is_some()
        || opt_exclude.is_some()
        || opt_except.is_some()
        || opt_replace.is_some()
        || opt_rename.is_some()
    {
        return Err(Refusal::not_allowed("This * option"));
    }
    Ok(())
}

fn order_expressions(order: &OrderBy) -> Result<&[OrderByExpr], Refusal> {
    let OrderBy { kind, interpolate } = order;
    match (kind, interpolate) {
        (OrderByKind::Expressions(expressions), None) => Ok(expressions),
        _ => Err(Refusal::not_allowed("ORDER BY ALL")),
    }
}

fn order_options(options: &OrderByOptions) -> &'static str {
    let OrderByOptions { asc, nulls_first } = options;
    match (asc, nulls_first) {
        (None | Some(true), None) => "",
        (None | Some(true), Some(true)) => " ASC NULLS FIRST",
        (None | Some(true), Some(false)) => " ASC NULLS LAST",
        (Some(false), None) => " DESC",
        (Some(false), Some(true)) => " DESC NULLS FIRST",
        (Some(false), Some(false)) => " DESC NULLS LAST",
    }
}

fn limits(clause: &LimitClause) -> Result<String, Refusal> {
    let LimitClause::LimitOffset {
        limit,
        offset,
        limit_by,
    } = clause
    else {
        return Err(Refusal::not_allowed("LIMIT with a comma"));
    };
    if !limit_by.is_empty() {
        return Err(Refusal::not_allowed("LIMIT BY"));
    }
    let mut sql = String::new();
    if let Some(limit) = limit {
        sql.push_str(" LIMIT ");
        sql.push_str(row_count(limit)?);
    }
    if let Some(Offset { value, rows: _ }) = offset {
        sql.push_str(" OFFSET ");
        sql.push_str(row_count(value)?);
    }
    Ok(sql)
}

fn row_count(expression: &Expr) -> Result<&str, Refusal> {
    whole_number(expression)
        .filter(|digits| digits.len() <= 18)
        .ok_or_else(|| Refusal::not_allowed("LIMIT or OFFSET other than a whole number"))
}

fn whole_number(expression: &Expr) -> Option<&str> {
    let Expr::Value(value) = expression else {
        return None;
    };
    match &value.value {
        Value::Number(digits, false)
            if !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit()) =>
        {
            Some(digits)
        }
        _ => None,
    }
}

fn is_position(expression: &Expr) -> bool {
    whole_number(expression).is_some()
}
