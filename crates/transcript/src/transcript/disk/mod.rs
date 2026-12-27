//! Private wire protocol; the model, supervisor and frontends consume domain items.
mod header;
pub(super) mod v3;
pub(super) use header::*;
