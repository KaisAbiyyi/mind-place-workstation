//! Evaluation harness (MPW-WP17): replay merged PRs of the owner's repository under several
//! conditions, record every trial as raw data, and rebuild the report from that data.
//!
//! Nothing here starts an agent unless asked to: `build`, `validate`, `plan` and `report` are
//! free and local, and `run` is the only step that spends model quota.

pub mod agent_error;
pub mod config;
pub mod contract_gaps;
pub mod contracts;
pub mod learning;
pub mod proc;
pub mod report;
pub mod run;
pub mod stats;
pub mod stray;
pub mod taskset;
pub mod tests_out;
pub mod trial;
pub mod worktree;
