//! The docs that the server's own console serves: each page's Markdown twin, and the search over
//! every page's sections.

mod address;
mod console;
mod markdown;

pub use address::{DocsLanguage, DocsPage};
pub use console::{Console, Hit, Twin};
pub use markdown::{absolute, anchors, cut, section, whole_sections};
