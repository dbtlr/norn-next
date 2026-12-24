//! Frontmatter: reading the leading `---` block, locating its fields, and
//! emitting bytes that provably read back.

pub(crate) mod extract;
pub(crate) mod fields;
pub(crate) mod items;
pub(crate) mod list;
pub(crate) mod render;

pub use extract::{BlockRefusal, FRONTMATTER_MAX_BYTES, opens_frontmatter};
pub use fields::{Field, SplitRefusal, ValueStyle};
pub use render::{RenderError, ScalarContext, render_document};
