//! Workspace `.asweepignore` support (§10). The matching logic lives in `core::ignore_rules_impl`;
//! this module is the public entry point per SPEC §11 layout.

pub use crate::core::ignore_rules_impl::IgnoreRules;
