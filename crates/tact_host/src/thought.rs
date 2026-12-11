//! Re-export of the shared thought-tier builder.
//!
//! The implementation lives in `tact::thought` so the TUI, which cannot depend
//! on this crate, uses the same table as ACP and desktop.

pub use tact::thought::*;
