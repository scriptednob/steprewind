use anyhow::{Context, Result, bail};
use saphyr::{LoadableYamlNode, MarkedYaml, Scalar, YamlData};
use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

pub struct Spot {
    pub key: Position,
    pub start: Position,
    pub end: Position,
}

pub struct StepSpots {
    pub line: usize,
    pub run: Option<Spot>,
}

pub fn parse(source: &str) -> Result<Value> {
    to_value(&load(source)?)
}

pub fn find_steps(source: &str, job: &str) -> Result<Vec<StepSpots>> {
    let document = load(source)?;
    let steps = get(&document, "jobs")
        .and_then(|(_, jobs)| get(jobs, job))
        .and_then(|(_, job)| get(job, "steps"));
    let Some((_, steps)) = steps else {
        return Ok(Vec::new());
    };
    let YamlData::Sequence(steps) = &steps.data else {
        return Ok(Vec::new());
    };
    Ok(steps
        .iter()
        .map(|step| StepSpots {
            line: step.span.start.line(),
            run: get(step, "run").map(|(key, value)| Spot {
                key: position(key.span.start),
                start: position(value.span.start),
                end: position(value.span.end),
            }),
        })
        .collect())
}

fn load(source: &str) -> Result<MarkedYaml<'_>> {
    MarkedYaml::load_from_str(source)?
        .into_iter()
        .next()
        .context("the file is empty")
}

fn position(marker: saphyr::Marker) -> Position {
    Position {
        line: marker.line(),
        column: marker.col(),
    }
}

fn get<'a, 'b>(
    node: &'a MarkedYaml<'b>,
    name: &str,
) -> Option<(&'a MarkedYaml<'b>, &'a MarkedYaml<'b>)> {
    let YamlData::Mapping(entries) = &node.data else {
        return None;
    };
    entries
        .iter()
        .find(|(key, _)| matches!(&key.data, YamlData::Value(Scalar::String(key)) if key == name))
}

fn to_value(node: &MarkedYaml) -> Result<Value> {
    Ok(match &node.data {
        YamlData::Value(Scalar::Null) => Value::Null,
        YamlData::Value(Scalar::Boolean(value)) => Value::Bool(*value),
        YamlData::Value(Scalar::Integer(value)) => Value::from(*value),
        YamlData::Value(Scalar::FloatingPoint(value)) => Value::from(value.into_inner()),
        YamlData::Value(Scalar::String(value)) => Value::from(value.as_ref()),
        YamlData::Sequence(items) => items.iter().map(to_value).collect::<Result<_>>()?,
        YamlData::Mapping(entries) => {
            let mut object = Map::new();
            for (key, value) in entries {
                object.insert(
                    crate::expression::to_text(&to_value(key)?),
                    to_value(value)?,
                );
            }
            Value::Object(object)
        }
        YamlData::Tagged(_, node) => to_value(node)?,
        _ => bail!("line {}: unexpected value", node.span.start.line()),
    })
}
