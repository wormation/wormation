use serde_json::{Map, Value};

use crate::functions::{self, MAX_BYTES, compare, finite, number, value_size};
use crate::parser::{self, Expr, Op};
use crate::{ExprError, NodeReferences, Scope};

const WORK_LIMIT: usize = 8 * MAX_BYTES;
const STEP_LIMIT: usize = 1024;
const NODE_ACCESSORS: &str =
    "use `.item`, `.all()`, `.first()`, `.last()` or `.linked()` to read a node's output";
static NULL: Value = Value::Null;

fn invalid(message: impl Into<String>) -> ExprError {
    ExprError::Evaluation(message.into())
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

fn key<'a>(value: &'a Value, key: &Value) -> &'a Value {
    match (value, key) {
        (Value::Array(items), Value::Number(index)) => {
            index.as_u64().and_then(|i| items.get(i as usize))
        }
        (Value::Array(items), Value::String(index)) => {
            index.parse::<usize>().ok().and_then(|i| items.get(i))
        }
        (Value::Object(values), Value::String(key)) => values.get(key),
        (Value::Object(values), Value::Number(key)) => values.get(&key.to_string()),
        _ => None,
    }
    .unwrap_or(&NULL)
}

fn node_ref<'a>(expr: &'a Expr<'_>) -> Result<Option<&'a str>, ExprError> {
    if let Expr::Call("$", None, values) = expr {
        if let [Expr::Literal(Value::String(id))] = &values[..]
            && !id.is_empty()
        {
            return Ok(Some(id.as_str()));
        }
        return Err(invalid("a node reference needs a literal node ID"));
    }
    Ok(None)
}

fn end_item(items: &[Value], last: bool) -> &Value {
    (if last { items.last() } else { items.first() }).unwrap_or(&NULL)
}

fn kv_key<'a>(expr: &'a Expr<'_>) -> Result<&'a str, ExprError> {
    if let Expr::Call("kv", None, args) = expr
        && let [Expr::Literal(Value::String(key))] = args.as_slice()
    {
        return Ok(key);
    }
    Err(invalid(
        "kv() needs one literal string key. For computed keys use KV Store → Get.",
    ))
}

pub fn collect_refs(expression: &str, nodes: &mut NodeReferences) -> Result<(), ExprError> {
    fn visit(expr: &Expr<'_>, nodes: &mut NodeReferences) -> Result<(), ExprError> {
        if matches!(expr, Expr::Call("kv", _, _)) {
            nodes.kv.insert(kv_key(expr)?.into());
            if nodes.kv.len() > 32 {
                return Err(ExprError::Limit("at most 32 distinct KV keys per node"));
            }
            return Ok(());
        }
        if let Expr::Call("linked", Some(receiver), args) = expr
            && args.is_empty()
            && let Some(id) = node_ref(receiver)?
        {
            nodes.linked.insert(id.into());
            return Ok(());
        }
        if let Some(id) = node_ref(expr)? {
            nodes.positional.insert(id.into());
        }
        match expr {
            Expr::Literal(_) | Expr::Variable(_) => {}
            Expr::Array(values) => {
                for value in values {
                    visit(value, nodes)?;
                }
            }
            Expr::Object(entries) => {
                for (_, value) in entries {
                    visit(value, nodes)?;
                }
            }
            Expr::Unary(_, inner) => visit(inner, nodes)?,
            Expr::Binary(_, left, right) | Expr::Member(left, right) => {
                visit(left, nodes)?;
                visit(right, nodes)?;
            }
            Expr::If(condition, yes, no) => {
                visit(condition, nodes)?;
                visit(yes, nodes)?;
                visit(no, nodes)?;
            }
            Expr::Call(_, receiver, args) => {
                if let Some(receiver) = receiver {
                    visit(receiver, nodes)?;
                }
                for arg in args {
                    visit(arg, nodes)?;
                }
            }
        }
        Ok(())
    }
    if expression.contains('$') || expression.contains("kv") {
        visit(&parser::parse(expression)?, nodes)?;
    }
    Ok(())
}

pub fn evaluate(
    source: &str,
    scope: &Scope<'_>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value, ExprError> {
    CompiledExpression::parse(source)?.evaluate_at(scope, now)
}

pub(super) fn preview(
    source: &str,
    scope: &Scope<'_>,
    now: chrono::DateTime<chrono::Utc>,
    warning: &mut Option<String>,
) -> Result<Value, ExprError> {
    let mut work = Work {
        check_formats: true,
        ..Default::default()
    };
    let result = Eval {
        now,
        scope,
        work: &mut work,
        current: None,
        element: None,
    }
    .evaluate(&parser::parse(source)?);
    if warning.is_none() {
        *warning = work.warning;
    }
    result
}

/// A single bounded expression reused across a batch, with fresh work limits per item.
pub struct CompiledExpression<'a>(Expr<'a>);

impl<'a> CompiledExpression<'a> {
    pub fn parse(source: &'a str) -> Result<Self, ExprError> {
        parser::parse(source).map(Self)
    }

    pub fn evaluate(&self, scope: &Scope<'_>) -> Result<Value, ExprError> {
        self.evaluate_at(scope, chrono::Utc::now())
    }

    /// Evaluate typed transformations with one clock and work budget.
    /// Errors carry the one-based index of the failing expression.
    pub fn chain(
        steps: &[Self],
        scope: &Scope<'_>,
        mut value: Value,
    ) -> Result<Value, (usize, ExprError)> {
        let now = chrono::Utc::now();
        let mut work = Work::default();
        for (index, step) in steps.iter().enumerate() {
            value = Eval {
                now,
                scope,
                work: &mut work,
                current: Some(&value),
                element: None,
            }
            .evaluate(&step.0)
            .map_err(|error| (index + 1, error))?;
        }
        Ok(value)
    }

    pub(crate) fn evaluate_at(
        &self,
        scope: &Scope<'_>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Value, ExprError> {
        Eval {
            now,
            scope,
            work: &mut Work::default(),
            current: None,
            element: None,
        }
        .evaluate(&self.0)
    }
}

#[derive(Default)]
struct Work {
    steps: usize,
    bytes: usize,
    check_formats: bool,
    warning: Option<String>,
}

#[test]
fn chain_scopes_and_cumulative_budget() {
    let scope = Scope::bare("", &Value::Null);
    let parse = |s| CompiledExpression::parse(s).unwrap();
    let outer = parse("$value.name");
    assert!(outer.evaluate(&scope).is_err());
    let steps = [parse(
        "join(mapBy($value.names, $value + $index), ',') + $value.name",
    )];
    let input = serde_json::json!({"names":["a","b"],"name":"!"});
    assert_eq!(
        CompiledExpression::chain(&steps, &scope, input).unwrap(),
        "a0,b1!"
    );
    assert!(CompiledExpression::chain(&[parse("$index")], &scope, Value::Null).is_err());
    let identity = "mapBy($value, $value)";
    let values = Value::Array(vec![Value::Null; 300]);
    assert!(CompiledExpression::chain(&[parse(identity)], &scope, values.clone()).is_ok());
    assert!(matches!(
        CompiledExpression::chain(&[parse(identity), parse(identity)], &scope, values),
        Err((2, ExprError::Limit(_)))
    ));
}

impl Work {
    fn step(&mut self) -> Result<(), ExprError> {
        self.steps += 1;
        if self.steps > STEP_LIMIT {
            return Err(ExprError::Limit("evaluation steps"));
        }
        Ok(())
    }

    fn charge(&mut self, value: &Value) -> Result<(), ExprError> {
        self.bytes += value_size(value)?;
        if self.bytes > WORK_LIMIT {
            return Err(ExprError::Limit("evaluation size"));
        }
        Ok(())
    }
}

struct Eval<'a, 's, 'w> {
    now: chrono::DateTime<chrono::Utc>,
    scope: &'a Scope<'s>,
    work: &'w mut Work,
    current: Option<&'a Value>,
    element: Option<(&'a Value, usize)>,
}

fn missing_element(name: &str) -> ExprError {
    invalid(format!(
        "`{name}` is only available in a collection expression"
    ))
}

impl<'a> Eval<'a, '_, '_> {
    fn bound_value(&self) -> Result<&'a Value, ExprError> {
        self.element
            .map(|(v, _)| v)
            .or(self.current)
            .ok_or_else(|| missing_element("$value"))
    }
    fn copy(&mut self, value: &Value) -> Result<Value, ExprError> {
        self.work.charge(value)?;
        Ok(value.clone())
    }

    fn copy_items(&mut self, items: &[Value]) -> Result<Value, ExprError> {
        if items.len() > functions::MAX_ITEMS {
            return Err(ExprError::Limit("collection size"));
        }
        let mut copied = Vec::with_capacity(items.len());
        let mut total = 0;
        for item in items {
            total += value_size(item)?;
            if total > MAX_BYTES {
                return Err(ExprError::Limit("collection size"));
            }
            copied.push(self.copy(item)?);
        }
        Ok(Value::Array(copied))
    }

    fn evaluate(&mut self, expression: &Expr<'_>) -> Result<Value, ExprError> {
        self.work.step()?;
        let result = match expression {
            Expr::Literal(value) => return self.copy(value),
            Expr::Variable("$json") => return self.copy(self.scope.json),
            Expr::Variable("$vars") => return self.copy(self.scope.variables),
            Expr::Variable("$input") => return self.copy_items(self.scope.input),
            Expr::Variable("$now") => functions::clock_text(self.now, self.scope.timezone),
            Expr::Variable("$itemIndex") => self.scope.item_index.into(),
            Expr::Variable("$value") => {
                return self.copy(self.bound_value()?);
            }
            Expr::Variable("$index") => self
                .element
                .ok_or_else(|| missing_element("$index"))?
                .1
                .into(),
            Expr::Variable(name) => return Err(ExprError::UnknownRoot((*name).into())),
            Expr::Array(values) => Value::Array(
                values
                    .iter()
                    .map(|value| self.evaluate(value))
                    .collect::<Result<_, _>>()?,
            ),
            Expr::Object(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), self.evaluate(value)?)))
                    .collect::<Result<Map<_, _>, ExprError>>()?,
            ),
            Expr::Member(receiver, property) => return self.member(receiver, property),
            Expr::Unary(op, inner) => {
                let inner = self.evaluate(inner)?;
                match op {
                    Op::Not => (!truthy(&inner)).into(),
                    Op::Subtract => finite(-number(&inner)?)?,
                    Op::Add => finite(number(&inner)?)?,
                    _ => return Err(invalid("invalid unary operator")),
                }
            }
            Expr::Binary(op, left, right) => return self.binary(*op, left, right),
            Expr::If(condition, yes, no) => {
                let condition = self.evaluate(condition)?;
                return self.evaluate(if truthy(&condition) { yes } else { no });
            }
            Expr::Call("kv", _, _) => {
                let key = kv_key(expression)?;
                let value = self
                    .scope
                    .kv
                    .and_then(|m| m.get(key))
                    .ok_or_else(|| invalid("kv() unavailable in this context"))?;
                return self.copy(value);
            }
            Expr::Call(name, receiver, args) => {
                if matches!(*name, "mapBy" | "filterBy" | "findBy") {
                    let (array, body) = match (receiver.as_deref(), args.as_slice()) {
                        (Some(array), [body]) | (None, [array, body]) => (array, body),
                        _ => {
                            return Err(invalid(format!("wrong number of arguments for `{name}`")));
                        }
                    };
                    return self.collection(name, array, body);
                }
                let end = match (*name, args.is_empty()) {
                    ("first", true) => Some(false),
                    ("last", true) => Some(true),
                    _ => None,
                };
                if let Some(receiver) = receiver {
                    if let Some(id) = node_ref(receiver)? {
                        if let Some(last) = end {
                            return self.copy(end_item(self.scope.node_items(id)?, last));
                        }
                        return match (*name, args.is_empty()) {
                            ("all", true) => self.copy_items(self.scope.node_items(id)?),
                            ("linked", true) => self.copy(self.scope.linked_item(id)?),
                            _ => Err(invalid(NODE_ACCESSORS)),
                        };
                    }
                    if let Some(last) = end
                        && matches!(receiver.as_ref(), Expr::Variable("$input"))
                    {
                        return self.copy(end_item(self.scope.input, last));
                    }
                }
                let mut values = Vec::with_capacity(args.len() + usize::from(receiver.is_some()));
                if let Some(receiver) = receiver {
                    values.push(self.evaluate(receiver)?);
                }
                values.extend(
                    args.iter()
                        .map(|arg| self.evaluate(arg))
                        .collect::<Result<Vec<_>, _>>()?,
                );
                if self.work.check_formats
                    && self.work.warning.is_none()
                    && matches!(*name, "formatDate" | "parseDate")
                    && let Some(Value::String(pattern)) = values.get(1)
                {
                    self.work.warning = crate::date_formats::checked_pattern(
                        pattern,
                        *name == "parseDate",
                        values
                            .get(2)
                            .and_then(Value::as_str)
                            .or(Some(self.scope.timezone.name())),
                    );
                }
                functions::call_in_zone(name, &values, self.now, self.scope.timezone)?
            }
        };
        self.work.charge(&result)?;
        Ok(result)
    }

    fn collection(
        &mut self,
        name: &str,
        array: &Expr<'_>,
        body: &Expr<'_>,
    ) -> Result<Value, ExprError> {
        let Value::Array(items) = self.evaluate(array)? else {
            return Err(invalid(format!("`{name}` expects an array")));
        };
        let mut output = Vec::new();
        let mut bytes = 2;
        for (index, item) in items.into_iter().enumerate() {
            self.work.step()?;
            let result = Eval {
                now: self.now,
                scope: self.scope,
                work: self.work,
                current: self.current,
                element: Some((&item, index)),
            }
            .evaluate(body)?;
            let value = if name == "mapBy" {
                result
            } else {
                match result.as_bool() {
                    Some(false) => continue,
                    Some(true) if name == "findBy" => return Ok(item),
                    Some(true) => item,
                    None => {
                        return Err(invalid(format!("`{name}` predicate must return a boolean")));
                    }
                }
            };
            bytes += value_size(&value)? + 1;
            if bytes > MAX_BYTES {
                return Err(ExprError::Limit("collection size"));
            }
            output.push(value);
        }
        let output = if name == "findBy" {
            Value::Null
        } else {
            Value::Array(output)
        };
        self.work.charge(&output)?;
        Ok(output)
    }

    fn member(&mut self, receiver: &Expr<'_>, property: &Expr<'_>) -> Result<Value, ExprError> {
        let property = self.evaluate(property)?;
        if let Some(id) = node_ref(receiver)? {
            if property.as_str() != Some("item") {
                return Err(invalid(NODE_ACCESSORS));
            }
            return self.copy(self.scope.node_item(id)?);
        }
        let accessor = property.as_str();
        let value = match receiver {
            Expr::Variable("$json") => key(self.scope.json, &property),
            Expr::Variable("$vars") => key(self.scope.variables, &property),
            Expr::Variable("$value") => key(self.bound_value()?, &property),
            Expr::Variable("$input") if accessor == Some("length") => {
                return Ok(self.scope.input.len().into());
            }
            Expr::Variable("$input") if property.is_number() => property
                .as_u64()
                .and_then(|index| self.scope.input.get(index as usize))
                .unwrap_or(&NULL),
            Expr::Variable("$run") => match accessor {
                Some("input") => self.scope.run_input,
                Some("id") => return Ok(self.scope.run_id.into()),
                _ => return Err(invalid("use `$run.id` or `$run.input`")),
            },
            _ => {
                let receiver = self.evaluate(receiver)?;
                if accessor == Some("length") {
                    match &receiver {
                        Value::String(text) => return Ok(text.chars().count().into()),
                        Value::Array(items) => return Ok(items.len().into()),
                        _ => {}
                    }
                }
                return self.copy(key(&receiver, &property));
            }
        };
        self.copy(value)
    }

    fn binary(&mut self, op: Op, left: &Expr<'_>, right: &Expr<'_>) -> Result<Value, ExprError> {
        let left = self.evaluate(left)?;
        match op {
            Op::Or if truthy(&left) => return Ok(left),
            Op::And if !truthy(&left) => return Ok(left),
            Op::Coalesce if !left.is_null() => return Ok(left),
            Op::And | Op::Or | Op::Coalesce => return self.evaluate(right),
            _ => {}
        }
        let right = self.evaluate(right)?;
        let result = match op {
            Op::Add if left.is_string() || right.is_string() => {
                format!("{}{}", crate::to_text(&left), crate::to_text(&right)).into()
            }
            Op::Add => finite(number(&left)? + number(&right)?)?,
            Op::Subtract => finite(number(&left)? - number(&right)?)?,
            Op::Multiply => finite(number(&left)? * number(&right)?)?,
            Op::Divide => finite(number(&left)? / number(&right)?)?,
            Op::Modulo => finite(number(&left)? % number(&right)?)?,
            Op::Equal | Op::NotEqual => {
                let equal = match (&left, &right) {
                    (Value::Number(_), Value::Number(_)) => compare(&left, &right).is_eq(),
                    _ => left == right,
                };
                (equal == (op == Op::Equal)).into()
            }
            Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => {
                if !(left.is_number() && right.is_number() || left.is_string() && right.is_string())
                {
                    return Err(invalid("comparisons require two numbers or two strings"));
                }
                let order = compare(&left, &right);
                match op {
                    Op::Less => order.is_lt(),
                    Op::LessEqual => order.is_le(),
                    Op::Greater => order.is_gt(),
                    Op::GreaterEqual => order.is_ge(),
                    _ => unreachable!(),
                }
                .into()
            }
            _ => return Err(invalid("invalid binary operator")),
        };
        self.work.charge(&result)?;
        Ok(result)
    }
}
