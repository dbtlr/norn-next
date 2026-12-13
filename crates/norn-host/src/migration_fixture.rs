//! The host integration suite's migration ladders, shared with the
//! fault-enabled process suite. Both transformations keep the documents
//! readable by the current parsers. Neither ladder ships.
use norn_config::migration::{Format, Ladder, Step};

pub fn schema_ladder() -> Ladder {
    Ladder {
        format: Format::Yaml,
        current: 2,
        version_of: |text| Ok(if text.contains("legacy:") { 1 } else { 2 }),
        steps: vec![Step {
            from: 1,
            rewrite: |text| text.replacen("legacy:", "status:", 1),
        }],
    }
}

pub fn config_ladder() -> Ladder {
    Ladder {
        format: Format::Toml,
        current: 2,
        version_of: |text| Ok(if text.contains("[engine.old]") { 1 } else { 2 }),
        steps: vec![Step {
            from: 1,
            rewrite: |text| text.replacen("[engine.old]", "[engine.new]", 1),
        }],
    }
}
