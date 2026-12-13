//! Valence import: the queue, pipeline, archive, Inbox and reports that turn acquired releases
//! into library files (port of `src/main/import`). Sources plug in through [`source`].

pub mod archive;
pub mod dedupe;
pub mod inbox;
pub mod loose;
pub mod pipeline;
pub mod queue;
pub mod report;
pub mod service;
pub mod source;
pub mod zips;
