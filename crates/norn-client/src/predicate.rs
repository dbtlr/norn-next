//! Shared filter options and their translation to a wire conjunction.

use loomcli_core::{Error, Inputs};
use norn_wire::Predicate;

use super::usage;

#[derive(Inputs)]
#[inputs(option_set)]
pub(super) struct PredicateOptions {
    /// Match a literal FIELD:VALUE.
    #[option]
    eq: Option<String>,
    /// Match KEY=VALUE or any value in a bracketed list. Repeat to add filters.
    #[option(name = "where")]
    clauses: Vec<String>,
}

impl PredicateOptions {
    pub(super) fn predicates(&self) -> Result<Vec<Predicate>, Error> {
        let mut predicates = Vec::new();
        if let Some(pair) = &self.eq {
            let (key, value) = pair
                .split_once(':')
                .filter(|(key, _)| !key.is_empty())
                .ok_or_else(|| usage("Use --eq FIELD:VALUE."))?;
            predicates.push(Predicate::equal_to(key, value));
        }
        for clause in &self.clauses {
            predicates.push(parse_where(clause)?);
        }
        Ok(predicates)
    }
}

fn parse_where(clause: &str) -> Result<Predicate, Error> {
    let (key, value) = clause
        .split_once('=')
        .filter(|(key, _)| !key.trim().is_empty())
        .ok_or_else(|| usage("Use --where KEY=VALUE."))?;
    let syntax = value.trim();
    if let Some(list) = syntax.strip_prefix('[') {
        let list = list.strip_suffix(']').ok_or_else(invalid_list)?;
        return Ok(Predicate::in_any(key, list_items(list)?));
    }
    let literal = if syntax.starts_with('"') {
        serde_json::from_str::<String>(syntax)
            .map_err(|_| usage("Use a complete double-quoted string for --where."))?
    } else {
        value.to_owned()
    };
    Ok(Predicate::equal_to(key, literal))
}

fn list_items(mut list: &str) -> Result<Vec<String>, Error> {
    let mut values = Vec::new();
    loop {
        list = list.trim_start();
        let (value, rest) = if list.starts_with('"') {
            // Read one string token so the next comma outside its quotes is the separator.
            let mut tokens = serde_json::Deserializer::from_str(list).into_iter::<String>();
            let value = tokens
                .next()
                .and_then(Result::ok)
                .ok_or_else(invalid_list)?;
            (value, &list[tokens.byte_offset()..])
        } else {
            let (bare, rest) = list.split_at(list.find(',').unwrap_or(list.len()));
            let bare = bare.trim_end();
            if bare.is_empty() || bare.contains(['[', ']', '"']) {
                return Err(invalid_list());
            }
            (bare.to_owned(), rest)
        };
        values.push(value);
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Ok(values);
        }
        list = rest.strip_prefix(',').ok_or_else(invalid_list)?;
    }
}

fn invalid_list() -> Error {
    usage("Use a nonempty, flat, comma-separated list for --where.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_values_produce_text_predicates_and_preserve_quoted_items() {
        let options = PredicateOptions {
            eq: Some("label:[draft]".to_owned()),
            clauses: [
                "tags=[a,b]",
                "status=[draft]",
                r#"status="[draft]""#,
                r#"title=["Smith, J.","Jones, A."]"#,
                r#"code=[ 001 , true , "  spaced, text  ", "", "[literal]" ]"#,
                r#"title=["She said \"hi\"","C:\\Docs"]"#,
                "label= x=y ",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        };
        assert_eq!(
            options.predicates().unwrap(),
            [
                Predicate::equal_to("label", "[draft]"),
                Predicate::in_any("tags", ["a", "b"].map(str::to_owned)),
                Predicate::in_any("status", ["draft".to_owned()]),
                Predicate::equal_to("status", "[draft]"),
                Predicate::in_any("title", ["Smith, J.", "Jones, A."].map(str::to_owned)),
                Predicate::in_any(
                    "code",
                    ["001", "true", "  spaced, text  ", "", "[literal]"].map(str::to_owned),
                ),
                Predicate::in_any("title", [r#"She said "hi""#, r"C:\Docs"].map(str::to_owned)),
                Predicate::equal_to("label", " x=y "),
            ]
        );
    }
}
