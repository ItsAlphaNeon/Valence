//! Ports of `src/shared`: text keys, sanitizing, path templates, tag naming and quality ranking.
//! Pure functions, shared by the indexer, organizer and (later) the import pipeline.

pub mod artist_credit;
pub mod path_template;
pub mod quality;
pub mod sanitize;
pub mod tag_schema;
