//! Shared job orchestration for the CLI host.
mod backfill;
mod discover;
mod index;
mod live;
mod report;
mod rpc;
mod run;

pub use backfill::BackfillOutcome;
pub use discover::{
    job_discover, job_discover_cursor_page, job_discover_time_range, DiscoverOpts, DiscoverOutcome,
};
pub use index::{load_pool_registry, PoolRegistry, RegistryHealth, POOL_DERIVATION_VERSION};
pub use live::{
    job_live, render_ledger_summary, render_ledger_summary_with_gate, LiveGateConfig,
    LiveGateStats, LiveLoopOutcome, LiveOneShotOutcome, LiveOpts, LiveOutcome,
};
pub use report::{job_report, ReportOpts, ReportOutcome};
pub use rpc::{init_rpc, RpcSetup};
pub use run::{job_run, RunOpts, RunOutcome};
