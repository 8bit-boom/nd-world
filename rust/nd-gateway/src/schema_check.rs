//! Test helper (SM-01): every schema we send must compile in llama.cpp's converter, which rejects a subschema that is not an object or a boolean
//! (a `"ask": null` in `properties` made every stats run's schema fail).
use serde_json::Value;

pub(crate) fn assert_schema_compiles(schema: &Value) {
    walk(schema, "#");
}

fn walk(v: &Value, at: &str) {
    let Some(o) = v.as_object() else {
        assert!(v.is_boolean(), "schema at {at} is not an object or boolean: {v}");
        return;
    };
    for (k, sub) in o {
        match k.as_str() {
            "properties" | "$defs" | "definitions" => {
                let m = sub.as_object().unwrap_or_else(|| panic!("{at}/{k} is not an object: {sub}"));
                for (name, s) in m {
                    walk(s, &format!("{at}/{k}/{name}"));
                }
            }
            "items" => match sub {
                Value::Array(a) => a.iter().enumerate().for_each(|(i, s)| walk(s, &format!("{at}/{k}/{i}"))),
                _ => walk(sub, &format!("{at}/{k}")),
            },
            "additionalProperties" | "not" => walk(sub, &format!("{at}/{k}")),
            "anyOf" | "oneOf" | "allOf" => {
                let a = sub.as_array().unwrap_or_else(|| panic!("{at}/{k} is not a list: {sub}"));
                a.iter().enumerate().for_each(|(i, s)| walk(s, &format!("{at}/{k}/{i}")));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fixed_schema_compiles() {
        let kinds = vec!["character".to_string()];
        for s in [
            crate::world_workbench::gen::items_schema(),
            crate::world_workbench::gen::summary_schema(),
            crate::world_workbench::lore::conflicts_schema(),
            crate::doc_import::prompt::schema(&kinds),
            crate::doc_import::headings::fill_schema(&kinds),
            crate::theme::ai::schema_of_answer(),
            serde_json::from_str(crate::world_workbench::ask::ASK_SCHEMA).unwrap(),
        ] {
            assert_schema_compiles(&s);
        }
    }
}
