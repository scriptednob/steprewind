use anyhow::{Context, Result, bail};
use serde_json::{Map, Number, Value};

const STATUS_FUNCTIONS: [&str; 4] = ["success", "failure", "always", "cancelled"];

pub struct Scope {
    pub contexts: Map<String, Value>,
    pub has_failed: bool,
}

impl Scope {
    pub fn evaluate(&self, source: &str) -> Result<Value> {
        parse(source)
            .and_then(|node| self.resolve(&node))
            .with_context(|| format!("cannot work out ${{{{ {} }}}}", source.trim()))
    }

    pub fn interpolate(&self, text: &str) -> Result<Value> {
        let parts = split_expressions(text)?;
        if let [Part::Expression(source)] = parts[..] {
            return self.evaluate(source);
        }
        let mut result = String::new();
        for part in parts {
            match part {
                Part::Text(text) => result.push_str(text),
                Part::Expression(source) => result.push_str(&to_text(&self.evaluate(source)?)),
            }
        }
        Ok(Value::String(result))
    }

    pub fn expand(&self, text: &str) -> Result<String> {
        Ok(to_text(&self.interpolate(text)?))
    }

    pub fn expand_value(&self, value: &Value) -> Result<Value> {
        Ok(match value {
            Value::String(text) => self.interpolate(text)?,
            Value::Array(items) => items
                .iter()
                .map(|item| self.expand_value(item))
                .collect::<Result<_>>()?,
            Value::Object(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.expand_value(value)?)))
                    .collect::<Result<_>>()?,
            ),
            other => other.clone(),
        })
    }

    pub fn is_met(&self, condition: Option<&Value>, default: &str) -> Result<bool> {
        let text = match condition {
            None | Some(Value::Null) => return Ok(is_true(&self.evaluate(default)?)),
            Some(Value::String(text)) => text.trim(),
            Some(value) => return Ok(is_true(value) && is_true(&self.evaluate(default)?)),
        };
        let parts = split_expressions(text)?;
        let source = match parts[..] {
            [Part::Expression(source)] => source,
            _ if parts.iter().any(|part| matches!(part, Part::Expression(_))) => {
                return Ok(is_true(&self.interpolate(text)?) && is_true(&self.evaluate(default)?));
            }
            _ => text,
        };
        let checks_status = parse(source).is_ok_and(|node| uses_status(&node));
        if !checks_status && !is_true(&self.evaluate(default)?) {
            return Ok(false);
        }
        Ok(is_true(&self.evaluate(source)?))
    }

    fn resolve(&self, node: &Node) -> Result<Value> {
        Ok(match node {
            Node::Literal(value) => value.clone(),
            Node::Context(name) => find_key(&self.contexts, name)
                .with_context(|| format!("{name} is not known when one job runs on its own"))?
                .clone(),
            Node::Filter(object) => match self.resolve(object)? {
                Value::Array(items) => Value::Array(items),
                Value::Object(entries) => entries.into_iter().map(|(_, value)| value).collect(),
                _ => Value::Array(Vec::new()),
            },
            Node::Index(object, key) => {
                let is_filter = matches!(**object, Node::Filter(_));
                let object = self.resolve(object)?;
                let key = self.resolve(key)?;
                match object {
                    Value::Array(items) if is_filter => items
                        .iter()
                        .map(|item| get(item, &key))
                        .filter(|value| !value.is_null())
                        .collect(),
                    object => get(&object, &key),
                }
            }
            Node::Not(value) => Value::Bool(!is_true(&self.resolve(value)?)),
            Node::Binary(operator, left, right) => {
                let left = self.resolve(left)?;
                match *operator {
                    "&&" if !is_true(&left) => left,
                    "||" if is_true(&left) => left,
                    "&&" | "||" => self.resolve(right)?,
                    operator => Value::Bool(compare(operator, &left, &self.resolve(right)?)),
                }
            }
            Node::Call(name, args) => {
                let args: Vec<Value> = args
                    .iter()
                    .map(|arg| self.resolve(arg))
                    .collect::<Result<_>>()?;
                self.call(name, &args)?
            }
        })
    }

    fn call(&self, name: &str, args: &[Value]) -> Result<Value> {
        let lowercase = |value: &Value| to_text(value).to_lowercase();
        Ok(match (name.to_lowercase().as_str(), args) {
            ("success", []) => Value::Bool(!self.has_failed),
            ("failure", []) => Value::Bool(self.has_failed),
            ("always", []) => Value::Bool(true),
            ("cancelled", []) => Value::Bool(false),
            ("contains", [Value::Array(items), item]) => {
                Value::Bool(items.iter().any(|other| compare("==", other, item)))
            }
            ("contains", [text, part]) => Value::Bool(lowercase(text).contains(&lowercase(part))),
            ("startswith", [text, part]) => {
                Value::Bool(lowercase(text).starts_with(&lowercase(part)))
            }
            ("endswith", [text, part]) => Value::Bool(lowercase(text).ends_with(&lowercase(part))),
            ("format", [template, values @ ..]) => {
                Value::String(format_text(&to_text(template), values)?)
            }
            ("join", [items, rest @ ..]) if rest.len() < 2 => {
                let separator = rest.first().map_or(",".to_owned(), to_text);
                Value::String(match items {
                    Value::Array(items) => items
                        .iter()
                        .map(to_text)
                        .collect::<Vec<_>>()
                        .join(&separator),
                    value => to_text(value),
                })
            }
            ("tojson", [value]) => Value::String(serde_json::to_string_pretty(value)?),
            ("fromjson", [value]) => serde_json::from_str(&to_text(value))
                .with_context(|| format!("not valid JSON: {}", to_text(value)))?,
            ("case", [branches @ .., default]) if branches.len() % 2 == 0 => branches
                .as_chunks::<2>()
                .0
                .iter()
                .find(|[condition, _]| is_true(condition))
                .map_or(default, |[_, value]| value)
                .clone(),
            _ => bail!("{name}() is not supported"),
        })
    }
}

pub fn is_true(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub fn to_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => format!("{float:.0}"),
            _ => number.to_string(),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) => "Array".to_owned(),
        Value::Object(_) => "Object".to_owned(),
    }
}

pub fn find_key<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    object.get(name).or_else(|| {
        object
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    })
}

pub fn blank_expressions(text: &str) -> String {
    let Ok(parts) = split_expressions(text) else {
        return text.to_owned();
    };
    parts
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => text,
            Part::Expression(_) => "x",
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Text(&'a str),
    Expression(&'a str),
}

fn split_expressions(text: &str) -> Result<Vec<Part<'_>>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${{") {
        if start > 0 {
            parts.push(Part::Text(&rest[..start]));
        }
        let body = &rest[start + 3..];
        let end = find_end(body).context("a ${{ has no matching }}")?;
        parts.push(Part::Expression(&body[..end]));
        rest = &body[end + 2..];
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest));
    }
    Ok(parts)
}

fn find_end(body: &str) -> Option<usize> {
    let mut is_quoted = false;
    for (index, character) in body.char_indices() {
        if character == '\'' {
            is_quoted = !is_quoted;
        } else if !is_quoted && body[index..].starts_with("}}") {
            return Some(index);
        }
    }
    None
}

fn format_text(template: &str, values: &[Value]) -> Result<String> {
    let mut result = String::new();
    let mut rest = template;
    while let Some(position) = rest.find(['{', '}']) {
        result.push_str(&rest[..position]);
        rest = &rest[position..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            result.push_str(&rest[..1]);
            rest = &rest[2..];
            continue;
        }
        let (number, tail) = rest
            .strip_prefix('{')
            .and_then(|rest| rest.split_once('}'))
            .with_context(|| format!("bad format string: {template}"))?;
        let value = number
            .parse::<usize>()
            .ok()
            .and_then(|number| values.get(number))
            .with_context(|| format!("no value for {{{number}}} in {template}"))?;
        result.push_str(&to_text(value));
        rest = tail;
    }
    result.push_str(rest);
    Ok(result)
}

fn get(object: &Value, key: &Value) -> Value {
    match object {
        Value::Object(entries) => find_key(entries, &to_text(key)).cloned(),
        Value::Array(items) => key
            .as_f64()
            .filter(|index| *index >= 0.0)
            .and_then(|index| items.get(index as usize))
            .cloned(),
        _ => None,
    }
    .unwrap_or_default()
}

fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if text.trim().is_empty() => 0.0,
        Value::String(text) => parse_number(text.trim()).unwrap_or(f64::NAN),
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

fn parse_number(text: &str) -> Option<f64> {
    if let Some(digits) = text.strip_prefix("0x") {
        return i64::from_str_radix(digits, 16)
            .ok()
            .map(|number| number as f64);
    }
    if let Some(digits) = text.strip_prefix("0o") {
        return i64::from_str_radix(digits, 8)
            .ok()
            .map(|number| number as f64);
    }
    if !text.starts_with(|first: char| first.is_ascii_digit() || "+-.".contains(first)) {
        return None;
    }
    text.parse().ok()
}

fn compare(operator: &str, left: &Value, right: &Value) -> bool {
    let order = match (left, right) {
        (Value::String(left), Value::String(right)) => {
            Some(left.to_lowercase().cmp(&right.to_lowercase()))
        }
        _ => to_number(left).partial_cmp(&to_number(right)),
    };
    match operator {
        "==" => order.is_some_and(std::cmp::Ordering::is_eq),
        "!=" => !order.is_some_and(std::cmp::Ordering::is_eq),
        "<" => order.is_some_and(std::cmp::Ordering::is_lt),
        "<=" => order.is_some_and(std::cmp::Ordering::is_le),
        ">" => order.is_some_and(std::cmp::Ordering::is_gt),
        _ => order.is_some_and(std::cmp::Ordering::is_ge),
    }
}

enum Node {
    Literal(Value),
    Context(String),
    Index(Box<Node>, Box<Node>),
    Filter(Box<Node>),
    Call(String, Vec<Node>),
    Not(Box<Node>),
    Binary(&'static str, Box<Node>, Box<Node>),
}

fn uses_status(node: &Node) -> bool {
    match node {
        Node::Literal(_) | Node::Context(_) => false,
        Node::Filter(node) | Node::Not(node) => uses_status(node),
        Node::Index(left, right) | Node::Binary(_, left, right) => {
            uses_status(left) || uses_status(right)
        }
        Node::Call(name, args) => {
            STATUS_FUNCTIONS
                .iter()
                .any(|status| name.eq_ignore_ascii_case(status))
                || args.iter().any(uses_status)
        }
    }
}

const PRECEDENCE: [&[&str]; 4] = [&["||"], &["&&"], &["==", "!="], &["<=", ">=", "<", ">"]];

struct Parser<'a> {
    rest: &'a str,
}

fn parse(source: &str) -> Result<Node> {
    let mut parser = Parser { rest: source };
    let node = parser.binary(0)?;
    parser.skip_spaces();
    if !parser.rest.is_empty() {
        bail!("unexpected {}", parser.rest);
    }
    Ok(node)
}

impl Parser<'_> {
    fn skip_spaces(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn take(&mut self, token: &str) -> bool {
        self.skip_spaces();
        let Some(rest) = self.rest.strip_prefix(token) else {
            return false;
        };
        self.rest = rest;
        true
    }

    fn expect(&mut self, token: &str) -> Result<()> {
        if !self.take(token) {
            bail!("expected {token}");
        }
        Ok(())
    }

    fn binary(&mut self, level: usize) -> Result<Node> {
        let Some(operators) = PRECEDENCE.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        while let Some(&operator) = operators.iter().find(|operator| self.take(operator)) {
            let right = self.binary(level + 1)?;
            left = Node::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Node> {
        if self.take("!") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        let mut node = self.primary()?;
        loop {
            if self.take("[") {
                if self.take("*") {
                    node = Node::Filter(Box::new(node));
                } else {
                    let key = self.binary(0)?;
                    node = Node::Index(Box::new(node), Box::new(key));
                }
                self.expect("]")?;
            } else if self.take(".") {
                if self.take("*") {
                    node = Node::Filter(Box::new(node));
                } else {
                    let key = Node::Literal(Value::String(self.name()?));
                    node = Node::Index(Box::new(node), Box::new(key));
                }
            } else {
                return Ok(node);
            }
        }
    }

    fn primary(&mut self) -> Result<Node> {
        if self.take("(") {
            let node = self.binary(0)?;
            self.expect(")")?;
            return Ok(node);
        }
        if self.take("'") {
            return self.text();
        }
        if self
            .rest
            .starts_with(|first: char| first.is_ascii_digit() || "+-.".contains(first))
        {
            return self.number();
        }

        let name = self.name()?;
        if self.take("(") {
            let mut args = Vec::new();
            while !self.take(")") {
                if !args.is_empty() {
                    self.expect(",")?;
                }
                args.push(self.binary(0)?);
            }
            return Ok(Node::Call(name, args));
        }
        Ok(match name.as_str() {
            "true" => Node::Literal(Value::Bool(true)),
            "false" => Node::Literal(Value::Bool(false)),
            "null" => Node::Literal(Value::Null),
            _ => Node::Context(name),
        })
    }

    fn text(&mut self) -> Result<Node> {
        let mut text = String::new();
        loop {
            let (part, rest) = self
                .rest
                .split_once('\'')
                .context("a quote is not closed")?;
            text.push_str(part);
            self.rest = rest;
            if !self.rest.starts_with('\'') {
                return Ok(Node::Literal(Value::String(text)));
            }
            text.push('\'');
            self.rest = &self.rest[1..];
        }
    }

    fn number(&mut self) -> Result<Node> {
        let end = self
            .rest
            .find(|character: char| {
                !character.is_ascii_alphanumeric() && !"+-.".contains(character)
            })
            .unwrap_or(self.rest.len());
        let (digits, rest) = self.rest.split_at(end);
        self.rest = rest;
        let number = parse_number(digits)
            .and_then(Number::from_f64)
            .with_context(|| format!("{digits} is not a number"))?;
        Ok(Node::Literal(Value::Number(number)))
    }

    fn name(&mut self) -> Result<String> {
        self.skip_spaces();
        let end = self
            .rest
            .find(|character: char| {
                !character.is_ascii_alphanumeric() && character != '_' && character != '-'
            })
            .unwrap_or(self.rest.len());
        if end == 0 {
            bail!("expected a name before {:?}", self.rest);
        }
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(name.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Scope, to_text};

    fn scope(has_failed: bool) -> Scope {
        let contexts = json!({
            "github": {"ref": "refs/heads/main", "labels": [{"name": "bug"}, {"name": "docs"}]},
            "matrix": {"os": "ubuntu-latest", "count": 3},
            "steps": {"set-up": {"outputs": {"path": "a b"}}},
        });
        Scope {
            contexts: contexts.as_object().unwrap().clone(),
            has_failed,
        }
    }

    fn assert_value(source: &str, expected: &str) {
        assert_eq!(
            to_text(&scope(false).evaluate(source).unwrap()),
            expected,
            "{source}"
        );
    }

    #[test]
    fn evaluates_operators() {
        assert_value("1 < 2 && 'yes' || 'no'", "yes");
        assert_value("matrix.os == 'Ubuntu-Latest'", "true");
        assert_value("matrix.count >= 3 && !(matrix.count != 3)", "true");
        assert_value("matrix.missing || 'default'", "default");
        assert_value("null == 0", "true");
        assert_value("'abc' < 1", "false");
        assert_value("0xff", "255");
        assert_value("-2.5", "-2.5");
        assert_value("'it''s'", "it's");
    }

    #[test]
    fn reads_contexts() {
        assert_value("steps.set-up.outputs.path", "a b");
        assert_value("steps['set-up'].outputs['path']", "a b");
        assert_value("GitHub.REF", "refs/heads/main");
        assert_value("github.labels[1].name", "docs");
        assert_value("join(github.labels.*.name, ' ')", "bug docs");
        assert!(scope(false).evaluate("needs.build.outputs.x").is_err());
    }

    #[test]
    fn calls_functions() {
        assert_value("startsWith(github.ref, 'refs/heads/')", "true");
        assert_value("endsWith('Hello', 'LLO')", "true");
        assert_value("contains(github.labels.*.name, 'Bug')", "true");
        assert_value("contains('hello', 'z')", "false");
        assert_value("format('{{{0}}} {1}', 'a', 2)", "{a} 2");
        assert_value("fromJSON('{\"a\": [1, 2]}').a[1]", "2");
        assert_value("toJSON(matrix.os)", "\"ubuntu-latest\"");
        assert_value("case(false, 'a', true, 'b', 'c')", "b");
        assert!(scope(false).evaluate("hashFiles('x')").is_err());
    }

    #[test]
    fn fills_in_text() {
        let scope = scope(false);
        assert_eq!(
            scope
                .expand("${{ matrix.count }} on ${{matrix.os}}")
                .unwrap(),
            "3 on ubuntu-latest"
        );
        assert_eq!(scope.expand("${{ '}}' }}").unwrap(), "}}");
        assert!(scope.expand("${{ matrix.os").is_err());
        assert!(
            scope
                .interpolate("${{ matrix.count }}")
                .unwrap()
                .is_number()
        );
    }

    #[test]
    fn checks_conditions() {
        let is_met = |has_failed, condition: &str| {
            scope(has_failed)
                .is_met(Some(&json!(condition)), "success()")
                .unwrap()
        };
        assert!(is_met(false, "matrix.count == 3"));
        assert!(is_met(false, "${{ matrix.count == 3 }}"));
        assert!(!is_met(true, "matrix.count == 3"));
        assert!(is_met(true, "always() && matrix.count == 3"));
        assert!(is_met(true, "failure()"));
        assert!(!is_met(false, "failure()"));
        assert!(
            !scope(false)
                .is_met(Some(&json!(false)), "success()")
                .unwrap()
        );
    }
}
